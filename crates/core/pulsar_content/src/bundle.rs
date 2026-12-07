//! Content carried inside an app package.
//!
//! A platform whose app is one package file may put the game's `Content/`
//! inside it, with an index ([`BundleIndex`], at [`BUNDLE_INDEX_FILE`]). The
//! content loader reads files, so the game unpacks the bundle into its own
//! storage the first time it starts ([`BundleIndex::unpack`]) and runs from
//! there. One bundle is kept: unpacking another removes it first.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};

use crate::CONTENT_DIR_NAME;

/// The index's name at the root of a package's files; the files it lists lie
/// under `Content/` beside it.
pub const BUNDLE_INDEX_FILE: &str = "pulsar-content.json";

/// Written into an unpacked bundle once every file of it is there.
const COMPLETE: &str = ".complete";

/// One file of a bundle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFile {
    /// Content-relative, with `/`.
    pub path: String,
    pub size: u64,
}

/// What a package's bundled content is made of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleIndex {
    /// Differs whenever the files do: hexadecimal digits.
    pub id: String,
    pub files: Vec<BundleFile>,
}

impl BundleIndex {
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// The bundle's content folder, unpacked under `storage`: as it is when it
    /// was unpacked before, else written from `open` (given a file's
    /// content-relative path), after removing whatever else `storage` holds.
    /// `progress` is told the bytes written so far.
    pub fn unpack(
        &self,
        storage: &Path,
        open: impl Fn(&str) -> io::Result<Box<dyn Read>>,
        mut progress: impl FnMut(u64),
    ) -> io::Result<PathBuf> {
        if self.id.is_empty() || !self.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid(format!("bundle id `{}`", self.id)));
        }
        let folder = storage.join(&self.id);
        let content = folder.join(CONTENT_DIR_NAME);
        if virtual_fs::is_file(&folder.join(COMPLETE)) {
            return Ok(content);
        }
        if virtual_fs::is_dir(storage) {
            virtual_fs::delete_path(storage).map_err(io_error)?;
        }
        let mut written = 0;
        let mut buffer = vec![0; 1 << 20];
        for file in &self.files {
            let relative = crate::normalize_rel(&file.path)
                .ok_or_else(|| invalid(format!("bundled path `{}`", file.path)))?;
            let out = content.join(&relative);
            if let Some(parent) = out.parent() {
                virtual_fs::create_dir_all(parent).map_err(io_error)?;
            }
            let mut source = open(&relative)?;
            let mut target = virtual_fs::open_write(&out).map_err(io_error)?;
            let mut size = 0;
            loop {
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                target.write_all(&buffer[..read])?;
                size += read as u64;
                written += read as u64;
                progress(written);
            }
            target.finish().map_err(io_error)?;
            if size != file.size {
                return Err(invalid(format!(
                    "{relative}: the package holds {size} bytes, its index says {}",
                    file.size
                )));
            }
        }
        virtual_fs::create_dir_all(&folder).map_err(io_error)?;
        virtual_fs::write_file(&folder.join(COMPLETE), b"").map_err(io_error)?;
        Ok(content)
    }
}

fn io_error(error: anyhow::Error) -> io::Error {
    error
        .downcast::<io::Error>()
        .unwrap_or_else(|other| io::Error::other(other.to_string()))
}

fn invalid(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(id: &str, files: &[(&str, u64)]) -> BundleIndex {
        BundleIndex {
            id: id.into(),
            files: files
                .iter()
                .map(|(path, size)| BundleFile {
                    path: (*path).into(),
                    size: *size,
                })
                .collect(),
        }
    }

    fn bytes(_: &str) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(&b"data"[..]))
    }

    #[test]
    fn a_bundle_is_unpacked_once_and_replaces_the_one_before() {
        let storage = tempfile::tempdir().unwrap();
        let storage = storage.path().join("content");
        let first = index("a1", &[("game.toc", 4), ("sub/x.pak", 4)]);
        let content = first.unpack(&storage, bytes, |_| {}).unwrap();
        assert_eq!(
            virtual_fs::read_file(&content.join("sub/x.pak")).unwrap(),
            b"data"
        );
        // Already there: nothing is opened.
        let again = first.unpack(&storage, |_| Err(io::Error::other("opened")), |_| {});
        assert_eq!(again.unwrap(), content);
        let second = index("b2", &[("game.toc", 4)]);
        assert!(virtual_fs::is_dir(
            &second.unpack(&storage, bytes, |_| {}).unwrap()
        ));
        assert!(!virtual_fs::is_dir(&content), "one bundle is kept");
    }

    #[test]
    fn a_bundle_that_does_not_match_its_index_is_not_complete() {
        let storage = tempfile::tempdir().unwrap();
        let storage = storage.path().join("content");
        assert!(
            index("c3", &[("game.toc", 9)])
                .unpack(&storage, bytes, |_| {})
                .is_err()
        );
        assert!(!virtual_fs::is_file(&storage.join("c3").join(COMPLETE)));
        assert!(
            index("d4", &[("../x", 4)])
                .unpack(&storage, bytes, |_| {})
                .is_err()
        );
        assert!(index("../d", &[]).unpack(&storage, bytes, |_| {}).is_err());
    }
}
