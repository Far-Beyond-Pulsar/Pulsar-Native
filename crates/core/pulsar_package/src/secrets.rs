//! Looking for private keys and access tokens in what a package gives players.
//!
//! Only shapes that are rarely anything else are looked for, and a finding names
//! the file and the kind, never the text that was found. The content is read as
//! it is cooked ([`check_content`]); the program and what lies beside it, once
//! built ([`secrets_in`]).

use std::fmt;
use std::path::Path;

use engine_fs::virtual_fs;

/// What a file seems to hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Secret {
    PrivateKey,
    AccessToken,
    /// Some games ship these on purpose, so they never fail a package.
    GoogleApiKey,
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PrivateKey => "a private key",
            Self::AccessToken => "an access token or secret key",
            Self::GoogleApiKey => "a Google API key (check that it is restricted)",
        })
    }
}

/// How many bytes of `rest` from its start are all `allowed`.
fn run(rest: &[u8], allowed: fn(u8) -> bool) -> usize {
    rest.iter().take_while(|&&byte| allowed(byte)).count()
}

fn alnum(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn word(byte: u8) -> bool {
    alnum(byte) || byte == b'_'
}

fn token_byte(byte: u8) -> bool {
    word(byte) || byte == b'-'
}

/// Whether `rest` starts a PEM private key: its header line and then key data.
/// The header alone is in every program that can read keys.
fn private_key(rest: &[u8]) -> bool {
    let Some(label) = rest.strip_prefix(b"-----BEGIN ") else {
        return false;
    };
    let Some(end) = label
        .windows(5)
        .take(40)
        .position(|window| window == b"-----")
    else {
        return false;
    };
    let name = &label[..end];
    if !(name.ends_with(b"PRIVATE KEY") || name.ends_with(b"PRIVATE KEY BLOCK")) {
        return false;
    }
    let mut body = &label[end + 5..];
    let mut lines = false;
    loop {
        // A line break, also as it is written inside a JSON string.
        if let Some(after) = [&b"\r"[..], b"\n", b"\\r", b"\\n"]
            .iter()
            .find_map(|sep| body.strip_prefix(*sep))
        {
            lines = true;
            body = after;
        } else if body.starts_with(b"Proc-Type:") || body.starts_with(b"DEK-Info:") {
            return lines;
        } else {
            break;
        }
    }
    lines && run(body, |byte| alnum(byte) || byte == b'+' || byte == b'/') >= 32
}

/// The secret that starts at the start of `rest`.
fn secret_at(rest: &[u8]) -> Option<Secret> {
    if private_key(rest) {
        return Some(Secret::PrivateKey);
    }
    // Each with the fewest characters that follow the prefix in a real one.
    let tokens: [(&[u8], usize, fn(u8) -> bool); 9] = [
        (b"ghp_", 36, alnum),
        (b"gho_", 36, alnum),
        (b"ghu_", 36, alnum),
        (b"ghs_", 36, alnum),
        (b"ghr_", 36, alnum),
        (b"github_pat_", 60, word),
        (b"sk-ant-", 32, token_byte),
        (b"sk-proj-", 40, token_byte),
        (b"sk_live_", 24, alnum),
    ];
    let follows = |prefix: &[u8], fewest: usize, allowed: fn(u8) -> bool| {
        rest.strip_prefix(prefix)
            .is_some_and(|after| run(after, allowed) >= fewest)
    };
    if tokens
        .iter()
        .any(|&(prefix, fewest, allowed)| follows(prefix, fewest, allowed))
    {
        return Some(Secret::AccessToken);
    }
    // AWS access key ids are exactly this long.
    if rest.strip_prefix(b"AKIA").is_some_and(|after| {
        run(after, |byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit()
        }) == 16
    }) {
        return Some(Secret::AccessToken);
    }
    // Slack: the kind, then a number, then more.
    if [b"xoxb-", b"xoxp-", b"xoxa-", b"xoxr-", b"xoxs-"]
        .iter()
        .any(|&prefix| {
            rest.strip_prefix(prefix).is_some_and(|after| {
                let digits = run(after, |byte| byte.is_ascii_digit());
                digits >= 8 && after.get(digits) == Some(&b'-')
            })
        })
    {
        return Some(Secret::AccessToken);
    }
    follows(b"AIza", 35, token_byte).then_some(Secret::GoogleApiKey)
}

/// The secret in `bytes` that matters most: a Google key only when there is
/// nothing else.
pub(crate) fn secret_in(bytes: &[u8]) -> Option<Secret> {
    let mut google = None;
    for (at, &byte) in bytes.iter().enumerate() {
        if !matches!(byte, b'-' | b'g' | b's' | b'A' | b'x') {
            continue;
        }
        // A token is not the middle of a longer word.
        if byte != b'-' && at > 0 && alnum(bytes[at - 1]) {
            continue;
        }
        match secret_at(&bytes[at..]) {
            Some(Secret::GoogleApiKey) => google = Some(Secret::GoogleApiKey),
            Some(secret) => return Some(secret),
            None => {}
        }
    }
    google
}

/// Whether a file of this name is where people keep secrets.
fn secret_name(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    let example = [".example", ".sample", ".template"]
        .iter()
        .any(|suffix| name.ends_with(suffix));
    (name == ".env" || (name.starts_with(".env.") && !example))
        || matches!(name.as_str(), "id_rsa" | "id_ed25519" | "id_ecdsa")
}

/// What is wrong with the file shipped as `name`, and whether it is sure enough
/// to fail a package for.
pub(crate) fn problem(name: &str, held: Option<Secret>) -> Option<(String, bool)> {
    match held {
        Some(secret) => Some((
            format!("{name} holds {secret}"),
            secret != Secret::GoogleApiKey,
        )),
        None => secret_name(name).then(|| (format!("{name} is a file of secrets"), true)),
    }
}

/// What of the built game in `folder` holds a secret, one line for each file.
/// Its content was checked as it was cooked, and is not read.
pub(crate) fn secrets_in(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut waiting = vec![folder.to_path_buf()];
    while let Some(dir) = waiting.pop() {
        let entries = match virtual_fs::list_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                found.push(format!("{} could not be read: {error:#}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let path = dir.join(&entry.name);
            if entry.is_dir {
                if entry.name != pulsar_content::CONTENT_DIR_NAME {
                    waiting.push(path);
                }
                continue;
            }
            match virtual_fs::read_file(&path) {
                Ok(bytes) => {
                    let name = path.display().to_string().replace('\\', "/");
                    if let Some((problem, _)) = problem(&name, secret_in(&bytes)) {
                        found.push(problem);
                    }
                }
                Err(error) => {
                    found.push(format!("{} could not be read: {error:#}", path.display()));
                }
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    // Put together here, so that no file of the repository looks like a secret.
    fn key() -> String {
        format!(
            "-----BEGIN {} KEY-----\n{}\n",
            "RSA PRIVATE",
            "MIIEow".repeat(8)
        )
    }

    fn token(prefix: &str, length: usize) -> String {
        format!("{prefix}{}", "A1".repeat(length).split_at(length).0)
    }

    #[test]
    fn keys_and_tokens_are_found() {
        for text in [
            key(),
            serde_json::json!({ "key": key() }).to_string(),
            format!("token = \"{}\"", token("ghp_", 36)),
            token("github_pat_", 70),
            token("sk-ant-", 40),
            token("sk_live_", 24),
            token("AKIA", 16),
            format!("xoxb-{}-{}", "1234567890", token("", 20)),
        ] {
            let secret = secret_in(text.as_bytes());
            assert!(
                matches!(secret, Some(Secret::PrivateKey | Secret::AccessToken)),
                "{text:?}: {secret:?}"
            );
        }
        let google = token("AIza", 35);
        assert_eq!(secret_in(google.as_bytes()), Some(Secret::GoogleApiKey));
        let both = format!("{google} {}", token("ghp_", 36));
        assert_eq!(secret_in(both.as_bytes()), Some(Secret::AccessToken));
    }

    #[test]
    fn what_only_looks_like_the_start_of_one_is_not() {
        for text in [
            format!("-----BEGIN {} KEY-----", "PRIVATE"),
            format!("-----BEGIN {} KEY-----\0-----END", "PRIVATE"),
            format!("-----BEGIN PUBLIC KEY-----\n{}", "MIIEow".repeat(8)),
            "ghp_ sk-ant- AKIA xoxb- AIza".to_owned(),
            token("ghp_", 20),
            token("AKIA", 24),
            format!("x{}", token("ghp_", 36)),
            "the task-project-and-risk-assessment-for-every-single-level".to_owned(),
        ] {
            assert_eq!(secret_in(text.as_bytes()), None, "{text:?}");
        }
    }

    #[test]
    fn files_of_secrets_are_known_by_name() {
        assert!(secret_name(".env"));
        assert!(secret_name("config/.env.production"));
        assert!(secret_name("keys/id_ed25519"));
        assert!(!secret_name(".env.example"));
        assert!(!secret_name("id_rsa.pub"));
        assert!(!secret_name("environment.json"));
    }

    #[test]
    fn a_built_file_with_a_secret_is_found_and_not_quoted() {
        let built = tempfile::tempdir().unwrap();
        let secret = token("ghp_", 36);
        let write = |path: &str, text: &str| {
            let path = built.path().join(path);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        };
        write("game", &format!("..{secret}.."));
        write("libs/clean", "nothing here");
        write("Content/a.pak", &secret);
        let found = secrets_in(built.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("game holds an access token"), "{found:?}");
        assert!(!found[0].contains(&secret), "{found:?}");
    }
}
