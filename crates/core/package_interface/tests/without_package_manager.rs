//! A program without `package_manager` must say so for a project with packages,
//! not build it as if it had none.

use std::collections::BTreeSet;

#[test]
fn a_project_with_a_lock_file_is_an_error_and_one_without_has_no_packages() {
    let project = tempfile::tempdir().unwrap();
    let cache = project.path().join("cache");
    let found = package_interface::code_packages(&cache, project.path());
    assert_eq!(found, Ok(Vec::new()));

    let lock = project.path().join(package_interface::LOCK_FILE);
    engine_fs::virtual_fs::create_file(&lock, b"").unwrap();
    let error = package_interface::code_packages(&cache, project.path()).unwrap_err();
    assert!(error.contains("without the package manager"), "{error}");
    let error = package_interface::record_crates(project.path(), "a", "b", &BTreeSet::new());
    assert!(error.is_err());
}
