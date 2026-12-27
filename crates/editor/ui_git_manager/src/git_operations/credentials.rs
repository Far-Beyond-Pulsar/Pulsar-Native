//! Git credentials for remote operations: the credential store, auth-error
//! detection and the libgit2 callbacks that supply them.

use super::remote_context::{parse_remote_url, same_credential_scope};

/// Returns true if the git2 error indicates an authentication failure.
pub fn is_auth_error(e: &git2::Error) -> bool {
    let msg = e.message().to_lowercase();
    msg.contains("authentication")
        || msg.contains("401")
        || msg.contains("credentials")
        || e.class() == git2::ErrorClass::Http
}

pub(super) fn load_git_credentials(remote_url: &str) -> Option<(String, String)> {
    let entry = keyring::Entry::new("pulsar-git", remote_url).ok()?;
    let secret = entry.get_password().ok()?;
    let mut parts = secret.splitn(2, '\n');
    let username = parts.next()?.to_string();
    let password = parts.next()?.to_string();
    Some((username, password))
}

pub(super) fn store_git_credentials(remote_url: &str, username: &str, password: &str) {
    let Ok(entry) = keyring::Entry::new("pulsar-git", remote_url) else {
        return;
    };

    if let Err(error) = entry.set_password(&format!("{username}\n{password}")) {
        tracing::warn!(%error, "Failed to store Git credentials");
    }
}

pub(super) fn load_stored_credentials(remote_url: &str) -> Option<(String, String)> {
    // Only an address with a server behind it has a saved password. The entry
    // is kept under the address exactly as configured.
    parse_remote_url(remote_url)?;
    load_git_credentials(remote_url)
}

/// Which credentials a connection has already been given.
///
/// libgit2 asks again after a refused SSH credential and sets no limit, so
/// answering with the same one each time never returns. (Its HTTP transport
/// gives up by itself after a few replays.)
#[derive(Default)]
pub(super) struct Offered {
    password: bool,
    ssh_agent: bool,
    server_takes_password: bool,
}

impl Offered {
    /// An agent that answers and then fails ends the connection inside libgit2,
    /// which asks for no further credential. Where the server also takes a
    /// password, word the error so that `is_auth_error` asks the user for one.
    pub(super) fn password_instead_of_agent(&self, error: git2::Error) -> git2::Error {
        let message = error.message();
        // A server that stopped answering is not helped by a password.
        let agent_failed = error.class() == git2::ErrorClass::Ssh
            && message.starts_with("error authenticating")
            && !message.to_lowercase().contains("time");
        if !(self.server_takes_password && agent_failed) {
            return error;
        }

        let message =
            format!("{message}. The server also takes a password: enter your credentials");
        git2::Error::new(error.code(), error.class(), message)
    }
}

/// Answer one credential request from libgit2.
fn next_credential(
    offered: &mut Offered,
    creds: Option<&(String, String)>,
    credential_url: &str,
    url: &str,
    username: Option<&str>,
    allowed_types: git2::CredentialType,
) -> Result<git2::Cred, git2::Error> {
    let http = url.starts_with("https://") || url.starts_with("http://");
    offered.server_takes_password |=
        allowed_types.contains(git2::CredentialType::USER_PASS_PLAINTEXT);

    // An SSH address that names no user (`ssh://host/path`) asks for one before
    // anything else. `ssh` itself would take the local account name.
    if allowed_types.contains(git2::CredentialType::USERNAME) {
        return match creds {
            Some((user, _)) if same_credential_scope(credential_url, url) => {
                git2::Cred::username(user)
            }
            _ => git2::Cred::username(&local_username()),
        };
    }

    if let Some((user, pass)) = creds {
        if (http || !offered.password)
            && same_credential_scope(credential_url, url)
            && allowed_types.contains(git2::CredentialType::USER_PASS_PLAINTEXT)
        {
            offered.password = true;
            // libgit2 refuses an SSH login whose user differs from the one in
            // the address, so that one wins over the typed one.
            let user = match username {
                Some(from_address) if !http => from_address,
                _ => user,
            };
            return git2::Cred::userpass_plaintext(user, pass);
        }
    }

    if !offered.ssh_agent && allowed_types.contains(git2::CredentialType::SSH_KEY) {
        offered.ssh_agent = true;
        if let Ok(credential) = git2::Cred::ssh_key_from_agent(username.unwrap_or("git")) {
            return Ok(credential);
        }
    }

    if allowed_types.contains(git2::CredentialType::DEFAULT) {
        if let Ok(credential) = git2::Cred::default() {
            return Ok(credential);
        }
    }

    // A server that takes keys only: a username and password prompt cannot
    // help, so this message must not read as one `is_auth_error` accepts.
    if allowed_types.contains(git2::CredentialType::SSH_KEY)
        && !allowed_types.contains(git2::CredentialType::USER_PASS_PLAINTEXT)
    {
        return Err(git2::Error::from_str(
            "the server accepted no key from the SSH agent. Start the agent, \
             load your key with `ssh-add` and try again",
        ));
    }

    Err(git2::Error::from_str("No credentials available"))
}

fn local_username() -> String {
    let variable = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(variable).unwrap_or_else(|_| "git".to_string())
}

/// Add what the user can do to an SSH host key or agent failure.
///
/// On Windows libssh2 is built on the system's own cryptography, which checks
/// RSA host keys only, while OpenSSH usually records just the server's ed25519
/// key in `known_hosts`.
pub(super) fn explain_remote_error(error: git2::Error) -> git2::Error {
    if error.class() != git2::ErrorClass::Ssh {
        return error;
    }

    let advice = if cfg!(windows) && error.message().contains("hostkey") {
        "Pulsar on Windows reads RSA host keys only. To add the server's, run \
         `ssh -o HostKeyAlgorithms=rsa-sha2-512 -T git@<host>`, compare the \
         fingerprint with the one the host publishes, and accept it"
    } else if error.message().starts_with("error authenticating") {
        // The agent failed after it was reached. (One that cannot be reached
        // counts as a refused key, and libgit2 asks for the next credential.)
        "Start the SSH agent, load your key with `ssh-add` and try again"
    } else {
        return error;
    };

    let message = format!("{}. {advice}", error.message());
    git2::Error::new(error.code(), error.class(), message)
}

/// Build remote callbacks using credentials scoped to the selected remote URL.
pub(super) fn make_callbacks(
    creds: Option<(String, String)>,
    credential_url: String,
    offered: &mut Offered,
) -> git2::RemoteCallbacks<'_> {
    let mut callbacks = git2::RemoteCallbacks::new();
    callbacks.credentials(move |url, username, allowed_types| {
        next_credential(
            offered,
            creds.as_ref(),
            &credential_url,
            url,
            username,
            allowed_types,
        )
    });
    callbacks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authentication_failures_are_recognised_by_message_or_class() {
        assert!(is_auth_error(&git2::Error::from_str(
            "Authentication required"
        )));
        assert!(is_auth_error(&git2::Error::from_str(
            "unexpected HTTP status: 401"
        )));
        assert!(!is_auth_error(&git2::Error::from_str(
            "reference not found"
        )));
    }

    #[test]
    fn libgit2_is_built_with_both_network_transports() {
        let version = git2::Version::get();
        assert!(version.https(), "git2 needs its `https` feature");
        assert!(version.ssh(), "git2 needs its `ssh` feature");
    }

    #[test]
    fn a_refused_ssh_agent_is_not_offered_again() {
        let url = "git@example.com:owner/repo.git";
        let allowed = git2::CredentialType::SSH_KEY;
        let mut offered = Offered::default();
        let mut ask = || next_credential(&mut offered, None, url, url, Some("git"), allowed);

        assert!(ask().is_ok());
        let error = ask().err().expect("the second request must fail");
        assert!(error.message().contains("ssh-add"));
        assert!(!is_auth_error(&error));
    }

    #[test]
    fn a_refused_password_is_offered_once_over_ssh_and_again_over_http() {
        let creds = ("user".to_string(), "secret".to_string());
        let allowed = git2::CredentialType::USER_PASS_PLAINTEXT;
        let ask_twice = |url: &str| {
            let mut offered = Offered::default();
            let mut ask = || {
                next_credential(&mut offered, Some(&creds), url, url, Some("user"), allowed).is_ok()
            };
            (ask(), ask())
        };

        assert_eq!(ask_twice("ssh://example.com/repo.git"), (true, false));
        assert_eq!(ask_twice("https://example.com/repo.git"), (true, true));
    }

    #[test]
    fn an_ssh_address_without_a_user_is_given_one() {
        let url = "ssh://example.com/repo.git";
        let credential = next_credential(
            &mut Offered::default(),
            None,
            url,
            url,
            None,
            git2::CredentialType::USERNAME,
        )
        .expect("a username");
        assert!(credential.has_username());
    }

    fn agent_error(detail: &str) -> git2::Error {
        git2::Error::new(
            git2::ErrorCode::GenericError,
            git2::ErrorClass::Ssh,
            format!("error authenticating: {detail}"),
        )
    }

    #[test]
    fn a_failing_ssh_agent_says_what_to_do() {
        let error = explain_remote_error(agent_error("agent list id failed"));
        assert!(error.message().contains("ssh-add"));
        assert!(!is_auth_error(&error));
    }

    #[test]
    fn a_server_that_takes_passwords_gets_the_prompt_when_the_agent_gives_nothing() {
        let url = "git@example.com:owner/repo.git";
        let allowed = git2::CredentialType::SSH_KEY | git2::CredentialType::USER_PASS_PLAINTEXT;

        // No agent running: libgit2 takes that as a refused key and asks again.
        let mut offered = Offered::default();
        let mut ask = || next_credential(&mut offered, None, url, url, Some("git"), allowed);
        assert!(ask().is_ok());
        assert!(is_auth_error(&ask().err().expect("no second credential")));

        // An agent that fails later ends the connection inside libgit2.
        let error = offered.password_instead_of_agent(agent_error("agent list id failed"));
        assert!(is_auth_error(&explain_remote_error(error)));

        let stalled = offered.password_instead_of_agent(agent_error("API timeout expired"));
        assert!(!is_auth_error(&stalled));
        let keys_only = Offered::default().password_instead_of_agent(agent_error("failed"));
        assert!(!is_auth_error(&keys_only));
    }

    #[test]
    fn an_ssh_host_key_failure_says_what_to_do_on_windows() {
        let error = explain_remote_error(git2::Error::new(
            git2::ErrorCode::Certificate,
            git2::ErrorClass::Ssh,
            "invalid or unknown remote ssh hostkey",
        ));
        assert_eq!(error.message().contains("RSA host keys"), cfg!(windows));
        assert_eq!(error.code(), git2::ErrorCode::Certificate);
        assert!(!is_auth_error(&error));
    }
}
