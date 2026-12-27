//! A class of a mounted package never costs the project's own its id.

use engine_fs::virtual_fs::{set_package_mounts, unmount_project, PackageMount};
use pulsar_class::{ClassId, ClassRegistry};

const META: &str = r#"{"class_id":"door-id"}"#;

#[test]
fn a_package_copy_of_a_project_class_leaves_the_projects_class_json_alone() {
    let project = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    // `plugins/...` sorts before `src/...`: the package's copy is seen first.
    let own = project.path().join("src/classes/Door.class");
    let theirs = package.path().join("Door.class");
    for dir in [&own, &theirs] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("class.json"), META).unwrap();
    }
    set_package_mounts(
        project.path(),
        &[PackageMount {
            id: "acme.kit".into(),
            dir: package.path().to_path_buf(),
            writable: false,
        }],
    )
    .unwrap();

    let registry = ClassRegistry::scan(project.path());

    for dir in [&own, &theirs] {
        assert_eq!(
            std::fs::read_to_string(dir.join("class.json")).unwrap(),
            META
        );
    }
    let kept = registry.by_id(&ClassId::from("door-id")).unwrap();
    assert_eq!(kept.dir, project.path().join("src/classes/Door.class"));
    let mounted = project.path().join("plugins/acme.kit/Door.class");
    let entry = registry
        .entries()
        .iter()
        .find(|entry| entry.dir == mounted)
        .expect("the package's class is the project's too");
    assert_eq!(entry.id, ClassId::from("name:Door"));
    unmount_project(project.path());
}

#[test]
fn two_packages_copies_of_one_class_keep_two_ids() {
    let project = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    let class = package.path().join("Door.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("class.json"), META).unwrap();
    let mount = |id: &str| PackageMount {
        id: id.into(),
        dir: package.path().to_path_buf(),
        writable: false,
    };
    set_package_mounts(
        project.path(),
        &[mount("acme.a"), mount("acme.b"), mount("acme.c")],
    )
    .unwrap();

    let registry = ClassRegistry::scan(project.path());

    let ids: Vec<&str> = registry
        .entries()
        .iter()
        .filter(|entry| entry.dir.starts_with(project.path().join("plugins")))
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(ids, ["door-id", "name:Door", "name:acme.c/Door.class"]);
    unmount_project(project.path());
}
