//! What a fetch, push or pull is about to run against: the remote, its URL
//! and the repository state it was resolved from, so a credential retry can
//! tell the repository changed underneath it.

use engine_fs::{FsProvider as _, LocalFsProvider};
use git2::{ErrorCode, Oid, Repository};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteOperationKind {
    Fetch,
    Push,
    Pull,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteOperationContext {
    pub(super) repository_path: PathBuf,
    pub(super) head_reference: Option<String>,
    pub(super) head_oid: Option<Oid>,
    pub(super) branch_merge: Option<String>,
    pub(super) remote_name: String,
    pub(super) remote_url: String,
    pub(super) fetch_refspecs: Option<Vec<Vec<u8>>>,
}

pub(crate) struct RemoteOperationAttempt {
    pub(crate) result: Result<(), git2::Error>,
    pub(crate) context: Option<RemoteOperationContext>,
}

/// Resolve the remote to use: branch tracking remote → "origin" → first available
pub(super) fn find_remote_name(repo: &Repository) -> Result<String, git2::Error> {
    // Try the upstream remote for the current branch via config
    if let Ok(head) = repo.head() {
        if let Ok(branch_name) = head.shorthand() {
            let key = format!("branch.{}.remote", branch_name);
            if let Ok(remote) = repo.config().and_then(|c| c.get_string(&key)) {
                if !remote.is_empty() {
                    return Ok(remote);
                }
            }
        }
    }
    // Fall back to "origin" if it exists
    if repo.find_remote("origin").is_ok() {
        return Ok("origin".to_string());
    }
    // Last resort: first remote in the list
    let remotes = repo.remotes()?;
    remotes
        .get(0)
        .map(|name| name.map(|name| name.to_string()))?
        .ok_or_else(|| git2::Error::from_str("No remotes configured"))
}

pub(super) fn remote_operation_url(
    remote: &git2::Remote<'_>,
    use_push_url: bool,
) -> Result<String, git2::Error> {
    let url = if use_push_url {
        match remote.pushurl()? {
            Some(url) => url,
            None => remote.url()?,
        }
    } else {
        remote.url()?
    };

    Ok(url.to_owned())
}

pub(super) fn remote_operation_context(
    repo_path: &Path,
    repo: &Repository,
    kind: RemoteOperationKind,
) -> Result<RemoteOperationContext, git2::Error> {
    let (head_reference, head_oid, branch_name) = match repo.head() {
        Ok(head) => {
            let branch_name = if head.is_branch() {
                Some(head.shorthand()?.to_owned())
            } else {
                None
            };
            (Some(head.name()?.to_owned()), head.target(), branch_name)
        }
        Err(error) if matches!(error.code(), ErrorCode::NotFound | ErrorCode::UnbornBranch) => {
            (None, None, None)
        }
        Err(error) => return Err(error),
    };
    let branch_merge = branch_name.as_deref().and_then(|branch_name| {
        repo.config()
            .and_then(|config| config.get_string(&format!("branch.{branch_name}.merge")))
            .ok()
    });
    let remote_name = find_remote_name(repo)?;
    let remote = repo.find_remote(&remote_name)?;
    let remote_url = remote_operation_url(&remote, kind == RemoteOperationKind::Push)?;
    let fetch_refspecs = if matches!(kind, RemoteOperationKind::Fetch | RemoteOperationKind::Pull) {
        Some(
            remote
                .fetch_refspecs()?
                .iter_bytes()
                .map(ToOwned::to_owned)
                .collect(),
        )
    } else {
        None
    };
    let common_dir = repo.commondir();
    let repository_path = LocalFsProvider::new()
        .canonicalize(common_dir)
        .map_err(|error| {
            git2::Error::from_str(&format!(
                "failed to canonicalize repository path {} for {}: {error}",
                common_dir.display(),
                repo_path.display()
            ))
        })?;

    Ok(RemoteOperationContext {
        repository_path,
        head_reference,
        head_oid,
        branch_merge,
        remote_name,
        remote_url,
        fetch_refspecs,
    })
}

pub(super) fn ensure_remote_operation_context(
    expected: &RemoteOperationContext,
    current: &RemoteOperationContext,
) -> Result<(), git2::Error> {
    if expected == current {
        Ok(())
    } else {
        Err(git2::Error::from_str(
            "Git operation target changed; start the operation again",
        ))
    }
}

pub(super) fn context_remote<'repo>(
    repo: &'repo Repository,
    context: &RemoteOperationContext,
    use_push_url: bool,
) -> Result<git2::Remote<'repo>, git2::Error> {
    let remote = repo.find_remote(&context.remote_name)?;
    let current_url = remote_operation_url(&remote, use_push_url)?;
    if current_url != context.remote_url {
        return Err(git2::Error::from_str(
            "Git operation target changed; start the operation again",
        ));
    }

    Ok(remote)
}

/// Read the address of a remote server: a URL, or the scp form
/// `[user@]host:path` that hosts print for SSH, which libgit2 takes as `ssh://`
/// on port 22. `None` for a local path.
pub(super) fn parse_remote_url(address: &str) -> Option<reqwest::Url> {
    let url = if address.contains("://") {
        reqwest::Url::parse(address).ok()?
    } else {
        reqwest::Url::parse(&scp_server(address)?).ok()?
    };
    url.host_str().filter(|host| !host.is_empty())?;
    Some(url)
}

/// The server of an scp-style address, as an `ssh://` URL without its path.
/// Anything whose host is in doubt is `None`, so no password is matched to it.
fn scp_server(address: &str) -> Option<String> {
    let (has_user, server) = match address.split_once('@') {
        Some((user, server)) if !user.contains([':', '/', '\\', '[']) => (true, server),
        _ => (false, address),
    };
    let plain_host = |host: &str| {
        !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };

    let (host, path, port) = if let Some(bracketed) = server.strip_prefix('[') {
        let (inside, rest) = bracketed.split_once(']')?;
        let path = rest.strip_prefix(':')?;
        match inside.split_once(':') {
            // `[host:port]:path`
            Some((host, port)) if !port.contains(':') => {
                if !plain_host(host) {
                    return None;
                }
                (host.to_string(), path, port.parse::<u16>().ok()?)
            }
            // `[ipv6]:path`; the URL parser checks the address.
            _ => (format!("[{inside}]"), path, 22),
        }
    } else {
        let (host, path) = server.split_once(':')?;
        // One letter and no user is a Windows drive.
        if !plain_host(host) || (!has_user && host.len() == 1) {
            return None;
        }
        (host.to_string(), path, 22)
    };

    (!path.is_empty()).then(|| format!("ssh://{host}:{port}"))
}

fn server_port(url: &reqwest::Url) -> Option<u16> {
    url.port_or_known_default()
        .or_else(|| (url.scheme() == "ssh").then_some(22))
}

pub(super) fn same_credential_scope(configured_url: &str, requested_url: &str) -> bool {
    if configured_url == requested_url {
        return true;
    }

    let Some(configured) = parse_remote_url(configured_url) else {
        return false;
    };
    let Some(requested) = parse_remote_url(requested_url) else {
        return false;
    };

    configured.scheme().eq_ignore_ascii_case(requested.scheme())
        && configured
            .host_str()
            .zip(requested.host_str())
            .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
        && server_port(&configured) == server_port(&requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_apply_to_the_same_scheme_host_and_port_only() {
        let url = "https://github.com/org/repo.git";
        assert!(same_credential_scope(url, url));
        assert!(same_credential_scope(
            url,
            "https://GitHub.com/other/repo.git"
        ));
        assert!(same_credential_scope(url, "https://github.com:443/x.git"));
        assert!(!same_credential_scope(
            url,
            "http://github.com/org/repo.git"
        ));
        assert!(!same_credential_scope(
            url,
            "https://evil.example/org/repo.git"
        ));
        assert!(!same_credential_scope(url, "not a url"));
    }

    #[test]
    fn scp_addresses_match_the_same_host_and_port_only() {
        let url = "git@example.com:owner/repo.git";
        for same in [
            "git@Example.com:other/repo.git",
            "ssh://git@example.com/owner/repo.git",
            "ssh://example.com:22/owner/repo.git",
            "[example.com:22]:owner/repo.git",
        ] {
            assert!(same_credential_scope(url, same), "{same}");
        }
        for other in [
            "git@evil.example:owner/repo.git",
            "ssh://git@example.com:2222/owner/repo.git",
            "git@[example.com:2222]:owner/repo.git",
            "https://example.com/owner/repo.git",
            "git@evil.example#example.com:repo.git",
        ] {
            assert!(!same_credential_scope(url, other), "{other}");
        }
    }

    #[test]
    fn local_paths_name_no_server() {
        for path in [
            r"C:\repos\project",
            "C:/repos/project",
            "/srv/git/project",
            "../project",
            "dir/with:colon",
            "file:///srv/git/project",
        ] {
            assert!(parse_remote_url(path).is_none(), "{path}");
        }
        for server in ["host:repo", "git@h:repo", "git@[::1]:repo"] {
            assert!(parse_remote_url(server).is_some(), "{server}");
        }
    }
}
