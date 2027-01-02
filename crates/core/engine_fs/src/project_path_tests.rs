use std::path::{Path, PathBuf};

use super::*;

/// A project folder beside a folder that is not part of it.
struct Fixture {
    _dir: tempfile::TempDir,
    project: PathBuf,
    other: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("Game");
    let other = dir.path().join("Other");
    std::fs::create_dir_all(project.join("levels")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(project.join("levels/town.level"), "{}").unwrap();
    std::fs::write(other.join("notes.txt"), "x").unwrap();
    Fixture {
        project,
        other,
        _dir: dir,
    }
}

fn read(f: &Fixture, named: impl AsRef<Path>) -> Result<InProject, PathRefused> {
    in_project(&f.project, named.as_ref(), Access::Read)
}

fn outside(result: Result<InProject, PathRefused>) -> bool {
    matches!(result, Err(PathRefused::Outside { .. }))
}

/// A folder link that needs no special right: a junction on Windows.
fn link_folder(link: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(to)
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn relative_and_full_paths_in_the_project_are_accepted() {
    let f = fixture();
    let found = read(&f, "levels/town.level").unwrap();
    assert_eq!(found.path, f.project.join("levels").join("town.level"));
    assert_eq!(found.relative, Path::new("levels/town.level"));
    let full = f.project.join("levels").join("town.level");
    assert_eq!(read(&f, &full).unwrap().path, full);
    assert_eq!(read(&f, ".").unwrap().relative, Path::new(""));
    assert_eq!(read(&f, &f.project).unwrap().path, f.project);
    // What the canonical form is on Windows.
    let canonical = std::fs::canonicalize(&full).unwrap();
    assert_eq!(read(&f, &canonical).unwrap().path, canonical);
}

#[test]
fn a_project_named_by_a_relative_path_is_that_folder() {
    // Tests run in the crate's folder.
    let here = std::env::current_dir().unwrap();
    for project in [".", "src/..", "../engine_fs"] {
        let found = in_project(Path::new(project), Path::new("Cargo.toml"), Access::Read).unwrap();
        assert_eq!(found.path, here.join("Cargo.toml"), "{project}");
        assert_eq!(found.relative, Path::new("Cargo.toml"), "{project}");
    }
}

#[test]
fn a_file_that_is_not_there_yet_is_accepted() {
    let f = fixture();
    let found = read(&f, "new/folder/a.level").unwrap();
    assert_eq!(found.relative, Path::new("new/folder/a.level"));
    assert!(read(&f, f.project.join("levels/new.level")).is_ok());
}

#[test]
fn dot_dot_is_taken_out_before_the_check() {
    let f = fixture();
    assert_eq!(
        read(&f, "levels/../levels/town.level").unwrap().path,
        f.project.join("levels").join("town.level")
    );
    assert!(read(&f, "missing/../levels/town.level").is_ok());
    for named in [
        "../Other/notes.txt",
        "levels/../../Other/notes.txt",
        "missing/../../Other",
        "..",
    ] {
        assert!(outside(read(&f, named)), "{named}");
    }
    assert!(outside(read(&f, f.other.join("notes.txt"))));
    // A folder whose name only starts like the project's.
    assert!(outside(read(&f, "../Game2/a.level")));
}

#[test]
fn an_empty_path_is_refused() {
    let f = fixture();
    assert!(matches!(read(&f, ""), Err(PathRefused::Unusable { .. })));
}

#[test]
fn a_link_counts_where_it_leads() {
    let f = fixture();
    link_folder(&f.project.join("out"), &f.other);
    assert!(outside(read(&f, "out/notes.txt")));
    assert!(outside(read(&f, "out/new.txt")));
    assert!(outside(read(&f, "out")));

    link_folder(&f.project.join("towns"), &f.project.join("levels"));
    let found = read(&f, "towns/town.level").unwrap();
    assert_eq!(found.path, f.project.join("towns").join("town.level"));
    assert_eq!(found.relative, Path::new("levels/town.level"));

    // A link beside the project that leads into it.
    let door = f.other.join("door");
    link_folder(&door, &f.project);
    assert!(read(&f, door.join("levels/town.level")).is_ok());
}

#[test]
fn a_link_that_leads_nowhere_counts_where_it_points() {
    let f = fixture();
    let gone = f.other.join("gone");
    std::fs::create_dir(&gone).unwrap();
    link_folder(&f.project.join("dangling"), &gone);
    std::fs::remove_dir(&gone).unwrap();
    assert!(outside(read(&f, "dangling/a.txt")));
}

#[test]
fn a_project_opened_through_a_link_keeps_both_spellings() {
    let f = fixture();
    let door = f.other.join("door");
    link_folder(&door, &f.project);
    for named in [
        PathBuf::from("levels/town.level"),
        door.join("levels/town.level"),
        f.project.join("levels/town.level"),
    ] {
        let found = in_project(&door, &named, Access::Write).unwrap();
        assert_eq!(found.relative, Path::new("levels/town.level"));
    }
}

#[test]
fn plugin_folders_are_read_and_not_written() {
    let f = fixture();
    virtual_fs::mount_project(&f.project);
    let named = "plugins/Some plugin/a.txt";
    assert!(read(&f, named).is_ok());
    assert!(matches!(
        in_project(&f.project, Path::new(named), Access::Write),
        Err(PathRefused::ReadOnly(_))
    ));
    assert!(matches!(
        in_project(&f.project, Path::new("plugins"), Access::Write),
        Err(PathRefused::ReadOnly(_))
    ));
    assert!(in_project(&f.project, Path::new("levels/a.level"), Access::Write).is_ok());
    // The same folder, named through a link that leads to the project.
    let door = f.other.join("door");
    link_folder(&door, &f.project);
    assert!(matches!(
        in_project(&f.project, &door.join(named), Access::Write),
        Err(PathRefused::ReadOnly(_))
    ));
    virtual_fs::unmount_project(&f.project);
}

#[cfg(windows)]
#[test]
fn windows_spellings_of_one_place_are_one_place() {
    let f = fixture();
    let full = f.project.join("levels").join("town.level");
    let upper = PathBuf::from(full.to_str().unwrap().to_uppercase());
    assert!(read(&f, &upper).is_ok());
    assert!(read(&f, "LEVELS\\TOWN.LEVEL").is_ok());
    assert!(read(&f, "levels/town.level").is_ok());
    let verbatim = format!(r"\\?\{}", full.to_str().unwrap());
    assert!(read(&f, verbatim).is_ok());
}

#[cfg(windows)]
#[test]
fn windows_paths_that_name_no_file_are_refused() {
    let f = fixture();
    for named in [
        r"\\.\PhysicalDrive0",
        r"\\.\C:\Windows",
        r"\\?\GLOBALROOT\Device\x",
        r"C:levels\town.level",
        "levels/NUL",
        "levels/com1.txt",
        "levels/town.level:stream",
        "levels/.. /x",
    ] {
        assert!(
            matches!(read(&f, named), Err(PathRefused::Unusable { .. })),
            "{named}"
        );
    }
}

/// `.invalid` never names a computer, so an answer that asked for it would fail
/// another way, and late.
#[cfg(windows)]
#[test]
fn another_computer_or_drive_is_not_asked() {
    let f = fixture();
    for named in [
        r"\\nowhere.invalid\share\a.level",
        r"\\?\UNC\nowhere.invalid\share\a.level",
        "//nowhere.invalid/share/a.level",
    ] {
        assert!(outside(read(&f, named)), "{named}");
    }
    let here = place(&f.project);
    let elsewhere = if here == "q:" { "R:" } else { "Q:" };
    assert!(outside(read(&f, format!(r"{elsewhere}\a.level"))));
}

#[cfg(windows)]
#[test]
fn a_network_project_takes_only_its_own_share() {
    let project = Path::new(r"\\nowhere.invalid\share\Game");
    assert!(outside(in_project(
        project,
        Path::new(r"\\nowhere.invalid\other\a.level"),
        Access::Read
    )));
    assert!(outside(in_project(
        project,
        Path::new(r"C:\a.level"),
        Access::Read
    )));
}

#[test]
fn a_cloud_project_is_compared_as_text() {
    let project = Path::new("cloud+pulsar://host/Game");
    let ask = |named: &str| in_project(project, Path::new(named), Access::Read);
    assert_eq!(
        ask("levels/a.level").unwrap().relative,
        Path::new("levels/a.level")
    );
    assert!(ask("cloud+pulsar://host/Game/levels/a.level").is_ok());
    assert!(ask(r"levels\..\a.level").is_ok());
    for named in [
        "../Other/a",
        "cloud+pulsar://host/Game2/a",
        "cloud+pulsar://elsewhere/Game/a",
        "cloud+pulsar://host/Game/../Other",
        "/etc/passwd",
    ] {
        assert!(outside(ask(named)), "{named}");
    }
}
