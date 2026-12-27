//! Package folders: mounted and removed while a project is open, streamed,
//! read-only, and closed to everything outside their directory.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use super::*;
use crate::virtual_fs;

/// A project and a package beside it, with a file outside the package's
/// content that nothing may reach.
struct Fixture {
    project: tempfile::TempDir,
    outside: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let project = tempfile::tempdir().unwrap();
        virtual_fs::write_file(&project.path().join("own.txt"), b"mine").unwrap();
        let outside = tempfile::tempdir().unwrap();
        for (path, bytes) in [
            ("content/a.txt", &b"alpha"[..]),
            ("content/deep/b.bin", &b"0123456789"[..]),
            ("secret.txt", &b"secret"[..]),
        ] {
            let path = outside.path().join(path);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, bytes).unwrap();
        }
        Self { project, outside }
    }

    fn content(&self) -> PathBuf {
        self.outside.path().join("content")
    }

    fn mount(&self) -> PathBuf {
        set_package_mounts(
            self.project.path(),
            &[PackageMount {
                id: "acme.kit".into(),
                dir: self.content(),
            }],
        )
        .unwrap();
        self.project.path().join("plugins/acme.kit")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unmount_project(self.project.path());
    }
}

#[test]
fn a_package_appears_and_goes_while_the_project_is_open() {
    let fixture = Fixture::new();
    let root = fixture.project.path();
    mount_project(root);
    let folder = root.join("plugins/acme.kit");
    assert!(!virtual_fs::exists(&folder).unwrap());

    fixture.mount();
    assert_eq!(
        virtual_fs::read_file(&folder.join("a.txt")).unwrap(),
        b"alpha"
    );
    assert_eq!(
        mount_of(&folder.join("a.txt")).as_deref(),
        Some("plugins/acme.kit")
    );
    let manifest: Vec<String> = virtual_fs::manifest(root)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert!(
        manifest.contains(&"plugins/acme.kit/deep/b.bin".to_owned()),
        "{manifest:?}"
    );
    assert_eq!(
        package_files(root),
        ["plugins/acme.kit/a.txt", "plugins/acme.kit/deep/b.bin"]
    );
    assert_eq!(package_mounts(root).len(), 1);

    set_package_mounts(root, &[]).unwrap();
    assert!(!virtual_fs::exists(&folder).unwrap());
    assert!(virtual_fs::read_file(&folder.join("a.txt")).is_err());
}

#[test]
fn a_package_file_is_streamed_from_where_it_lies() {
    let fixture = Fixture::new();
    let file = fixture.mount().join("deep/b.bin");
    assert!(virtual_fs::open_read_streams(&file));
    assert!(virtual_fs::open_disk_file(&file).is_some());
    let mut stream = virtual_fs::open_read(&file).unwrap();
    stream.seek(SeekFrom::Start(4)).unwrap();
    let mut rest = String::new();
    stream.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "456789");
    assert_eq!(virtual_fs::read_file_prefix(&file, 3).unwrap(), b"012");

    let copy = fixture.project.path().join("copy.bin");
    virtual_fs::copy(&file, &copy).unwrap();
    assert_eq!(virtual_fs::read_file(&copy).unwrap(), b"0123456789");
}

#[test]
fn nothing_writes_into_a_package() {
    let fixture = Fixture::new();
    let folder = fixture.mount();
    let own = fixture.project.path().join("own.txt");
    for result in [
        virtual_fs::write_file(&folder.join("a.txt"), b"changed"),
        virtual_fs::create_file(&folder.join("new.txt"), b"new"),
        virtual_fs::delete_path(&folder),
        virtual_fs::rename(&own, &folder.join("own.txt")),
        virtual_fs::copy(&own, &folder.join("a.txt")),
        virtual_fs::open_write(&folder.join("a.txt")).map(|_| ()),
    ] {
        let error = result.unwrap_err();
        assert!(is_read_only(&error), "{error:#}");
    }
    assert_eq!(
        virtual_fs::read_file(&fixture.content().join("a.txt")).unwrap(),
        b"alpha"
    );
}

#[test]
fn copying_a_package_file_over_its_source_keeps_it() {
    let fixture = Fixture::new();
    let folder = fixture.mount();
    let source = fixture.content().join("deep/b.bin");
    virtual_fs::copy(&folder.join("deep/b.bin"), &source).unwrap();
    assert_eq!(virtual_fs::read_file(&source).unwrap(), b"0123456789");
}

/// A link to the directory `target` at `at`: a junction on Windows, which
/// needs no privilege.
fn link_dir(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
}

#[test]
fn no_path_leads_out_of_a_package() {
    let fixture = Fixture::new();
    link_dir(fixture.outside.path(), &fixture.content().join("out"));
    let folder = fixture.mount();

    let absolute = fixture.outside.path().join("secret.txt");
    let mut paths = vec![
        folder.join("../secret.txt"),
        folder.join("deep/../../secret.txt"),
        folder.join("out/secret.txt"),
        PathBuf::from(format!("{}//{}", folder.display(), absolute.display())),
    ];
    if cfg!(windows) {
        paths.push(folder.join(".. /secret.txt"));
        paths.push(PathBuf::from(format!("{}/a.txt::$DATA", folder.display())));
    }
    for path in paths {
        assert!(virtual_fs::read_file(&path).is_err(), "{}", path.display());
        assert!(virtual_fs::open_read(&path).is_err(), "{}", path.display());
        assert!(
            virtual_fs::open_disk_file(&path).is_none(),
            "{}",
            path.display()
        );
    }
    // A link is not listed, so no walk goes through it.
    let listed: Vec<String> = virtual_fs::manifest(&folder)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert!(
        listed.iter().all(|path| !path.starts_with("out")),
        "{listed:?}"
    );
}

#[test]
fn a_bad_set_of_mounts_changes_nothing() {
    let fixture = Fixture::new();
    fixture.mount();
    let root = fixture.project.path();
    let mount = |id: &str| PackageMount {
        id: id.into(),
        dir: fixture.content(),
    };
    for (mounts, what) in [
        (vec![mount("..")], "a parent folder"),
        (vec![mount("a/b")], "two segments"),
        (vec![mount(".hidden")], "hidden"),
        (vec![mount("pulsar.thing")], "the engine's namespace"),
        (vec![mount(PACKAGE_LIST_NAME)], "the list's name"),
        (vec![mount("Test provider")], "a plugin's folder"),
        (vec![mount("one"), mount("ONE")], "the same id twice"),
        (
            vec![PackageMount {
                id: "gone".into(),
                dir: fixture.content().join("nothing"),
            }],
            "a missing directory",
        ),
    ] {
        assert!(set_package_mounts(root, &mounts).is_err(), "{what}");
        assert_eq!(package_mounts(root)[0].id, "acme.kit", "{what}");
    }
}
