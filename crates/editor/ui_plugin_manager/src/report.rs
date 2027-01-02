//! The facts an issue about a plugin needs, as text to paste into it. Nothing
//! is sent anywhere.

use std::path::Path;

use crate::model::Entry;

/// The engine and the computer the editor runs on.
pub struct Host {
    pub version: String,
    /// Empty when not known.
    pub commit: &'static str,
    pub system: String,
}

impl Host {
    pub fn this() -> Self {
        use sysinfo::System;
        let system = [System::name(), System::os_version()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            version: package_manager::engine_version().to_string(),
            commit: env!("PULSAR_COMMIT"),
            system: format!("{system}, {}", std::env::consts::ARCH),
        }
    }
}

/// The text for `entry`, with the `home` and `project` folders taken out of
/// its problems, so that it names no user, project or place on the disk.
pub fn issue_details(
    entry: &Entry,
    host: &Host,
    home: Option<&Path>,
    project: Option<&Path>,
) -> String {
    let plugin = [Some(entry.id.as_str()), entry.facts.version.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let commit = match host.commit {
        "" => String::new(),
        commit => format!(" ({commit})"),
    };
    let problems = match entry.problems.as_slice() {
        [] => "none".to_owned(),
        problems => problems.join("; "),
    };
    // The project's folder first: it is often inside the home folder.
    let problems = without(&problems, project, "<project>");
    let problems = without(&problems, home, "~");
    format!(
        "Plugin: {plugin}\nPulsar: {}{commit}\nSystem: {}\nProblems: {problems}\n",
        host.version, host.system
    )
}

/// `text` with `folder` replaced by `name`, however its separators are
/// written.
fn without(text: &str, folder: Option<&Path>, name: &str) -> String {
    let Some(folder) = folder.and_then(Path::to_str) else {
        return text.to_owned();
    };
    let folder = folder.trim_end_matches(['/', '\\']);
    // A root folder is in every path and says nothing about the person.
    if folder.is_empty() || folder.ends_with(':') {
        return text.to_owned();
    }
    let forward = folder.replace('\\', "/");
    // As `{:?}` writes a Windows path.
    let doubled = folder.replace('\\', "\\\\");
    let backward = forward.replace('/', "\\");
    [doubled.as_str(), folder, &forward, &backward]
        .into_iter()
        .fold(text.to_owned(), |text, written| text.replace(written, name))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::model::{EntryKind, Extensions};

    fn host() -> Host {
        Host {
            version: "0.3.3".into(),
            commit: "9f38cf5df",
            system: "Fedora Linux 44, x86_64".into(),
        }
    }

    fn entry(problems: &[&str]) -> Entry {
        let mut entry = Extensions::from_snapshot(&plugin_manager::CatalogSnapshot::from_parts(
            &[],
            Vec::new(),
            None,
        ))
        .entries
        .remove(0);
        assert_eq!(entry.kind, EntryKind::Engine);
        entry.id = "pulsar.json".into();
        entry.facts.version = Some("0.1.0".into());
        entry.problems = problems.iter().map(|p| (*p).to_owned()).collect();
        entry
    }

    #[test]
    fn the_text_names_the_plugin_both_versions_and_the_system() {
        assert_eq!(
            issue_details(&entry(&["jjp is not installed"]), &host(), None, None),
            "Plugin: pulsar.json 0.1.0\nPulsar: 0.3.3 (9f38cf5df)\n\
             System: Fedora Linux 44, x86_64\nProblems: jjp is not installed\n"
        );
    }

    #[test]
    fn a_path_in_the_home_or_project_folder_is_removed() {
        let home = PathBuf::from("/home/ada");
        let project = PathBuf::from("/home/ada/games/secret");
        let text = issue_details(
            &entry(&[
                "cannot read /home/ada/.local/jjp",
                "no /home/ada/games/secret/extensions/x",
            ]),
            &host(),
            Some(&home),
            Some(&project),
        );
        assert!(!text.contains("ada") && !text.contains("secret"), "{text}");
        assert!(text.contains("~/.local/jjp"), "{text}");
        assert!(text.contains("<project>/extensions/x"), "{text}");

        let home = PathBuf::from(r"C:\Users\ada");
        let text = issue_details(
            &entry(&[r"C:\Users\ada\a C:/Users/ada/b C:\\Users\\ada\\c"]),
            &host(),
            Some(&home),
            None,
        );
        assert!(!text.contains("ada"), "{text}");
    }
}
