//! A plugin library, which has its own copy of `engine_fs`, reads the files of
//! a package the host mounted, once it is handed the host's mounts.

use std::path::PathBuf;

use engine_fs::virtual_fs::{self, PackageMount};
use plugin_manager::PermanentLibrary;

/// The compiled fixture plugin library in the test's dependency directory.
fn fixture_library() -> PathBuf {
    let deps = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let prefix = format!("{}plugin_loader_fixture", std::env::consts::DLL_PREFIX);
    let suffix = std::env::consts::DLL_SUFFIX;
    let exact = deps.join(format!("{prefix}{suffix}"));
    if exact.is_file() {
        return exact;
    }
    std::fs::read_dir(&deps)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(suffix))
        })
        .expect("the plugin loader fixture library")
}

type Reads = unsafe extern "C" fn(*const u8, usize, *const u8, usize) -> bool;

#[test]
fn a_library_reads_a_package_the_host_mounted() {
    let project = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    std::fs::write(package.path().join("a.txt"), b"alpha").unwrap();
    virtual_fs::set_package_mounts(
        project.path(),
        &[PackageMount {
            id: "acme.kit".into(),
            dir: package.path().to_path_buf(),
            writable: false,
        }],
    )
    .unwrap();
    let file = project.path().join("plugins/acme.kit/a.txt");
    let path = file.to_str().unwrap();
    assert_eq!(virtual_fs::read_file(&file).unwrap(), b"alpha");

    let library = PermanentLibrary::new(&fixture_library()).unwrap();
    // SAFETY: the fixture declares this symbol with this signature.
    let reads: libloading::Symbol<Reads> = unsafe { library.get(b"_fixture_reads") }.unwrap();
    let read_in_library =
        // SAFETY: both slices live across the call.
        || unsafe { reads(path.as_ptr(), path.len(), b"alpha".as_ptr(), 5) };
    assert!(!read_in_library(), "its own table has no such mount");

    // SAFETY: the symbol `export_mounts_attach!` generates.
    let attach: libloading::Symbol<virtual_fs::mounts::AttachFn> =
        unsafe { library.get(virtual_fs::mounts::ATTACH_SYMBOL.as_bytes()) }.unwrap();
    // SAFETY: the pointer is this process's exported table.
    assert!(unsafe { attach(virtual_fs::mounts::export_host_mounts()) });
    assert!(read_in_library());

    // Removed by the host, gone for the library too.
    virtual_fs::set_package_mounts(project.path(), &[]).unwrap();
    assert!(!read_in_library());
}
