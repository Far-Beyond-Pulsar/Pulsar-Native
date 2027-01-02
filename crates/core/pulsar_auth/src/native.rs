//! Signing in, and the token and profile stores.

use anyhow::{Context, Result};
use directories::ProjectDirs;
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::{AuthProfile, DeviceCodeResponse, DevicePollState};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const KEYRING_SERVICE: &str = "pulsar_engine";
const KEYRING_ACCOUNT: &str = "github_access_token";
const ENV_GITHUB_CLIENT_ID: &str = "PULSAR_GITHUB_CLIENT_ID";
const ENV_GITHUB_CLIENT_SECRET: &str = "PULSAR_GITHUB_CLIENT_SECRET";
const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const GITHUB_ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const GITHUB_USER_URL: &str = "https://api.github.com/user";
const PROFILE_CACHE_FILE: &str = "auth_profile.json";
const TOKEN_CACHE_FILE: &str = "auth_token.txt";
static ENV_LOADED: std::sync::Once = std::sync::Once::new();

#[derive(Debug, Deserialize)]
struct AccessTokenResponse {
    access_token: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubUserResponse {
    id: u64,
    login: String,
    name: Option<String>,
    avatar_url: Option<String>,
}

pub fn github_client_id_from_env() -> Option<String> {
    load_dotenv();
    std::env::var(ENV_GITHUB_CLIENT_ID)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn github_client_secret_from_env() -> Option<String> {
    load_dotenv();
    std::env::var(ENV_GITHUB_CLIENT_SECRET)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn start_device_flow(client_id: &str) -> Result<DeviceCodeResponse> {
    start_device_flow_at(GITHUB_DEVICE_CODE_URL, client_id)
}

fn start_device_flow_at(url: &str, client_id: &str) -> Result<DeviceCodeResponse> {
    let client = github_http_client()?;
    let response = client
        .post(url)
        .header("Accept", "application/json")
        .form(&[("client_id", client_id), ("scope", "read:user,gist")])
        .send()
        .context("Failed to request GitHub device code")?;

    if !response.status().is_success() {
        anyhow::bail!(
            "GitHub device-code request failed: HTTP {}",
            response.status()
        );
    }

    response
        .json::<DeviceCodeResponse>()
        .context("Failed to parse GitHub device-code response")
}

pub fn poll_device_flow(client_id: &str, device_code: &str) -> Result<DevicePollState> {
    poll_device_flow_at(GITHUB_ACCESS_TOKEN_URL, client_id, device_code)
}

fn poll_device_flow_at(url: &str, client_id: &str, device_code: &str) -> Result<DevicePollState> {
    let client = github_http_client()?;
    let response = client
        .post(url)
        .header("Accept", "application/json")
        .form(&[
            ("client_id", client_id),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ])
        .send()
        .context("Failed to poll GitHub device flow")?;

    if !response.status().is_success() {
        anyhow::bail!("GitHub token polling failed: HTTP {}", response.status());
    }

    let parsed = response
        .json::<AccessTokenResponse>()
        .context("Failed to parse GitHub token polling response")?;

    interpret_poll_response(parsed)
}

fn interpret_poll_response(parsed: AccessTokenResponse) -> Result<DevicePollState> {
    if let Some(token) = parsed.access_token {
        return Ok(DevicePollState::Authorized(token));
    }

    match parsed.error.as_deref() {
        Some("authorization_pending") => Ok(DevicePollState::Pending),
        Some("slow_down") => Ok(DevicePollState::SlowDown),
        Some("expired_token") => anyhow::bail!("GitHub device code expired"),
        Some("access_denied") => anyhow::bail!("GitHub device flow denied"),
        Some(other) => anyhow::bail!("GitHub auth error: {other}"),
        None => anyhow::bail!("Missing access token in GitHub response"),
    }
}

pub fn wait_for_device_flow_token(client_id: &str, flow: &DeviceCodeResponse) -> Result<String> {
    wait_for_token_at(GITHUB_ACCESS_TOKEN_URL, client_id, flow, std::thread::sleep)
}

fn wait_for_token_at(
    url: &str,
    client_id: &str,
    flow: &DeviceCodeResponse,
    mut sleep: impl FnMut(Duration),
) -> Result<String> {
    let interval_secs = flow.interval.max(5);
    let timeout = Duration::from_secs(flow.expires_in.max(interval_secs));
    let started = Instant::now();
    let mut current_interval = interval_secs;

    while started.elapsed() < timeout {
        sleep(Duration::from_secs(current_interval));
        match poll_device_flow_at(url, client_id, &flow.device_code)? {
            DevicePollState::Authorized(token) => return Ok(token),
            DevicePollState::Pending => {}
            DevicePollState::SlowDown => {
                current_interval = slowed_interval(current_interval);
            }
        }
    }

    anyhow::bail!("GitHub device flow timed out")
}

fn slowed_interval(current_secs: u64) -> u64 {
    (current_secs + 5).min(30)
}

pub fn fetch_profile(access_token: &str) -> Result<AuthProfile> {
    fetch_profile_at(GITHUB_USER_URL, access_token)
}

fn fetch_profile_at(url: &str, access_token: &str) -> Result<AuthProfile> {
    let client = github_http_client()?;
    let response = client
        .get(url)
        .header("Accept", "application/json")
        .bearer_auth(access_token)
        .send()
        .context("Failed to fetch GitHub user profile")?;

    if !response.status().is_success() {
        anyhow::bail!("GitHub /user failed: HTTP {}", response.status());
    }

    let user = response
        .json::<GitHubUserResponse>()
        .context("Failed to parse GitHub profile payload")?;

    Ok(profile_from_user(user))
}

fn profile_from_user(user: GitHubUserResponse) -> AuthProfile {
    AuthProfile {
        github_user_id: user.id,
        login: user.login,
        display_name: user.name,
        avatar_url: user.avatar_url,
    }
}

/// Persist the token in the OS keyring. Only when the keyring is unavailable
/// is it cached in an owner-only file instead (the fallback
/// [`load_access_token`] reads); a successful keyring store removes any such
/// file left over from an earlier failure.
pub fn store_access_token(access_token: &str) -> Result<()> {
    let keyring_result = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .context("Failed to initialize keyring entry")
        .and_then(|entry| {
            entry
                .set_password(access_token)
                .context("Failed to store GitHub token in keyring")
        });
    // This crate has no logging dependency, so warnings go to stderr.
    match keyring_result {
        Ok(()) => {
            if let Err(e) = clear_token_cache() {
                eprintln!(
                    "[pulsar_auth] warning: could not remove the stale token cache file: {e:#}"
                );
            }
            Ok(())
        }
        Err(e) => {
            eprintln!(
                "[pulsar_auth] warning: {e:#}; caching the GitHub token in a private file instead"
            );
            save_token_to_cache(access_token).context("Failed to cache GitHub token on disk")
        }
    }
}

pub fn load_access_token() -> Result<Option<String>> {
    match (|| -> Result<Option<String>> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
            .context("Failed to initialize keyring entry")?;
        match entry.get_password() {
            Ok(token) => return Ok(Some(token)),
            Err(keyring::Error::NoEntry) => {}
            Err(e) => anyhow::bail!("Failed to read token from keyring: {e}"),
        }
        Ok(None)
    })() {
        Ok(Some(token)) => Ok(Some(token)),
        Ok(None) => load_token_from_cache().or(Ok(None)),
        Err(_) => load_token_from_cache().or(Ok(None)),
    }
}

pub fn clear_access_token() -> Result<()> {
    let _ = clear_token_cache();
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .context("Failed to initialize keyring entry")?;
    match entry.delete_credential() {
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow::anyhow!("Failed to delete keyring token: {e}")),
    }
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
pub fn save_cached_profile(profile: &AuthProfile) -> Result<()> {
    let path = profile_cache_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "Failed to create auth cache directory: {}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_string_pretty(profile).context("Failed to serialize auth profile")?;
    std::fs::write(&path, json)
        .with_context(|| format!("Failed to write auth profile cache: {}", path.display()))
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
pub fn load_cached_profile() -> Option<AuthProfile> {
    let path = profile_cache_path().ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<AuthProfile>(&text).ok()
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
pub fn clear_cached_profile() -> Result<()> {
    let path = profile_cache_path()?;
    if path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("Failed to remove profile cache: {}", path.display()))?;
    }
    Ok(())
}

pub fn sign_out() -> Result<()> {
    clear_access_token()?;
    clear_cached_profile()?;
    Ok(())
}

pub fn restore_session_from_storage() -> Option<AuthProfile> {
    let token = load_access_token().ok().flatten()?;
    match fetch_profile(&token) {
        Ok(profile) => {
            let _ = save_cached_profile(&profile);
            Some(profile)
        }
        Err(_) => load_cached_profile(),
    }
}

fn github_http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("Pulsar-Native/1.0")
        .build()
        .context("Failed to create GitHub HTTP client")
}

fn profile_cache_path() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("com", "Pulsar", "Pulsar_Engine")
        .context("Could not resolve Pulsar project directories")?;
    Ok(dirs.data_dir().join(PROFILE_CACHE_FILE))
}

fn token_cache_path() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("com", "Pulsar", "Pulsar_Engine")
        .context("Could not resolve Pulsar project directories")?;
    Ok(dirs.data_dir().join(TOKEN_CACHE_FILE))
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
fn save_token_to_cache(token: &str) -> Result<()> {
    use std::io::Write as _;

    let path = token_cache_path()?;
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A bearer credential: owner-only from the moment the file exists.
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // `mode` only applies to a newly created file; tighten an old one too.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// `create_dir_all` that makes any new directory owner-only on Unix.
// Real machine: the credentials directory (see below).
#[expect(clippy::disallowed_methods)]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
fn load_token_from_cache() -> Result<Option<String>> {
    let path = token_cache_path()?;
    if path.exists() {
        Ok(Some(std::fs::read_to_string(path)?))
    } else {
        Ok(None)
    }
}

// Real machine: the signed-in user's credentials and profile live in this machine's
// per-user data dir, outside any project; they must never route through a remote or P2P
// project filesystem provider.
#[expect(clippy::disallowed_methods)]
fn clear_token_cache() -> Result<()> {
    let path = token_cache_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Read the sign-in settings from the `.env` file found from the working
/// folder upwards. Only they are taken: the folder may be anyone's, and other
/// variables would steer the editor and the programs it starts. A variable
/// that is already set keeps its value. Called once; call it before other
/// threads run.
pub fn load_dotenv() {
    ENV_LOADED.call_once(|| {
        let Ok(entries) = dotenvy::dotenv_iter() else {
            return;
        };
        for (name, value) in sign_in_settings(entries) {
            if std::env::var_os(&name).is_none() {
                // SAFETY: the editor calls this first, before it starts threads.
                unsafe { std::env::set_var(name, value) };
            }
        }
    });
}

fn sign_in_settings(
    entries: impl IntoIterator<Item = dotenvy::Result<(String, String)>>,
) -> Vec<(String, String)> {
    entries
        .into_iter()
        .map_while(Result::ok)
        .filter(|(name, _)| name == ENV_GITHUB_CLIENT_ID || name == ENV_GITHUB_CLIENT_SECRET)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sign_in_settings_are_taken_from_a_dotenv_file() {
        let entry = |name: &str| Ok((name.to_string(), "x".to_string()));
        let taken = sign_in_settings([
            entry("RUSTC_WRAPPER"),
            entry(ENV_GITHUB_CLIENT_ID),
            entry("HTTPS_PROXY"),
        ]);
        assert_eq!(taken, [(ENV_GITHUB_CLIENT_ID.to_string(), "x".to_string())]);
    }
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A server standing for GitHub. Its runtime answers while the test
    /// thread makes the blocking calls.
    struct GitHub {
        runtime: tokio::runtime::Runtime,
        server: MockServer,
    }

    impl GitHub {
        fn start() -> Self {
            // reqwest is built without a TLS provider: the engine installs one.
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let server = runtime.block_on(MockServer::start());
            Self { runtime, server }
        }

        /// Answer the next request to `at` with `status` and `body`, once.
        fn answers(&self, at: &str, status: u16, body: serde_json::Value) {
            self.runtime.block_on(
                Mock::given(path(at))
                    .and(header("Accept", "application/json"))
                    .respond_with(ResponseTemplate::new(status).set_body_json(body))
                    .up_to_n_times(1)
                    .expect(1)
                    .mount(&self.server),
            );
        }

        fn url(&self, at: &str) -> String {
            format!("{}{at}", self.server.uri())
        }
    }

    #[test]
    fn the_device_flow_asks_for_a_code_for_this_client() {
        let github = GitHub::start();
        github.runtime.block_on(
            Mock::given(method("POST"))
                .and(path("/code"))
                .and(body_string_contains("client_id=me"))
                .and(body_string_contains("scope=read%3Auser%2Cgist"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "device_code": "dc",
                    "user_code": "ABCD-1234",
                    "verification_uri": "https://example.test/device",
                    "expires_in": 900,
                    "interval": 5,
                })))
                .expect(1)
                .mount(&github.server),
        );
        let flow = start_device_flow_at(&github.url("/code"), "me").unwrap();
        assert_eq!(flow.user_code, "ABCD-1234");
        assert_eq!(flow.device_code, "dc");
    }

    #[test]
    fn polling_follows_github_from_waiting_to_signed_in() {
        let github = GitHub::start();
        let poll = |answer: serde_json::Value| {
            github.answers("/token", 200, answer);
            poll_device_flow_at(&github.url("/token"), "me", "dc")
        };
        let error = |code: &str| serde_json::json!({ "error": code });

        assert!(matches!(
            poll(error("authorization_pending")),
            Ok(DevicePollState::Pending)
        ));
        assert!(matches!(
            poll(error("slow_down")),
            Ok(DevicePollState::SlowDown)
        ));
        assert!(matches!(
            poll(serde_json::json!({ "access_token": "tok" })),
            Ok(DevicePollState::Authorized(token)) if token == "tok"
        ));
        let denied = poll(error("access_denied")).map(|_| ()).unwrap_err();
        assert_eq!(denied.to_string(), "GitHub device flow denied");
        let expired = poll(error("expired_token")).map(|_| ()).unwrap_err();
        assert_eq!(expired.to_string(), "GitHub device code expired");
    }

    #[test]
    fn a_failed_request_says_its_status() {
        let github = GitHub::start();
        github.answers("/token", 503, serde_json::json!({}));
        let failed = poll_device_flow_at(&github.url("/token"), "me", "dc")
            .map(|_| ())
            .unwrap_err();
        assert!(failed.to_string().contains("503"), "{failed}");

        github.answers("/user", 401, serde_json::json!({}));
        let refused = fetch_profile_at(&github.url("/user"), "bad").unwrap_err();
        assert!(refused.to_string().contains("401"), "{refused}");
    }

    #[test]
    fn the_profile_is_read_with_the_token() {
        let github = GitHub::start();
        github.runtime.block_on(
            Mock::given(method("GET"))
                .and(path("/user"))
                .and(header("Authorization", "Bearer tok"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": 42, "login": "octo", "name": null, "avatar_url": null,
                })))
                .expect(1)
                .mount(&github.server),
        );
        let profile = fetch_profile_at(&github.url("/user"), "tok").unwrap();
        assert_eq!(
            (profile.github_user_id, profile.login.as_str()),
            (42, "octo")
        );
    }

    /// Waits for a token while GitHub gives `answers` in turn; the seconds
    /// waited before each question are returned beside the outcome.
    fn wait_through(answers: &[serde_json::Value]) -> (Result<String>, Vec<u64>) {
        let github = GitHub::start();
        for answer in answers {
            github.answers("/token", 200, answer.clone());
        }
        let flow = DeviceCodeResponse {
            device_code: "dc".into(),
            user_code: "ABCD-1234".into(),
            verification_uri: "https://example.test/device".into(),
            expires_in: 900,
            interval: 1,
        };
        let mut waits = Vec::new();
        let token = wait_for_token_at(&github.url("/token"), "me", &flow, |wait| {
            waits.push(wait.as_secs())
        });
        (token, waits)
    }

    #[test]
    fn waiting_slows_down_when_github_asks() {
        let (token, waits) = wait_through(&[
            serde_json::json!({ "error": "authorization_pending" }),
            serde_json::json!({ "error": "slow_down" }),
            serde_json::json!({ "access_token": "tok" }),
        ]);
        assert_eq!(token.unwrap(), "tok");
        // Never faster than every 5 seconds, whatever the flow says.
        assert_eq!(waits, [5, 5, 10]);
    }

    #[test]
    fn waiting_ends_when_the_sign_in_is_denied_or_expired() {
        for (code, message) in [
            ("access_denied", "GitHub device flow denied"),
            ("expired_token", "GitHub device code expired"),
        ] {
            let (token, waits) = wait_through(&[
                serde_json::json!({ "error": "authorization_pending" }),
                serde_json::json!({ "error": code }),
            ]);
            assert_eq!(token.unwrap_err().to_string(), message);
            assert_eq!(waits, [5, 5]);
        }
    }

    fn response(token: Option<&str>, error: Option<&str>) -> AccessTokenResponse {
        AccessTokenResponse {
            access_token: token.map(str::to_string),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn poll_token_wins_over_error() {
        let state = interpret_poll_response(response(Some("tok"), Some("slow_down"))).unwrap();
        assert!(matches!(state, DevicePollState::Authorized(t) if t == "tok"));
    }

    #[test]
    fn poll_pending_and_slow_down_are_not_errors() {
        let pending = interpret_poll_response(response(None, Some("authorization_pending")));
        assert!(matches!(pending.unwrap(), DevicePollState::Pending));
        let slow = interpret_poll_response(response(None, Some("slow_down")));
        assert!(matches!(slow.unwrap(), DevicePollState::SlowDown));
    }

    #[test]
    fn poll_terminal_errors_carry_distinct_messages() {
        let msg = |e: Option<&str>| {
            interpret_poll_response(response(None, e))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(msg(Some("expired_token")), "GitHub device code expired");
        assert_eq!(msg(Some("access_denied")), "GitHub device flow denied");
        assert_eq!(msg(Some("weird")), "GitHub auth error: weird");
        assert_eq!(msg(None), "Missing access token in GitHub response");
    }

    #[test]
    fn slow_down_backoff_adds_five_seconds_and_caps_at_thirty() {
        assert_eq!(slowed_interval(5), 10);
        assert_eq!(slowed_interval(26), 30);
        assert_eq!(slowed_interval(30), 30);
        assert_eq!(slowed_interval(100), 30);
    }

    #[test]
    fn device_code_response_defaults_missing_timing_fields() {
        let parsed: DeviceCodeResponse = serde_json::from_str(
            r#"{"device_code":"dc","user_code":"ABCD-1234","verification_uri":"https://example.test/device"}"#,
        )
        .unwrap();
        assert_eq!(parsed.device_code, "dc");
        assert_eq!(parsed.user_code, "ABCD-1234");
        assert_eq!(parsed.expires_in, 0);
        assert_eq!(parsed.interval, 0);
    }

    #[test]
    fn access_token_response_parses_error_payload() {
        let parsed: AccessTokenResponse =
            serde_json::from_str(r#"{"error":"authorization_pending","error_description":"x"}"#)
                .unwrap();
        assert_eq!(parsed.access_token, None);
        assert_eq!(parsed.error.as_deref(), Some("authorization_pending"));
    }

    #[test]
    fn github_user_payload_maps_to_profile_ignoring_extra_fields() {
        let user: GitHubUserResponse = serde_json::from_str(
            r#"{"id":42,"login":"octo","name":null,"avatar_url":"https://a.test/x.png","bio":"ignored"}"#,
        )
        .unwrap();
        assert_eq!(
            profile_from_user(user),
            AuthProfile {
                github_user_id: 42,
                login: "octo".into(),
                display_name: None,
                avatar_url: Some("https://a.test/x.png".into()),
            }
        );
    }

    #[test]
    fn auth_profile_json_round_trips() {
        let profile = AuthProfile {
            github_user_id: 7,
            login: "someone".into(),
            display_name: Some("Some One".into()),
            avatar_url: None,
        };
        let json = serde_json::to_string_pretty(&profile).unwrap();
        assert_eq!(serde_json::from_str::<AuthProfile>(&json).unwrap(), profile);
    }

    #[test]
    fn cache_paths_are_distinct_files_in_one_directory() {
        let profile = profile_cache_path().unwrap();
        let token = token_cache_path().unwrap();
        assert_eq!(profile.parent(), token.parent());
        assert_ne!(profile.file_name(), token.file_name());
    }
}
