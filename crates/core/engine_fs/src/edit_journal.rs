//! A temporary edit of files that is put back when the job ends, and by whoever
//! opens the journal next when the job was killed (no `Drop` runs then).
//!
//! The journal folder holds copies of the files as they were, a record of what
//! the job wrote, and a lock the job holds while it runs: a journal is only
//! restored by someone who gets that lock, so never under a running job.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::providers::{try_lock_file, FsProvider, LocalFsProvider};

const RECORD: &str = "record.json";
const LOCK: &str = "lock";

#[derive(Serialize, Deserialize)]
struct Record {
    /// The first one tells whether someone else changed the files since.
    files: Vec<Saved>,
    /// Folders the job made, removed with the restore.
    scratch: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    path: PathBuf,
    original: String,
    /// Hashes of what the job wrote there.
    written: Vec<String>,
}

/// What a restore did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing was left to restore.
    Nothing,
    Restored,
    /// The first file is neither as it was nor as the job left it, so these
    /// were left alone. Their copies stay in the journal folder.
    Changed(Vec<PathBuf>),
}

/// An open journal. Dropping it restores what it saved.
pub struct EditJournal {
    dir: PathBuf,
    record: Option<Record>,
    _lock: std::fs::File,
}

fn hash(content: &[u8]) -> String {
    Sha256::digest(content)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn disk() -> LocalFsProvider {
    LocalFsProvider::new()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    disk()
        .read_file(path)
        .map_err(|error| format!("{}: {error:#}", path.display()))
}

fn write(path: &Path, content: &[u8]) -> Result<(), String> {
    disk()
        .write_file_atomically(path, content)
        .map_err(|error| format!("{}: {error:#}", path.display()))
}

impl EditJournal {
    /// Open the journal at `dir`, restoring first what a killed job left there.
    /// `None` while another job holds it.
    pub fn open(dir: &Path) -> Result<Option<(Self, Recovery)>, String> {
        disk()
            .create_dir_all(dir)
            .map_err(|error| format!("{}: {error:#}", dir.display()))?;
        let Some(lock) = try_lock_file(&dir.join(LOCK))
            .map_err(|error| format!("{}: {error}", dir.display()))?
        else {
            return Ok(None);
        };
        let record_path = dir.join(RECORD);
        let record = if disk().exists(&record_path).unwrap_or(false) {
            Some(
                serde_json::from_slice(&read(&record_path)?)
                    .map_err(|error| format!("{}: {error}", record_path.display()))?,
            )
        } else {
            None
        };
        let mut journal = Self {
            dir: dir.to_path_buf(),
            record,
            _lock: lock,
        };
        let recovered = journal.restore()?;
        Ok(Some((journal, recovered)))
    }

    /// Keep copies of `files` before editing them; `scratch` are folders the
    /// job makes, removed with them.
    pub fn save(&mut self, files: &[PathBuf], scratch: &[PathBuf]) -> Result<(), String> {
        let mut saved = Vec::new();
        for (index, path) in files.iter().enumerate() {
            let content = read(path)?;
            write(&self.copy_of(index), &content)?;
            saved.push(Saved {
                path: path.clone(),
                original: hash(&content),
                written: Vec::new(),
            });
        }
        self.record = Some(Record {
            files: saved,
            scratch: scratch.to_vec(),
        });
        self.store()
    }

    /// Write one of the saved files. Recorded before it is written.
    pub fn write(&mut self, path: &Path, content: &[u8]) -> Result<(), String> {
        let saved = self
            .record
            .as_mut()
            .and_then(|record| record.files.iter_mut().find(|file| file.path == path))
            .ok_or_else(|| format!("{} was not saved first", path.display()))?;
        saved.written.push(hash(content));
        self.store()?;
        write(path, content)
    }

    /// Put the saved files back and remove the scratch folders.
    pub fn restore(&mut self) -> Result<Recovery, String> {
        let Some(record) = &self.record else {
            return Ok(Recovery::Nothing);
        };
        let ours = match record.files.first() {
            Some(first) => {
                let now = hash(&read(&first.path)?);
                now == first.original || first.written.contains(&now)
            }
            None => true,
        };
        let outcome = if ours {
            for (index, file) in record.files.iter().enumerate() {
                if read(&file.path).ok().map(|now| hash(&now)) != Some(file.original.clone()) {
                    write(&file.path, &read(&self.copy_of(index))?)?;
                }
            }
            for folder in &record.scratch {
                if disk().exists(folder).unwrap_or(false) {
                    disk()
                        .delete_path(folder)
                        .map_err(|error| format!("{}: {error:#}", folder.display()))?;
                }
            }
            Recovery::Restored
        } else {
            Recovery::Changed(record.files.iter().map(|file| file.path.clone()).collect())
        };
        self.record = None;
        disk()
            .delete_path(&self.dir.join(RECORD))
            .map_err(|error| format!("{}: {error:#}", self.dir.display()))?;
        Ok(outcome)
    }

    fn copy_of(&self, index: usize) -> PathBuf {
        self.dir.join(format!("{index}.orig"))
    }

    fn store(&self) -> Result<(), String> {
        let text = serde_json::to_vec(&self.record).map_err(|error| error.to_string())?;
        write(&self.dir.join(RECORD), &text)
    }
}

impl Drop for EditJournal {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            tracing::error!("could not restore {}: {error}", self.dir.display());
        }
    }
}

/// Which of `files` of the Git checkout at `repo` have uncommitted changes.
/// An error when Git cannot tell.
pub fn uncommitted_changes(repo: &Path, files: &[&str]) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["status", "--porcelain", "--"])
        .args(files)
        .output()
        .map_err(|error| format!("could not run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git cannot tell whether {} has uncommitted changes: {}",
            repo.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.get(3..))
        .map(str::to_owned)
        .collect())
}

/// Whether a Cargo build holds a lock of the target directory `target`.
pub fn cargo_is_building(target: &Path) -> bool {
    ["debug", "release"].iter().any(|profile| {
        [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"]
            .iter()
            .any(|name| {
                let path = target.join(profile).join(name);
                disk().exists(&path).unwrap_or(false) && matches!(try_lock_file(&path), Ok(None))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(dir: &Path) -> Vec<PathBuf> {
        let files = vec![dir.join("Cargo.toml"), dir.join("Cargo.lock")];
        write(&files[0], b"manifest").unwrap();
        write(&files[1], b"lock").unwrap();
        files
    }

    /// Edit as a job does, then die without restoring.
    fn killed_job(journal: &Path, files: &[PathBuf], scratch: &Path) {
        let (mut open, _) = EditJournal::open(journal).unwrap().unwrap();
        open.save(files, &[scratch.to_path_buf()]).unwrap();
        disk().create_dir_all(scratch).unwrap();
        open.write(&files[0], b"manifest with the plugin").unwrap();
        // Cargo rewrites the lock itself.
        write(&files[1], b"lock with the plugin").unwrap();
        // The process is gone: the lock is released and nothing is restored.
        open.record = None;
    }

    /// The journal of a job that has ended. On Linux and macOS a program that
    /// another test starts holds each open lock too until it runs its own code.
    fn open_after_a_job(journal: &Path) -> (EditJournal, Recovery) {
        for _ in 0..500 {
            if let Some(open) = EditJournal::open(journal).unwrap() {
                return open;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the lock of a job that has ended is still held");
    }

    #[test]
    fn a_killed_jobs_edits_are_restored_by_the_next_open() {
        let temp = tempfile::tempdir().unwrap();
        let files = files(temp.path());
        let (journal, scratch) = (temp.path().join("journal"), temp.path().join("stage"));
        killed_job(&journal, &files, &scratch);

        let (_, recovered) = open_after_a_job(&journal);
        assert_eq!(recovered, Recovery::Restored);
        assert_eq!(read(&files[0]).unwrap(), b"manifest");
        assert_eq!(read(&files[1]).unwrap(), b"lock");
        assert!(!disk().exists(&scratch).unwrap());
    }

    #[test]
    fn files_the_user_changed_since_are_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let files = files(temp.path());
        let (journal, scratch) = (temp.path().join("journal"), temp.path().join("stage"));
        killed_job(&journal, &files, &scratch);
        write(&files[0], b"the user's edit").unwrap();

        let (_, recovered) = open_after_a_job(&journal);
        assert_eq!(recovered, Recovery::Changed(files.clone()));
        assert_eq!(read(&files[0]).unwrap(), b"the user's edit");
        assert!(disk().exists(&scratch).unwrap());
    }

    #[test]
    fn a_running_jobs_journal_is_not_touched() {
        let temp = tempfile::tempdir().unwrap();
        let files = files(temp.path());
        let journal = temp.path().join("journal");
        let (mut running, _) = EditJournal::open(&journal).unwrap().unwrap();
        running.save(&files, &[]).unwrap();
        running.write(&files[0], b"edited").unwrap();

        assert!(EditJournal::open(&journal).unwrap().is_none());
        assert_eq!(read(&files[0]).unwrap(), b"edited");
        drop(running);
        assert_eq!(read(&files[0]).unwrap(), b"manifest");
    }

    #[test]
    fn uncommitted_changes_are_seen() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        assert!(uncommitted_changes(repo, &["Cargo.toml"]).is_err());
        files(repo);
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "start"]);
        let both = ["Cargo.toml", "Cargo.lock"];
        assert!(uncommitted_changes(repo, &both).unwrap().is_empty());
        write(&repo.join("Cargo.lock"), b"changed").unwrap();
        assert_eq!(uncommitted_changes(repo, &both).unwrap(), ["Cargo.lock"]);
    }
}
