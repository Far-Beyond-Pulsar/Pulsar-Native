use engine_fs::picker::{Browser, Options, Scope, Selection};
use engine_fs::{FsProvider, LocalFsProvider};
use tempfile::tempdir;

#[test]
fn picker_lists_nonmatching_files_but_only_validates_matches() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let fs = LocalFsProvider::new();
    let folder = root.join("assets");
    let image = root.join("texture.PNG");
    let level = root.join("map.level.json");
    let other = root.join("README.txt");
    fs.create_dir_all(&folder)?;
    for file in [&image, &level, &other] {
        fs.create_file(file, b"")?;
    }

    let browser = Browser::new(Options::new(
        Scope::Sandboxed(root.to_owned()),
        Selection::files([".png", "level.json"]),
    ))?;
    let items = browser.list(root)?;
    assert_eq!(items.len(), 4);
    assert!(items
        .iter()
        .any(|item| item.path == folder && item.can_open && !item.selectable));
    assert!(items
        .iter()
        .any(|item| item.path == other && !item.selectable));
    assert!(browser.validate(std::slice::from_ref(&image)).is_ok());
    assert!(browser.validate(std::slice::from_ref(&level)).is_ok());
    assert!(browser.validate(std::slice::from_ref(&other)).is_err());
    assert!(browser.validate(std::slice::from_ref(&folder)).is_err());
    assert!(browser.validate(&[image.clone(), level]).is_err());

    let browser = Browser::new(Options {
        multiple: true,
        ..Options::new(Scope::Unsandboxed, Selection::Folders)
    })?;
    assert!(browser.validate(&[root.to_owned(), folder]).is_ok());
    assert!(browser.validate(&[image]).is_err());
    Ok(())
}

#[test]
fn picker_sandbox_rejects_outside_paths_and_parent_components() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("sandbox");
    let other = temp.path().join("sandbox-neighbor");
    let fs = LocalFsProvider::new();
    fs.create_dir_all(&root)?;
    fs.create_dir_all(&other)?;
    let browser = Browser::new(Options {
        start_directory: Some(other.clone()),
        ..Options::new(Scope::Sandboxed(root.clone()), Selection::Folders)
    })?;
    assert_eq!(browser.initial_directory()?, root);
    assert!(browser.list(&other).is_err());
    assert!(browser.list(&root.join("../sandbox-neighbor")).is_err());
    assert!(browser.validate(&[other]).is_err());
    assert!(browser.validate(&[root.join("../sandbox")]).is_err());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn picker_sandbox_disables_symlinks_leading_outside() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("sandbox");
    LocalFsProvider::new().create_dir_all(&root)?;
    let link = root.join("outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(temp.path(), &link)?;
    #[cfg(windows)]
    {
        // Junctions exercise Windows reparse points without needing elevation.
        let status = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ErrorAction Stop -ItemType Junction -Path $env:PULSAR_TEST_PICKER_LINK -Target $env:PULSAR_TEST_PICKER_TARGET | Out-Null",
            ])
            .env("PULSAR_TEST_PICKER_LINK", &link)
            .env("PULSAR_TEST_PICKER_TARGET", temp.path())
            .status()?;
        anyhow::ensure!(status.success(), "Could not create test junction");
    }
    let browser = Browser::new(Options::new(
        Scope::Sandboxed(root.clone()),
        Selection::Folders,
    ))?;
    let items = browser.list(&root)?;
    assert!(items
        .iter()
        .any(|item| item.path == link && !item.can_open && !item.selectable));
    assert!(browser.list(&link).is_err());
    assert!(browser.validate(&[link]).is_err());
    Ok(())
}
