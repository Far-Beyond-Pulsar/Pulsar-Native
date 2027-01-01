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
                writable: false,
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
    let access = virtual_fs::access(&folder.join("a.txt")).unwrap();
    assert!(access.readable && !access.writable);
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
        // `cmd` reads a `/` in a path as the start of a switch.
        let native = |path: &Path| path.to_string_lossy().replace('/', "\\");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(native(at))
            .arg(native(target))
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
        writable: false,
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
                writable: false,
            }],
            "a missing directory",
        ),
    ] {
        assert!(set_package_mounts(root, &mounts).is_err(), "{what}");
        assert_eq!(package_mounts(root)[0].id, "acme.kit", "{what}");
    }
}

/// A `path` package inside the project, writable.
fn writable(project: &Path) -> PathBuf {
    virtual_fs::write_file(&project.join("packages/me.kit/content/a.txt"), b"alpha").unwrap();
    virtual_fs::write_file(&project.join("packages/me.kit/secret.txt"), b"secret").unwrap();
    set_package_mounts(
        project,
        &[PackageMount {
            id: "me.kit".into(),
            dir: project.join("packages/me.kit/content"),
            writable: true,
        }],
    )
    .unwrap();
    project.join("plugins/me.kit")
}

#[test]
fn a_writable_package_is_changed_where_it_is_shown() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let shown = writable(root);
    let real = root.join("packages/me.kit/content");

    assert_eq!(mount_of(&shown.join("a.txt")), None);
    assert!(is_mounted(&shown.join("a.txt")));
    virtual_fs::write_file(&shown.join("a.txt"), b"beta").unwrap();
    assert!(virtual_fs::access(&shown.join("a.txt")).unwrap().writable);
    virtual_fs::create_dir_all(&shown.join("new")).unwrap();
    virtual_fs::create_file(&shown.join("new/b.txt"), b"b").unwrap();
    virtual_fs::append_file(&shown.join("new/b.txt"), b"c").unwrap();
    let mut stream = virtual_fs::open_write(&shown.join("new/c.txt")).unwrap();
    std::io::Write::write_all(&mut stream, b"streamed").unwrap();
    stream.finish().unwrap();
    virtual_fs::rename(&shown.join("new/c.txt"), &shown.join("new/d.txt")).unwrap();
    virtual_fs::copy(
        &root.join("packages/me.kit/secret.txt"),
        &shown.join("e.txt"),
    )
    .unwrap();
    virtual_fs::delete_path(&shown.join("a.txt")).unwrap();
    let bytes = |path: &str| virtual_fs::read_file(&real.join(path)).unwrap();
    assert_eq!(bytes("new/b.txt"), b"bc");
    assert_eq!(bytes("new/d.txt"), b"streamed");
    assert_eq!(bytes("e.txt"), b"secret");
    assert!(!virtual_fs::exists(&real.join("a.txt")).unwrap());

    // The folder itself is not a file of the package.
    assert!(virtual_fs::delete_path(&shown).is_err());
    assert!(virtual_fs::write_file(&root.join("plugins/other.txt"), b"x").is_err());

    // Each file is in the project once.
    let listed: Vec<String> = virtual_fs::manifest(root)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert!(
        listed.iter().any(|p| p == "plugins/me.kit/e.txt"),
        "{listed:?}"
    );
    assert!(listed.iter().any(|p| p == "packages/me.kit/secret.txt"));
    assert!(!listed
        .iter()
        .any(|p| p.starts_with("packages/me.kit/content")));
    assert_eq!(
        package_alias(&real.join("e.txt")),
        Some(shown.join("e.txt"))
    );
    unmount_project(root);
}

#[test]
fn a_write_cannot_leave_the_package_folder() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let shown = writable(root);
    for path in ["../secret.txt", "deep/../../secret.txt"] {
        assert!(
            virtual_fs::write_file(&shown.join(path), b"x").is_err(),
            "{path}"
        );
        assert!(
            virtual_fs::delete_path(&shown.join(path)).is_err(),
            "{path}"
        );
    }
    assert!(virtual_fs::rename(&shown.join("a.txt"), &shown.join("../a.txt")).is_err());
    assert_eq!(
        virtual_fs::read_file(&root.join("packages/me.kit/secret.txt")).unwrap(),
        b"secret"
    );
    unmount_project(root);
}

#[cfg(unix)]
#[test]
fn a_write_does_not_follow_a_link() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path();
    let shown = writable(root);
    let real = root.join("packages/me.kit/content");
    std::os::unix::fs::symlink(outside.path(), real.join("out")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("made"), real.join("dangling")).unwrap();
    for path in ["out/x.txt", "out", "dangling"] {
        assert!(
            virtual_fs::write_file(&shown.join(path), b"x").is_err(),
            "{path}"
        );
    }
    assert!(virtual_fs::list_dir(outside.path()).unwrap().is_empty());
    unmount_project(root);
}

#[test]
fn only_a_folder_inside_the_project_can_be_writable() {
    let fixture = Fixture::new();
    let mounted = set_package_mounts(
        fixture.project.path(),
        &[PackageMount {
            id: "acme.kit".into(),
            dir: fixture.content(),
            writable: true,
        }],
    );
    assert!(matches!(
        mounted,
        Err(PackageMountError::OutsideProject { .. })
    ));
}

/// Junctions on Windows, symbolic links elsewhere: inside the folder, and in
/// place of the folder after it was mounted.
#[test]
fn a_write_does_not_go_through_a_junction() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path();
    let shown = writable(root);
    let real = root.join("packages/me.kit/content");
    virtual_fs::write_file(&outside.path().join("keep.txt"), b"keep").unwrap();
    link_dir(outside.path(), &real.join("out"));

    for path in ["out", "out/keep.txt", "out/new.txt", "out/deep/new.txt"] {
        let path = shown.join(path);
        let name = path.display();
        assert!(virtual_fs::write_file(&path, b"x").is_err(), "{name}");
        assert!(virtual_fs::create_file(&path, b"x").is_err(), "{name}");
        assert!(virtual_fs::append_file(&path, b"x").is_err(), "{name}");
        assert!(virtual_fs::open_write(&path).is_err(), "{name}");
        assert!(virtual_fs::delete_path(&path).is_err(), "{name}");
        assert!(
            virtual_fs::rename(&shown.join("a.txt"), &path).is_err(),
            "{name}"
        );
        assert!(
            virtual_fs::copy(&shown.join("a.txt"), &path).is_err(),
            "{name}"
        );
    }
    assert!(virtual_fs::create_dir_all(&shown.join("out/made")).is_err());

    // The content folder itself becomes a junction.
    std::fs::rename(&real, root.join("moved")).unwrap();
    link_dir(outside.path(), &real);
    assert!(virtual_fs::write_file(&shown.join("new.txt"), b"x").is_err());
    assert!(virtual_fs::delete_path(&shown.join("keep.txt")).is_err());

    let left: Vec<String> = virtual_fs::list_dir(outside.path())
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(left, ["keep.txt"]);
    assert_eq!(
        virtual_fs::read_file(&outside.path().join("keep.txt")).unwrap(),
        b"keep"
    );
    unmount_project(root);
}

#[test]
fn a_copy_into_a_package_does_not_write_through_a_hard_link() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let shown = writable(root);
    let secret = root.join("packages/me.kit/secret.txt");
    std::fs::hard_link(&secret, root.join("packages/me.kit/content/linked.txt")).unwrap();
    // A copy from a mounted file used to write into the old one.
    virtual_fs::copy(&shown.join("a.txt"), &shown.join("linked.txt")).unwrap();
    assert_eq!(virtual_fs::read_file(&secret).unwrap(), b"secret");
    assert_eq!(
        virtual_fs::read_file(&shown.join("linked.txt")).unwrap(),
        b"alpha"
    );
    unmount_project(root);
}

#[test]
fn a_folder_copy_sees_the_files_of_a_writable_package() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    writable(root);
    let names = |entries: Vec<crate::providers::FsEntry>| -> Vec<String> {
        entries.into_iter().map(|entry| entry.name).collect()
    };
    let package = root.join("packages/me.kit");
    let listed = names(virtual_fs::list_dir(&package).unwrap());
    assert!(!listed.iter().any(|name| name == "content"), "{listed:?}");
    let whole = names(virtual_fs::list_dir_whole(&package).unwrap());
    assert!(whole.iter().any(|name| name == "content"), "{whole:?}");
    unmount_project(root);
}
