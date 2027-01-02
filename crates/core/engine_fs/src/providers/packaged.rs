//! [`PackagedFsProvider`]: a game's packaged content held in memory and only
//! read. A browser has no disk, so a web game fetches the files of its content
//! over HTTP before it starts and serves them from here through
//! [`crate::virtual_fs`].
//!
//! HTTP has no directory listing: the content folder carries
//! [`PACKAGED_INDEX_FILE`], one content-relative path per line (`/`
//! separators), naming every file to fetch.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::future::Future;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Result};

use super::{FsAccess, FsEntry, FsMetadata, FsProvider, ReadSeek};

/// The list of a packaged content folder's files.
pub const PACKAGED_INDEX_FILE: &str = "content.index";

/// Read-only files under one (virtual) root folder.
pub struct PackagedFsProvider {
    root: PathBuf,
    /// Keyed by the path from the root, `/` separated.
    files: BTreeMap<String, Arc<[u8]>>,
}

impl PackagedFsProvider {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            files: BTreeMap::new(),
        }
    }

    /// Adds the file `rel` (from the root, `/` separated).
    pub fn insert(&mut self, rel: &str, bytes: Vec<u8>) -> Result<()> {
        let rel = checked_rel(rel)?;
        self.files.insert(rel, bytes.into());
        Ok(())
    }

    /// Every file [`PACKAGED_INDEX_FILE`] names, read with `fetch` from the
    /// folder at `base`, under the virtual folder `root`.
    pub async fn load<F, Fut>(root: impl Into<PathBuf>, base: &str, fetch: F) -> Result<Self>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        let base = base.trim_end_matches('/');
        let index = fetch(format!("{base}/{PACKAGED_INDEX_FILE}")).await?;
        let index = String::from_utf8(index)
            .map_err(|error| anyhow::anyhow!("{PACKAGED_INDEX_FILE} is not text: {error}"))?;
        let mut provider = Self::new(root);
        for line in index.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let rel = checked_rel(line)?;
            let bytes = fetch(format!("{base}/{}", encoded(&rel))).await?;
            provider.files.insert(rel, bytes.into());
        }
        Ok(provider)
    }

    /// The key of `path`: `Some("")` for the root itself, `None` outside it.
    fn key(&self, path: &Path) -> Option<String> {
        let rest = path.strip_prefix(&self.root).ok()?;
        let mut parts = Vec::new();
        for component in rest.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str()?),
                Component::CurDir => {}
                _ => return None,
            }
        }
        Some(parts.join("/"))
    }

    fn file(&self, path: &Path) -> Result<&Arc<[u8]>> {
        self.key(path)
            .and_then(|key| self.files.get(&key))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{} is not in the packaged content", path.display()),
                )
                .into()
            })
    }

    /// The files below the folder `key`, with their paths from it.
    fn below<'a>(&'a self, key: &str) -> impl Iterator<Item = (&'a str, &'a Arc<[u8]>)> {
        let prefix = if key.is_empty() {
            String::new()
        } else {
            format!("{key}/")
        };
        self.files
            .iter()
            .filter_map(move |(name, bytes)| name.strip_prefix(&prefix).map(|rest| (rest, bytes)))
    }

    fn is_folder(&self, key: &str) -> bool {
        key.is_empty() || self.below(key).next().is_some()
    }

    fn read_only(&self, path: &Path) -> anyhow::Error {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{}: packaged content is read only", path.display()),
        )
        .into()
    }
}

/// `rel` when it names a file inside the content folder.
fn checked_rel(rel: &str) -> Result<String> {
    let inside = !rel.contains('\\')
        && !rel.contains(':')
        && rel
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !inside {
        bail!("`{rel}` is not a path inside the content folder");
    }
    Ok(rel.to_owned())
}

/// `rel` as the path of a URL.
fn encoded(rel: &str) -> String {
    let mut url = String::with_capacity(rel.len());
    for byte in rel.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

impl FsProvider for PackagedFsProvider {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        Ok(self.file(path)?.to_vec())
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn ReadSeek>> {
        Ok(Box::new(Cursor::new(Arc::clone(self.file(path)?))))
    }

    /// The bytes are already in memory: opening copies nothing.
    fn open_read_streams(&self, _path: &Path) -> bool {
        true
    }

    fn write_file(&self, path: &Path, _content: &[u8]) -> Result<()> {
        Err(self.read_only(path))
    }

    fn create_file(&self, path: &Path, _content: &[u8]) -> Result<()> {
        Err(self.read_only(path))
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        Err(self.read_only(path))
    }

    fn rename(&self, from: &Path, _to: &Path) -> Result<()> {
        Err(self.read_only(from))
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        match self.key(path) {
            Some(key) if self.is_folder(&key) => Ok(()),
            _ => Err(self.read_only(path)),
        }
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        let Some(key) = self.key(path).filter(|key| self.is_folder(key)) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} is not a folder of the packaged content", path.display()),
            )
            .into());
        };
        let mut folders = BTreeSet::new();
        let mut entries = Vec::new();
        for (rest, bytes) in self.below(&key) {
            match rest.split_once('/') {
                Some((folder, _)) => {
                    folders.insert(folder);
                }
                None => entries.push(FsEntry {
                    name: rest.to_owned(),
                    is_dir: false,
                    size: bytes.len() as u64,
                    modified: None,
                }),
            }
        }
        entries.extend(folders.into_iter().map(|name| FsEntry {
            name: name.to_owned(),
            is_dir: true,
            size: 0,
            modified: None,
        }));
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        Ok(self
            .key(path)
            .is_some_and(|key| self.files.contains_key(&key) || self.is_folder(&key)))
    }

    fn metadata(&self, path: &Path) -> Result<FsMetadata> {
        let found = self.key(path).and_then(|key| match self.files.get(&key) {
            Some(bytes) => Some((false, bytes.len() as u64)),
            None => self.is_folder(&key).then_some((true, 0)),
        });
        let Some((is_dir, size)) = found else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} is not in the packaged content", path.display()),
            )
            .into());
        };
        Ok(FsMetadata {
            is_dir,
            size,
            modified: None,
            modified_ns: None,
        })
    }

    fn access(&self, path: &Path) -> Result<FsAccess> {
        self.metadata(path).map(|_| FsAccess::READ_ONLY)
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        if self.exists(path)? {
            Ok(path.to_path_buf())
        } else {
            bail!("{} is not in the packaged content", path.display())
        }
    }

    fn is_symlink(&self, _path: &Path) -> Result<bool> {
        Ok(false)
    }

    fn label(&self) -> &str {
        "Packaged content"
    }
}

/// The body of `url`, fetched by the page the game runs in.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_over_http(url: String) -> Result<Vec<u8>> {
    use wasm_bindgen::{JsCast as _, JsValue};
    use wasm_bindgen_futures::JsFuture;

    let failed = |error: JsValue| anyhow::anyhow!("{url}: {error:?}");
    let window = web_sys::window().ok_or_else(|| anyhow::anyhow!("no browser window"))?;
    let response = JsFuture::from(window.fetch_with_str(&url))
        .await
        .map_err(failed)?;
    let response: web_sys::Response = response.dyn_into().map_err(failed)?;
    if !response.ok() {
        bail!("{url}: HTTP {}", response.status());
    }
    let buffer = JsFuture::from(response.array_buffer().map_err(failed)?)
        .await
        .map_err(failed)?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> PackagedFsProvider {
        let mut fs = PackagedFsProvider::new("content");
        fs.insert("game.toc", b"toc".to_vec()).unwrap();
        fs.insert("assets/a b.bin", b"ab".to_vec()).unwrap();
        fs
    }

    #[test]
    fn files_and_folders_are_read_and_nothing_is_written() {
        let fs = provider();
        let root = Path::new("content");
        assert_eq!(fs.read_file(&root.join("game.toc")).unwrap(), b"toc");
        let mut streamed = Vec::new();
        std::io::Read::read_to_end(
            &mut fs.open_read(&root.join("assets").join("a b.bin")).unwrap(),
            &mut streamed,
        )
        .unwrap();
        assert_eq!(streamed, b"ab");
        assert!(fs.metadata(&root.join("assets")).unwrap().is_dir);
        assert_eq!(fs.metadata(&root.join("game.toc")).unwrap().size, 3);
        let access = fs.access(&root.join("game.toc")).unwrap();
        assert_eq!(access, FsAccess::READ_ONLY);
        assert!(!fs.exists(&root.join("asset")).unwrap());
        assert!(fs.read_file(Path::new("elsewhere/game.toc")).is_err());
        let names: Vec<(String, bool)> = fs
            .list_dir(root)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.name, entry.is_dir))
            .collect();
        assert_eq!(
            names,
            [("assets".to_owned(), true), ("game.toc".to_owned(), false)]
        );
        assert!(fs.write_file(&root.join("game.toc"), b"x").is_err());
        assert!(fs.delete_path(&root.join("game.toc")).is_err());
        // Nor by what it says nothing of itself: that must not seem to work.
        assert!(fs
            .write_file_atomically(&root.join("game.toc"), b"x")
            .is_err());
        assert!(fs.append_file(&root.join("game.toc"), b"x").is_err());
        assert!(fs.create_executable_file(&root.join("new"), b"x").is_err());
        assert_eq!(fs.read_file(&root.join("game.toc")).unwrap(), b"toc");
        assert!(!fs.exists(&root.join("new")).unwrap());
        assert_eq!(
            fs.read_file_prefix(&root.join("game.toc"), 2).unwrap(),
            b"to"
        );
    }

    #[tokio::test]
    async fn the_index_names_what_is_fetched() {
        let fetch = |url: String| async move {
            match url.as_str() {
                "https://game/Content/content.index" => Ok(b"game.toc\r\nassets/a%.bin\n".to_vec()),
                "https://game/Content/game.toc" => Ok(b"toc".to_vec()),
                "https://game/Content/assets/a%25.bin" => Ok(b"ab".to_vec()),
                _ => bail!("404 {url}"),
            }
        };
        let fs = PackagedFsProvider::load("content", "https://game/Content/", fetch)
            .await
            .unwrap();
        assert_eq!(
            fs.read_file(Path::new("content/assets/a%.bin")).unwrap(),
            b"ab"
        );
    }

    #[test]
    fn a_path_that_leaves_the_folder_is_refused() {
        let mut fs = PackagedFsProvider::new("content");
        for rel in ["../x", "/x", "a//b", "a\\b", "c:/x", ""] {
            assert!(fs.insert(rel, Vec::new()).is_err(), "{rel}");
        }
    }
}
