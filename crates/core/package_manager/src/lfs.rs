//! Git LFS: a repository holds a small pointer in place of a large file, and
//! the file itself is asked for over LFS's batch API. Each file is checked
//! against the SHA-256 and the size its pointer names, so what a server
//! answers can only be the right file or an error. A private repository is asked
//! for with the sign-in it was opened with ([`crate::sign_in`]), which goes to
//! github.com only: where an object is, the answer says how to ask for it.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use engine_fs::virtual_fs;
use sha2::{Digest, Sha256};

use crate::id::GitHubRepo;
use crate::project::disk_error;
use crate::sign_in::Login;
use crate::snapshot::hex;
use crate::{Context, Error, Result};

const HEADER: &[u8] = b"version https://git-lfs.github.com/spec/v1\n";
/// A pointer file is smaller than this.
pub(crate) const MOST_POINTER: u64 = 1024;
/// Objects asked for in one request.
const BATCH: usize = 100;
/// A batch answer is small.
const MOST_ANSWER: u64 = 4 * 1024 * 1024;
const MEDIA: &str = "application/vnd.git-lfs+json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pointer {
    /// SHA-256 of the file, 64 hex digits. Used as a file name: nothing else
    /// is accepted.
    pub(crate) oid: String,
    pub(crate) size: u64,
}

/// The pointer `data` is, if it is one.
pub(crate) fn pointer(data: &[u8]) -> Option<Pointer> {
    if data.len() as u64 >= MOST_POINTER || !data.starts_with(HEADER) {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
    };
    let oid = value("oid")?.strip_prefix("sha256:")?;
    let valid = oid.len() == 64 && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    Some(Pointer {
        oid: valid.then(|| oid.to_owned())?,
        size: value("size")?.parse().ok()?,
    })
}

/// Whether the file at `path` is the one `pointer` names.
pub(crate) fn is_object(path: &Path, pointer: &Pointer) -> bool {
    virtual_fs::metadata(path).is_ok_and(|meta| meta.size == pointer.size)
        && virtual_fs::read_file(path).is_ok_and(|data| hex(&Sha256::digest(&data)) == pointer.oid)
}

/// Keep `data` as the object of `pointer`.
pub(crate) fn store(path: &Path, pointer: &Pointer, data: &[u8]) -> Result<()> {
    if data.len() as u64 != pointer.size || hex(&Sha256::digest(data)) != pointer.oid {
        return Err(Error::Fetch(format!(
            "the Git LFS object {} is not what its pointer says",
            pointer.oid
        )));
    }
    if let Some(parent) = path.parent() {
        virtual_fs::create_dir_all(parent).map_err(|e| disk_error(parent, e))?;
    }
    virtual_fs::write_file_atomically(path, data).map_err(|e| disk_error(path, e))
}

#[derive(serde::Deserialize)]
struct Batch {
    #[serde(default)]
    objects: Vec<Object>,
}

#[derive(serde::Deserialize)]
struct Object {
    oid: String,
    actions: Option<Actions>,
}

#[derive(serde::Deserialize)]
struct Actions {
    download: Option<Download>,
}

#[derive(serde::Deserialize)]
struct Download {
    href: String,
    #[serde(default)]
    header: BTreeMap<String, String>,
}

/// What every HTTPS request of this crate starts from.
pub(crate) fn client_builder() -> reqwest::blocking::ClientBuilder {
    // The command line has not chosen one; the editor has, and this then does
    // nothing.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::blocking::Client::builder()
        .user_agent("pulsar-packages")
        .connect_timeout(Duration::from_secs(30))
        .https_only(true)
}

fn client() -> Result<reqwest::blocking::Client> {
    client_builder()
        // In the blocking client this bounds each wait (the answer's headers,
        // then every read), not the whole download: a stall limit.
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| Error::Fetch(e.to_string()))
}

/// Read at most `size` bytes and one more, telling a longer answer from a
/// whole one, and stopping when cancelled.
pub(crate) fn read_body(ctx: &Context<'_>, from: &mut dyn Read, size: u64) -> Result<Vec<u8>> {
    let mut from = from.take(size.saturating_add(1));
    let mut bytes = Vec::new();
    let mut part = vec![0; 256 * 1024];
    loop {
        ctx.checkpoint()?;
        let read = from
            .read(&mut part)
            .map_err(|e| Error::Fetch(e.to_string()))?;
        if read == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&part[..read]);
    }
}

/// Download `wanted` from the LFS server of a GitHub repository to where
/// `place` says. `login` gives what the repository was opened with, or, told
/// that the server asked for one, git's.
pub(crate) fn download(
    ctx: &Context<'_>,
    repo: &GitHubRepo,
    wanted: &[Pointer],
    login: &dyn Fn(bool) -> Result<Option<Login>>,
    place: &dyn Fn(&str) -> std::path::PathBuf,
) -> Result<()> {
    let client = client()?;
    let fail = |e: reqwest::Error| Error::Fetch(format!("{repo}, Git LFS: {e}"));
    let url = format!(
        "{}.git/info/lfs/objects/batch",
        repo.url().trim_end_matches(".git")
    );
    let total: u64 = wanted.iter().map(|p| p.size).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut shown = u64::MAX;
    for batch in wanted.chunks(BATCH) {
        ctx.checkpoint()?;
        let objects: Vec<_> = batch
            .iter()
            .map(|p| serde_json::json!({ "oid": p.oid, "size": p.size }))
            .collect();
        let request = serde_json::json!({
            "operation": "download",
            "transfers": ["basic"],
            "objects": objects,
        });
        let send = |login: Option<&Login>| {
            let mut post = client
                .post(&url)
                .header("Accept", MEDIA)
                .header("Content-Type", MEDIA)
                .body(request.to_string());
            if let Some(login) = login {
                post = post.basic_auth(&login.username, Some(&login.password));
            }
            post.send().map_err(fail)
        };
        let known = login(false)?;
        let mut response = send(known.as_ref())?;
        // How GitHub answers about what it does not show to everyone.
        let hidden = [
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::NOT_FOUND,
        ];
        if known.is_none() && hidden.contains(&response.status()) {
            response = send(login(true)?.as_ref())?;
        }
        let mut response = response.error_for_status().map_err(fail)?;
        let answer = read_body(ctx, &mut response, MOST_ANSWER)?;
        let answer: Batch = serde_json::from_slice(&answer)
            .map_err(|e| Error::Fetch(format!("{repo}, Git LFS: {e}")))?;
        for pointer in batch {
            let Some(download) = answer
                .objects
                .iter()
                .find(|o| o.oid == pointer.oid)
                .and_then(|o| o.actions.as_ref()?.download.as_ref())
            else {
                return Err(Error::Fetch(format!(
                    "{repo} has no Git LFS object {}",
                    pointer.oid
                )));
            };
            let mut request = client.get(&download.href);
            for (name, value) in &download.header {
                request = request.header(name.as_str(), value.as_str());
            }
            let mut response = request
                .send()
                .and_then(reqwest::blocking::Response::error_for_status)
                .map_err(fail)?;
            let data = read_body(ctx, &mut response, pointer.size)?;
            store(&place(&pointer.oid), pointer, &data)?;
            done = done.saturating_add(pointer.size);
            let percent = done.saturating_mul(100) / total;
            if percent != shown {
                shown = percent;
                (ctx.progress)(&format!("downloading large files of {repo}: {percent}%"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_is_read_and_an_unsafe_one_is_not_a_pointer() {
        let oid = "a".repeat(64);
        let text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 12\n");
        assert_eq!(pointer(text.as_bytes()), Some(Pointer { oid, size: 12 }));
        for bad in [
            "version https://git-lfs.github.com/spec/v1\n",
            "version https://git-lfs.github.com/spec/v1\noid sha256:../x\nsize 1\n",
            "plain text",
        ] {
            assert_eq!(pointer(bad.as_bytes()), None, "{bad}");
        }
    }
}
