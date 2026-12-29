//! A packaged game serves the package folders its content lists. A test
//! program of its own: serving packaged content is process-wide.

#![expect(clippy::disallowed_methods)]

use std::io::Read as _;

use engine_fs::virtual_fs::{self, mounts};

#[test]
fn a_packaged_game_serves_the_listed_package_folders() {
    let content = tempfile::tempdir().unwrap();
    let plugins = content.path().join("plugins");
    std::fs::create_dir_all(plugins.join("acme.kit")).unwrap();
    std::fs::write(plugins.join("acme.kit/data.bin"), b"packed").unwrap();
    std::fs::write(plugins.join("packages.list"), "acme.kit\n../escape\n").unwrap();
    // The game's project folder can be an asset cache, apart from the content.
    let cache = tempfile::tempdir().unwrap();

    virtual_fs::serve_packaged_folders(Some(content.path().to_path_buf()));
    virtual_fs::mount_project(cache.path());

    let file = cache.path().join("plugins/acme.kit/data.bin");
    assert!(virtual_fs::open_read_streams(&file));
    let mut read = String::new();
    virtual_fs::open_read(&file)
        .unwrap()
        .read_to_string(&mut read)
        .unwrap();
    assert_eq!(read, "packed");
    let folders: Vec<String> = virtual_fs::list_dir(&cache.path().join("plugins"))
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(folders, ["acme.kit"]);
    assert!(mounts::is_read_only(
        &virtual_fs::write_file(&file, b"x").unwrap_err()
    ));
    virtual_fs::serve_packaged_folders(None);
}
