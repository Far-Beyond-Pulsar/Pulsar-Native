use super::*;

/// One test, for the folder is the program's.
#[test]
fn files_are_in_the_folder_of_the_game_and_nowhere_else() {
    assert!(file_write("a.txt".into(), "x".into()).is_err(), "no folder");

    let home = std::env::temp_dir().join(format!("pulsar_file_nodes_{}", std::process::id()));
    let folder = home.join("project/files");
    set_files_folder(folder.clone());
    // Before the first file.
    assert_eq!(file_read("a.txt".into()).ok(), None);
    assert_eq!(dir_list(".".into()), Ok(vec![]));

    // Files and folders that are not there yet, too.
    let outside = home.join("a.txt");
    let beside = home.join("project/files-2/a.txt");
    for path in [
        "../a.txt",
        "saves/../../a.txt",
        "new/deeper/../../../a.txt",
        "/a.txt",
        "//server/share/a.txt",
        r"\\server\share\a.txt",
        r"..\a.txt",
        "C:/a.txt",
        "C:a.txt",
        "a.txt:hidden",
        "NUL",
        "com1.txt",
        "new/aux .txt",
        "name.",
        outside.to_str().unwrap(),
        beside.to_str().unwrap(),
    ] {
        let path = || path.to_owned();
        assert!(file_write(path(), "x".into()).is_err(), "{}", path());
        assert!(file_append(path(), "x".into()).is_err(), "{}", path());
        assert!(file_write_lines(path(), vec![]).is_err(), "{}", path());
        assert!(dir_create(path()).is_err(), "{}", path());
        assert!(!file_exists(path()), "{}", path());
    }
    assert!(!virtual_fs::exists(&outside).unwrap());
    let made = virtual_fs::list_dir(&folder).unwrap();
    assert!(
        made.is_empty(),
        "a refused path leaves nothing: {}",
        made.len()
    );

    // What is outside is not read, moved or removed.
    virtual_fs::write_file(&outside, b"theirs").unwrap();
    file_write("mine.txt".into(), "x".into()).unwrap();
    let path = || "../../a.txt".to_owned();
    let mine = || "mine.txt".to_owned();
    assert!(file_read(path()).is_err() && file_size(path()).is_err());
    assert!(file_delete(path()).is_err() && dir_remove("..".into()).is_err());
    assert!(file_move(path(), mine()).is_err() && file_move(mine(), path()).is_err());
    assert!(file_copy(path(), mine()).is_err() && file_copy(mine(), path()).is_err());
    assert!(dir_list("..".into()).is_err() && dir_walk("..".into()).is_err());
    assert_eq!(virtual_fs::read_file(&outside).unwrap(), b"theirs");

    // Nor all files at once, by a path that came out empty.
    for path in ["", ".", "saves/.."] {
        assert!(file_delete(path.into()).is_err(), "{path}");
        assert!(dir_remove(path.into()).is_err(), "{path}");
    }

    for path in ["b.txt", "new/deeper/b.txt", "new/../c.txt", "./console.txt"] {
        file_write(path.into(), "x".into()).unwrap();
        file_append(path.into(), "y".into()).unwrap();
        assert_eq!(file_read(path.into()).unwrap(), "xy", "{path}");
        let there = path_absolute(path.into()).unwrap();
        assert_eq!(file_read(there).unwrap(), "xy", "{path}");
    }
    let mut all = dir_walk("".into()).unwrap();
    all.sort();
    assert_eq!(
        all,
        [
            "b.txt",
            "c.txt",
            "console.txt",
            "mine.txt",
            "new/deeper/b.txt"
        ]
    );
    assert!(file_delete("new".into()).is_err(), "it is a folder");
    dir_remove("new".into()).unwrap();
    assert!(!dir_exists("new".into()));

    permissions_are_those_of_the_file(&folder);
    #[cfg(unix)]
    links_lead_nowhere(&folder, &outside);

    // Another game has its own.
    set_files_folder(home.join("other"));
    assert!(!file_exists("b.txt".into()));
    virtual_fs::delete_path(&home).unwrap();
}

fn permissions_are_those_of_the_file(folder: &Path) {
    use engine_fs::{FsProvider as _, LocalFsProvider};

    let (writable, readable) = (true, true);
    let of = |path: &str| file_permissions(path.into()).unwrap();
    assert_eq!(of("mine.txt"), (writable, readable, false));
    assert_eq!(of("."), (writable, readable, false), "a folder");
    assert!(file_permissions("nothing.txt".into()).is_err());

    let program = folder.join("run.bat");
    LocalFsProvider::new()
        .create_executable_file(&program, b"")
        .unwrap();
    assert_eq!(of("run.bat"), (writable, readable, true));
    file_delete("run.bat".into()).unwrap();
}

#[cfg(unix)]
fn links_lead_nowhere(folder: &Path, outside: &Path) {
    use std::os::unix::fs::symlink;

    let above = outside.parent().unwrap();
    symlink(outside, folder.join("link.txt")).unwrap();
    symlink(above.join("not-there.txt"), folder.join("new.txt")).unwrap();
    symlink(above, folder.join("up")).unwrap();
    for path in ["link.txt", "new.txt", "up/a.txt", "up/more/a.txt"] {
        assert!(file_write(path.into(), "x".into()).is_err(), "{path}");
        assert!(file_read(path.into()).is_err(), "{path}");
    }
    assert!(!virtual_fs::exists(&above.join("not-there.txt")).unwrap());
    assert!(dir_walk("".into())
        .unwrap()
        .iter()
        .all(|f| !f.contains("up")));
}
