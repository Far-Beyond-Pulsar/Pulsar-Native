//! Many files replaced and removed at the price of few flushes of the disk.
//!
//! The disk's own cache is what takes long to flush, and it is one for all files.
//! So each new content is written out beside its file, the disk is flushed once
//! for a batch of them, and only then do they take their places.
//!
//! That relies on two things of NTFS: a flush of the disk takes along whatever was
//! written out before, and renames and removals reach the disk in the order they
//! were made, as they go through one log. A driver of someone else's that calls
//! itself NTFS is taken at its word. Where neither is known (another file system, a
//! network share, another system) every file is flushed on its own, as many at once
//! as there are threads, and on Unix the folders are too.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use rayon::prelude::*;

use super::{create_staged, replace_file, LocalFsProvider};
use crate::providers::FsProvider as _;
use crate::{events, FsChangeKind};

/// How many files are written at once where the disk is flushed for many of them:
/// more threads do not make it faster, and they are rayon's, which frames need too.
/// A guess.
const WRITERS: usize = 8;
/// How many files wait beside their places for one flush. A process that ends
/// leaves that many behind. A guess.
const BATCH: usize = 512;

/// What is about to happen to a file, or just did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Staging,
    /// The disk was flushed for this file, and where that is relied on for all that
    /// were staged before too.
    Flushed,
    Staged,
    Placing,
    Removing,
}

/// Hears of every [`Step`]; its error ends the work there.
type Watch<'a> = &'a (dyn Fn(Step, &Path) -> Result<()> + Sync);

/// New content beside the file it is for.
struct Staged {
    path: PathBuf,
    /// The NTFS volume of this machine it is on.
    volume: Option<u32>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        // Nothing is there any more once it took its place.
        let _ = LocalFsProvider::new().remove_quietly(&self.path);
    }
}

/// One that is not written yet.
struct Open {
    // Dropped in this order: closed before it is removed.
    file: File,
    staged: Staged,
}

/// `each` of `items` in their order, no more than [`WRITERS`] at once.
fn on_writers<T: Sync, R: Send>(
    items: &[T],
    each: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let each = &each;
    let shares = items.par_chunks(items.len().div_ceil(WRITERS).max(1));
    let done = shares.flat_map_iter(move |share| share.iter().map(each));
    done.collect()
}

/// Give `staged` the place of `path`. `through`: not back before that is on the
/// disk.
fn place(staged: &Staged, path: &Path, through: bool, watch: Watch) -> Result<()> {
    watch(Step::Placing, path)?;
    replace_file(&staged.path, path, through)
        .with_context(|| format!("Failed to atomically replace '{}'", path.display()))?;
    events::emit(path.to_path_buf(), FsChangeKind::Modified);
    Ok(())
}

impl LocalFsProvider {
    /// [`FsProvider::change_files`](crate::providers::FsProvider::change_files).
    pub(super) fn change_files_impl(
        &self,
        write: &[(PathBuf, &[u8])],
        delete: &[PathBuf],
    ) -> Result<()> {
        self.change_files_watched(write, delete, &|_, _| Ok(()))
    }

    fn change_files_watched(
        &self,
        write: &[(PathBuf, &[u8])],
        delete: &[PathBuf],
        watch: Watch,
    ) -> Result<()> {
        let mut left = write;
        while let Some((last_path, _)) = left[..left.len().min(BATCH)].last() {
            let last = self.open_staged(last_path)?;
            let Some(volume) = last.staged.volume else {
                drop(last);
                self.replace_each(left, watch)?;
                break;
            };
            let (batch, after) = left.split_at(left.len().min(BATCH));
            self.replace_batch(batch, last, volume, watch)?;
            left = after;
        }
        for path in delete {
            watch(Step::Removing, path)?;
            if self.exists(path)? {
                self.delete_path(path)?;
            }
        }
        #[cfg(unix)]
        self.sync_folders_of(write.iter().map(|(path, _)| path).chain(delete))?;
        Ok(())
    }

    /// Replace each file on its own.
    fn replace_each(&self, write: &[(PathBuf, &[u8])], watch: Watch) -> Result<()> {
        write.par_iter().try_for_each(|(path, content)| {
            let staged = self.stage(self.open_staged(path)?, path, content, true, watch)?;
            place(&staged, path, true, watch)
        })
    }

    /// Replace the files of `batch` with one flush of `volume`, where the `last` of
    /// them is. One that is on another is flushed on its own.
    fn replace_batch(
        &self,
        batch: &[(PathBuf, &[u8])],
        last: Open,
        volume: u32,
        watch: Watch,
    ) -> Result<()> {
        let Some(((last_path, last_content), rest)) = batch.split_last() else {
            return Ok(());
        };
        let is_with_last = |staged: &Staged| staged.volume == Some(volume);
        let staged = on_writers(rest, |(path, content)| {
            let open = self.open_staged(path)?;
            let flush = !is_with_last(&open.staged);
            self.stage(open, path, content, flush, watch)
        })?;
        // Not before the others are written out: its flush is theirs too.
        let last = self.stage(last, last_path, last_content, true, watch)?;

        let files: Vec<(&Staged, &PathBuf)> =
            staged.iter().zip(rest.iter().map(|it| &it.0)).collect();
        on_writers(&files, |(staged, path)| {
            place(staged, path, !is_with_last(staged), watch)
        })?;
        // The last one takes the log with it, where the others are.
        place(&last, last_path, true, watch)
    }

    fn open_staged(&self, path: &Path) -> Result<Open> {
        self.check_write_allowed(path)?;
        let (staged_path, file) = create_staged(path)?;
        let staged = Staged {
            volume: self.ntfs_volume(&staged_path, &file),
            path: staged_path,
        };
        Ok(Open { file, staged })
    }

    /// Write `content`, which is for `path`, out to `open`. On NTFS it can still be
    /// in the cache of the disk itself then, unless this is to `flush` that.
    fn stage(
        &self,
        mut open: Open,
        path: &Path,
        content: &[u8],
        flush: bool,
        watch: Watch,
    ) -> Result<Staged> {
        watch(Step::Staging, path)?;
        let at = open.staged.path.display();
        open.file
            .write_all(content)
            .with_context(|| format!("Failed to write staged file '{at}'"))?;
        if flush || !write_out(&open.file) {
            open.file
                .sync_all()
                .with_context(|| format!("Failed to sync staged file '{at}'"))?;
            watch(Step::Flushed, path)?;
        }
        watch(Step::Staged, path)?;
        let Open { file, staged } = open;
        drop(file);
        Ok(staged)
    }

    /// The serial number of the volume `file` is on, if that is NTFS on a disk of
    /// this machine.
    #[cfg(windows)]
    fn ntfs_volume(&self, path: &Path, file: &File) -> Option<u32> {
        use std::path::{Component, Prefix};
        // A share is called NTFS as well, but what a flush does is up to its server.
        let real = self.true_path(path)?;
        let Some(Component::Prefix(prefix)) = real.components().next() else {
            return None;
        };
        let is_disk = matches!(prefix.kind(), Prefix::VerbatimDisk(_));
        is_disk.then(|| windows::ntfs_serial(file)).flatten()
    }

    #[cfg(not(windows))]
    fn ntfs_volume(&self, _path: &Path, _file: &File) -> Option<u32> {
        None
    }

    /// Flush the folders that `files` are in, and those these are in: they can be
    /// new themselves.
    #[cfg(unix)]
    fn sync_folders_of<'a>(&self, files: impl Iterator<Item = &'a PathBuf>) -> Result<()> {
        use std::io::ErrorKind;
        let folders = files.flat_map(|file| file.ancestors().skip(1).take(2));
        let folders: std::collections::BTreeSet<&Path> = folders.collect();
        for folder in folders {
            let named = !folder.as_os_str().is_empty();
            let folder = if named { folder } else { Path::new(".") };
            let Err(error) = self.sync_folder(folder) else {
                continue;
            };
            // Some file systems cannot, and some folders are not ours to open.
            if !matches!(
                error.kind(),
                ErrorKind::InvalidInput | ErrorKind::Unsupported | ErrorKind::PermissionDenied
            ) {
                return Err(error)
                    .with_context(|| format!("Failed to sync '{}'", folder.display()));
            }
        }
        Ok(())
    }
}

/// Write what the system has of `file` to its disk, without flushing the disk.
/// Whether that was done.
#[cfg(windows)]
fn write_out(file: &File) -> bool {
    windows::write_out(file)
}

#[cfg(not(windows))]
fn write_out(_file: &File) -> bool {
    false
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::{AsRawHandle as _, RawHandle};
    use std::ptr::{null, null_mut};

    /// `FLUSH_FLAGS_NO_SYNC`: the data and what describes the file, but no flush of
    /// the disk's cache.
    const NO_SYNC: u32 = 0x2;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumeInformationByHandleW(
            file: RawHandle,
            name: *mut u16,
            name_len: u32,
            serial: *mut u32,
            longest_name: *mut u32,
            flags: *mut u32,
            system: *mut u16,
            system_len: u32,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtFlushBuffersFileEx(
            file: RawHandle,
            flags: u32,
            parameters: *const c_void,
            parameters_len: u32,
            status: *mut [usize; 2],
        ) -> i32;
    }

    pub fn ntfs_serial(file: &File) -> Option<u32> {
        let mut serial = 0;
        // As long as Windows says the name of a file system can be.
        let mut system = [0_u16; 261];
        // SAFETY: the handle is open, and each pointer is null, which the function
        // allows, or to a local of the length given.
        let known = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                null_mut(),
                0,
                &mut serial,
                null_mut(),
                null_mut(),
                system.as_mut_ptr(),
                system.len() as u32,
            )
        };
        (known != 0 && system.starts_with(&b"NTFS\0".map(u16::from))).then_some(serial)
    }

    pub fn write_out(file: &File) -> bool {
        // As large as an `IO_STATUS_BLOCK`.
        let mut status = [0_usize; 2];
        // SAFETY: the handle is open for writing and not overlapped, so the call is
        // over with `status` when it returns. It takes no parameters.
        let result =
            unsafe { NtFlushBuffersFileEx(file.as_raw_handle(), NO_SYNC, null(), 0, &mut status) };
        result == 0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).unwrap();
        let names = entries.map(|it| it.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }

    #[derive(Default)]
    struct Seen {
        open: usize,
        most_open: usize,
        staged: HashSet<PathBuf>,
        flushed: HashSet<PathBuf>,
        waiting: usize,
        most_waiting: usize,
        flushes: usize,
    }

    /// What `change` does to `count` files, on more threads than [`WRITERS`]. None
    /// takes its place before a flush that counts for it: with `one_disk` each is
    /// for all that were staged before. Who begins a file waits, `patience` at most,
    /// for more than [`WRITERS`] to be at it.
    fn watched(
        count: usize,
        one_disk: bool,
        patience: Duration,
        change: impl Fn(&[(PathBuf, &[u8])], Watch) -> Result<()> + Sync,
    ) -> Seen {
        let folder = tempfile::tempdir().unwrap();
        let files = (0..count).map(|n| folder.path().join(n.to_string()));
        let write: Vec<(PathBuf, &[u8])> = files.map(|it| (it, &b"new"[..])).collect();
        let seen = Mutex::new(Seen::default());
        let more = Condvar::new();
        let watch = |step: Step, path: &Path| {
            let mut guard = seen.lock().unwrap();
            let seen = &mut *guard;
            match step {
                Step::Staging => {
                    seen.open += 1;
                    seen.most_open = seen.most_open.max(seen.open);
                    more.notify_all();
                    let few = |seen: &mut Seen| seen.most_open <= WRITERS;
                    drop(more.wait_timeout_while(guard, patience, few).unwrap());
                }
                Step::Flushed => {
                    seen.flushes += 1;
                    seen.flushed.insert(path.to_owned());
                    if one_disk {
                        seen.flushed.extend(seen.staged.drain());
                    }
                }
                Step::Staged => {
                    seen.open -= 1;
                    seen.waiting += 1;
                    seen.most_waiting = seen.most_waiting.max(seen.waiting);
                    seen.staged.insert(path.to_owned());
                }
                Step::Placing => {
                    assert!(seen.flushed.contains(path), "{}", path.display());
                    seen.waiting -= 1;
                }
                Step::Removing => {}
            }
            Ok(())
        };
        let threads = rayon::ThreadPoolBuilder::new()
            .num_threads(4 * WRITERS)
            .build()
            .unwrap();
        threads.install(|| change(&write, &watch)).unwrap();
        assert_eq!(names(folder.path()).len(), count);
        for (file, content) in &write {
            assert_eq!(std::fs::read(file).unwrap(), *content);
        }
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.waiting, 0);
        seen
    }

    /// Whether files for temporary use are where the disk is flushed for many.
    fn is_one_disk() -> bool {
        let folder = tempfile::tempdir().unwrap();
        let open = LocalFsProvider::new().open_staged(&folder.path().join("a"));
        // Not a temporary: it has to be closed before the folder goes.
        let open = open.unwrap();
        open.staged.volume.is_some()
    }

    /// More files than wait for one flush.
    #[test]
    fn nothing_takes_its_place_before_it_is_flushed() {
        let one_disk = is_one_disk();
        let count = BATCH + 100;
        // Time for more to come in, if more could.
        let patience = Duration::from_millis(1);
        let seen = watched(count, one_disk, patience, |write, watch| {
            LocalFsProvider::new().change_files_watched(write, &[], watch)
        });
        if one_disk {
            assert_eq!(seen.flushes, 2);
            assert!(seen.most_open <= WRITERS, "{} are open", seen.most_open);
            assert!(seen.most_waiting <= BATCH, "{} wait", seen.most_waiting);
        } else {
            assert_eq!(seen.flushes, count);
        }
    }

    /// Where each file is flushed, it is on every thread there is.
    #[test]
    fn files_that_are_flushed_one_by_one_are_many_at_once() {
        // Right code never waits that long.
        let patience = Duration::from_secs(10);
        let count = 4 * WRITERS;
        let seen = watched(count, false, patience, |write, watch| {
            LocalFsProvider::new().replace_each(write, watch)
        });
        assert_eq!(seen.flushes, count);
        assert!(seen.most_open > WRITERS, "{} are open", seen.most_open);
    }

    /// A batch is only handed over where one flush serves many files, which is
    /// not everywhere, so it is called as it would be there.
    #[test]
    fn a_batch_flushes_what_is_on_another_disk_than_its_last_file() {
        let count = 3;
        let seen = watched(count, false, Duration::ZERO, |write, watch| {
            let provider = LocalFsProvider::new();
            let last = provider.open_staged(&write[count - 1].0)?;
            // No file is on this one.
            let volume = last.staged.volume.map_or(0, |it| it.wrapping_add(1));
            provider.replace_batch(write, last, volume, watch)
        });
        assert_eq!(seen.flushes, count);
    }

    #[test]
    fn wherever_it_stops_each_file_is_as_before_or_as_after() {
        let mut stop = 0;
        loop {
            let folder = tempfile::tempdir().unwrap();
            let at = |name: &str| folder.path().join(name);
            for name in ["a", "b", "gone"] {
                std::fs::write(at(name), "old").unwrap();
            }
            let new = &b"new, and longer"[..];
            let write = [(at("a"), new), (at("b"), new), (at("in/c"), new)];
            let steps = Mutex::new(0);
            let watch = |_: Step, _: &Path| {
                let mut steps = steps.lock().unwrap();
                *steps += 1;
                anyhow::ensure!(*steps <= stop, "stopped");
                Ok(())
            };
            let done = LocalFsProvider::new().change_files_watched(&write, &[at("gone")], &watch);
            let held = |name: &str| std::fs::read(at(name)).ok();
            for name in ["a", "b"] {
                let held = held(name).unwrap();
                assert!(held == b"old" || held == new, "{name} after {stop}");
            }
            assert!(held("in/c").is_none_or(|it| it == new), "after {stop}");
            assert!(held("gone").is_none_or(|it| it == b"old"), "after {stop}");
            let mut left = names(folder.path());
            if at("in").exists() {
                left.extend(names(&at("in")));
            }
            assert!(!left.iter().any(|it| it.ends_with(".tmp")), "{left:?}");
            if done.is_ok() {
                assert_eq!(left, ["a", "b", "in", "c"]);
                assert_eq!(held("a").unwrap(), new);
                break;
            }
            stop += 1;
        }
        assert!(stop > 9, "every step of each file was one to stop at");
    }

    /// Everything else here also holds when each file is flushed on its own.
    #[cfg(windows)]
    #[test]
    fn a_file_on_ntfs_is_written_out_without_a_flush() {
        let folder = tempfile::tempdir().unwrap();
        let open = LocalFsProvider::new().open_staged(&folder.path().join("a"));
        let Open { mut file, staged } = open.unwrap();
        if staged.volume.is_none() {
            eprintln!("The folder for temporary files is not on NTFS");
            return;
        }
        file.write_all(b"new").unwrap();
        assert!(write_out(&file));
    }
}
