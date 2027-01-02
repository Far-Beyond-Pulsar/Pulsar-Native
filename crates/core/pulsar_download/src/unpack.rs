//! Writing what a downloaded file holds into a folder.
//!
//! A `.tar.gz`, a `.zip`, a `.gz` of one file and a plain program file are
//! accepted. Nothing is written outside the folder: an entry with an absolute
//! path, `..`, a drive prefix, or that is a link or a device is refused, as is
//! an archive with too many entries or too much in it. Nothing is overwritten.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use engine_fs::{FsProvider as _, LocalFsProvider};

use crate::names::is_safe_component;

/// How much one archive may hold.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub entries: usize,
    /// Unpacked.
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 10_000,
            bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// Room for tar's own headers and padding on top of [`Limits::bytes`].
const TAR_OVERHEAD: u64 = 64 * 1024 * 1024;

/// Unpack `bytes`, the release file named `asset`, into `dest`, which should be
/// an empty folder. A `.gz` that is not a tar, and a plain file, are written as
/// `program_file`. A file of that name, and one the archive marks executable,
/// is made executable. The answer is the files written, relative to `dest`.
pub fn unpack(
    bytes: &[u8],
    asset: &str,
    dest: &Path,
    program_file: &str,
) -> Result<Vec<PathBuf>, String> {
    unpack_with(bytes, asset, dest, program_file, Limits::default())
}

/// [`unpack`] with other limits.
pub fn unpack_with(
    bytes: &[u8],
    asset: &str,
    dest: &Path,
    program_file: &str,
    limits: Limits,
) -> Result<Vec<PathBuf>, String> {
    let mut writer = Writer {
        dest,
        program_file,
        limits,
        entries: 0,
        total: 0,
        files: Vec::new(),
        disk: LocalFsProvider::new(),
    };
    writer
        .disk
        .create_dir_all(dest)
        .map_err(|e| format!("could not create {}: {e:#}", dest.display()))?;
    let name = asset.to_ascii_lowercase();
    let gzip = || flate2::read::GzDecoder::new(bytes);
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        writer.tar(gzip().take(limits.bytes.saturating_add(TAR_OVERHEAD)))?;
    } else if name.ends_with(".gz") {
        let mut plain = Vec::new();
        gzip()
            .take(limits.bytes.saturating_add(TAR_OVERHEAD))
            .read_to_end(&mut plain)
            .map_err(|e| format!("the download is not a gzip file: {e}"))?;
        if plain.get(257..262) == Some(b"ustar".as_slice()) {
            writer.tar(Cursor::new(plain))?;
        } else {
            writer.count()?;
            writer.file(PathBuf::from(program_file), Cursor::new(plain), true)?;
        }
    } else if name.ends_with(".zip") {
        writer.zip(bytes)?;
    } else {
        writer.count()?;
        writer.file(PathBuf::from(program_file), bytes, true)?;
    }
    Ok(writer.files)
}

struct Writer<'a> {
    dest: &'a Path,
    program_file: &'a str,
    limits: Limits,
    entries: usize,
    total: u64,
    files: Vec<PathBuf>,
    disk: LocalFsProvider,
}

impl Writer<'_> {
    fn count(&mut self) -> Result<(), String> {
        self.entries += 1;
        if self.entries > self.limits.entries {
            return Err(format!(
                "the archive has more than {} entries",
                self.limits.entries
            ));
        }
        Ok(())
    }

    /// The path of the entry `raw` inside the folder; `None`: the folder
    /// itself.
    fn inside(&self, raw: &str) -> Result<Option<PathBuf>, String> {
        let refused = || format!("the archive has an entry that leaves its folder: {raw:?}");
        if raw.starts_with('/') {
            return Err(refused());
        }
        let mut path = PathBuf::new();
        for part in raw.split('/').filter(|part| !matches!(*part, "" | ".")) {
            if !is_safe_component(part) {
                return Err(refused());
            }
            path.push(part);
        }
        Ok((!path.as_os_str().is_empty()).then_some(path))
    }

    fn folder(&self, path: &Path) -> Result<(), String> {
        self.disk
            .create_dir_all(&self.dest.join(path))
            .map_err(|e| format!("could not create {}: {e:#}", path.display()))
    }

    fn file(&mut self, path: PathBuf, reader: impl Read, executable: bool) -> Result<(), String> {
        let left = self.limits.bytes - self.total;
        let mut content = Vec::new();
        reader
            .take(left.saturating_add(1))
            .read_to_end(&mut content)
            .map_err(|e| format!("could not unpack {}: {e}", path.display()))?;
        if content.len() as u64 > left {
            return Err(format!(
                "the archive holds more than {} bytes",
                self.limits.bytes
            ));
        }
        self.total += content.len() as u64;
        let executable = executable
            || path
                .file_name()
                .is_some_and(|name| name == self.program_file);
        let target = self.dest.join(&path);
        if executable {
            self.disk.create_executable_file(&target, &content)
        } else {
            self.disk.create_file(&target, &content)
        }
        .map_err(|e| format!("could not write {}: {e:#}", path.display()))?;
        self.files.push(path);
        Ok(())
    }

    fn tar(&mut self, reader: impl Read) -> Result<(), String> {
        let broken = |e: std::io::Error| format!("the download is not a tar archive: {e}");
        let mut archive = tar::Archive::new(reader);
        for entry in archive.entries().map_err(broken)? {
            let mut entry = entry.map_err(broken)?;
            let kind = entry.header().entry_type();
            // What `git archive` puts first: a comment, not an entry.
            if kind == tar::EntryType::XGlobalHeader {
                continue;
            }
            self.count()?;
            let raw = String::from_utf8(entry.path_bytes().into_owned())
                .map_err(|_| "the archive has a name that is not text".to_string())?;
            let Some(path) = self.inside(&raw)? else {
                continue;
            };
            match kind {
                tar::EntryType::Directory => self.folder(&path)?,
                tar::EntryType::Regular if raw.ends_with('/') => self.folder(&path)?,
                tar::EntryType::Regular | tar::EntryType::Continuous => {
                    let executable = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
                    self.file(path, &mut entry, executable)?;
                }
                _ => return Err(format!("the archive has a link or a special file: {raw:?}")),
            }
        }
        Ok(())
    }

    fn zip(&mut self, bytes: &[u8]) -> Result<(), String> {
        let broken = |e: zip::result::ZipError| format!("the download is not a zip file: {e}");
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(broken)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(broken)?;
            self.count()?;
            // Some Windows tools separate with `\`.
            let raw = entry.name().map_err(broken)?.replace('\\', "/");
            let mode = entry.unix_mode();
            let special =
                mode.is_some_and(|mode| !matches!(mode & 0o170_000, 0 | 0o100_000 | 0o040_000));
            if entry.is_symlink() || special {
                return Err(format!("the archive has a link or a special file: {raw:?}"));
            }
            let Some(path) = self.inside(&raw)? else {
                continue;
            };
            if entry.is_dir() || raw.ends_with('/') {
                self.folder(&path)?;
            } else {
                let executable = mode.is_some_and(|mode| mode & 0o111 != 0);
                self.file(path, &mut entry, executable)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    const PROGRAM: &str = "server";

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// A `.tar.gz` of entries whose names are written as they are, so that the
    /// ones a builder refuses to write can be tried.
    fn tar_gz(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, kind, content) in entries {
            let mut header = tar::Header::new_ustar();
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(*kind);
            header.set_mode(0o644);
            header.set_size(content.len() as u64);
            header.set_cksum();
            builder.append(&header, *content).unwrap();
        }
        gz(&builder.into_inner().unwrap())
    }

    fn zip_of(names: &[&str]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for name in names {
            writer.start_file(*name, options).unwrap();
            writer.write_all(b"x").unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn try_unpack(bytes: &[u8], asset: &str, limits: Limits) -> Result<Vec<PathBuf>, String> {
        let dir = tempfile::tempdir().unwrap();
        unpack_with(bytes, asset, &dir.path().join("out"), PROGRAM, limits)
    }

    #[test]
    fn a_tar_gz_and_a_zip_are_unpacked() {
        let tar = tar_gz(&[
            ("dir/", tar::EntryType::Directory, b""),
            ("dir/server", tar::EntryType::Regular, b"run"),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let files = unpack(&tar, "a.tar.gz", dir.path(), PROGRAM).unwrap();
        assert_eq!(files, [Path::new("dir").join("server")]);
        assert_eq!(std::fs::read(dir.path().join(&files[0])).unwrap(), b"run");

        let dir = tempfile::tempdir().unwrap();
        let files = unpack(&zip_of(&["a/b", "c"]), "a.zip", dir.path(), PROGRAM).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(std::fs::read(dir.path().join("a").join("b")).unwrap(), b"x");
    }

    #[test]
    fn a_gz_of_a_program_and_a_plain_file_are_named_after_the_program() {
        for (bytes, asset) in [
            (gz(b"run"), "server-x86.gz"),
            (b"run".to_vec(), "server.exe"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let files = unpack(&bytes, asset, dir.path(), PROGRAM).unwrap();
            assert_eq!(files, [PathBuf::from(PROGRAM)], "{asset}");
            assert_eq!(std::fs::read(dir.path().join(PROGRAM)).unwrap(), b"run");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(dir.path().join(PROGRAM))
                    .unwrap()
                    .permissions()
                    .mode();
                assert_ne!(mode & 0o111, 0, "{asset}");
            }
        }
    }

    #[test]
    fn a_gz_that_is_a_tar_is_unpacked_as_one() {
        let tar = tar_gz(&[("server", tar::EntryType::Regular, b"run")]);
        let files = try_unpack(&tar, "a.gz", Limits::default()).unwrap();
        assert_eq!(files, [PathBuf::from("server")]);
    }

    #[test]
    fn entries_that_leave_the_folder_are_refused() {
        for name in ["../evil", "a/../../evil", "/etc/evil", "c:/evil", "nul"] {
            let tar = tar_gz(&[(name, tar::EntryType::Regular, b"x")]);
            let error = try_unpack(&tar, "a.tar.gz", Limits::default()).unwrap_err();
            assert!(error.contains("leaves its folder"), "{name}: {error}");
        }
        for name in ["../evil", "..\\evil", "/evil", "\\evil", "c:\\evil"] {
            let error = try_unpack(&zip_of(&[name]), "a.zip", Limits::default()).unwrap_err();
            assert!(error.contains("leaves its folder"), "{name}: {error}");
        }
    }

    #[test]
    fn links_and_devices_are_refused() {
        for kind in [
            tar::EntryType::Symlink,
            tar::EntryType::Link,
            tar::EntryType::Char,
            tar::EntryType::Block,
            tar::EntryType::Fifo,
        ] {
            let tar = tar_gz(&[("a", kind, b"")]);
            let error = try_unpack(&tar, "a.tar.gz", Limits::default()).unwrap_err();
            assert!(error.contains("link or a special"), "{kind:?}: {error}");
        }
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .add_symlink("a", "b", zip::write::SimpleFileOptions::default())
            .unwrap();
        let zip = writer.finish().unwrap().into_inner();
        let error = try_unpack(&zip, "a.zip", Limits::default()).unwrap_err();
        assert!(error.contains("link or a special"), "{error}");
    }

    #[test]
    fn too_many_entries_or_too_many_bytes_are_refused() {
        let limits = Limits {
            entries: 1,
            bytes: 4,
        };
        let two = zip_of(&["a", "b"]);
        let error = try_unpack(&two, "a.zip", limits).unwrap_err();
        assert!(error.contains("entries"), "{error}");
        for (bytes, asset) in [
            (
                tar_gz(&[("a", tar::EntryType::Regular, b"12345")]),
                "a.tar.gz",
            ),
            (gz(b"12345"), "a.gz"),
            (b"12345".to_vec(), "a"),
        ] {
            let error = try_unpack(&bytes, asset, limits).unwrap_err();
            assert!(error.contains("bytes"), "{asset}: {error}");
        }
    }

    #[test]
    fn nothing_is_overwritten() {
        let tar = tar_gz(&[
            ("a", tar::EntryType::Regular, b"1"),
            ("a", tar::EntryType::Regular, b"2"),
        ]);
        let error = try_unpack(&tar, "a.tar.gz", Limits::default()).unwrap_err();
        assert!(error.contains("could not write"), "{error}");
    }
}
