//! What this user answered about suggested plugins, for each project. Kept
//! with the user's settings, not in the project: one person's answer does not
//! decide for the team.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use serde::{Deserialize, Serialize};

const FILE: &str = "plugin_recommendations.json";

/// One project's answers, by plugin id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answered {
    /// Opening a file no longer offers these.
    #[serde(default)]
    pub never: BTreeSet<String>,
    /// Left unchecked among the project's recommendations: not offered again
    /// when it opens.
    #[serde(default)]
    pub unchecked: BTreeSet<String>,
}

type All = BTreeMap<String, Answered>;

/// Where the answers are kept.
#[derive(Clone, Debug)]
pub struct Answers {
    file: PathBuf,
}

impl Answers {
    /// The user's.
    pub fn user() -> Self {
        Self::at(pulsar_install_layout::appdata_dir().join(FILE))
    }

    pub fn at(file: PathBuf) -> Self {
        Self { file }
    }

    /// A file that cannot be read holds no answers.
    fn all(&self) -> All {
        LocalFsProvider::new()
            .read_file(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn of(&self, project: &Path) -> Answered {
        self.all().remove(&key(project)).unwrap_or_default()
    }

    /// Change the answers of `project`. Blocks.
    pub fn change(&self, project: &Path, change: impl FnOnce(&mut Answered)) -> Result<(), String> {
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = WRITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.all();
        let answered = all.entry(key(project)).or_default();
        change(answered);
        if *answered == Answered::default() {
            all.remove(&key(project));
        }
        let text = serde_json::to_vec_pretty(&all).map_err(|error| error.to_string())?;
        let fs = LocalFsProvider::new();
        if let Some(folder) = self.file.parent() {
            fs.create_dir_all(folder)
                .map_err(|error| error.to_string())?;
        }
        fs.write_file_atomically(&self.file, &text)
            .map_err(|error| error.to_string())
    }
}

fn key(project: &Path) -> String {
    project.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_counts_for_its_project_only_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let answers = Answers::at(dir.path().join("data").join(FILE));
        let (one, two) = (Path::new("/one"), Path::new("/two"));
        answers
            .change(one, |answered| {
                answered.never.insert("p.a".into());
            })
            .unwrap();
        assert!(answers.of(one).never.contains("p.a"));
        assert_eq!(answers.of(two), Answered::default());
        answers
            .change(one, |answered| {
                answered.never.remove("p.a");
            })
            .unwrap();
        assert_eq!(answers.of(one), Answered::default());
    }
}
