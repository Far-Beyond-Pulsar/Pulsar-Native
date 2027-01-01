//! The embed example runs a project from the first tick to the end of its
//! session.

#![expect(clippy::disallowed_methods)]

#[allow(dead_code)]
#[path = "../examples/embed_runtime.rs"]
mod embed_runtime;

#[test]
fn the_embed_example_runs_a_project() {
    let project = tempfile::tempdir().unwrap();
    let scenes = project.path().join("scenes");
    std::fs::create_dir_all(&scenes).unwrap();
    std::fs::write(
        scenes.join("default.level"),
        r#"{ "version": "1.0", "objects": [] }"#,
    )
    .unwrap();
    assert_eq!(embed_runtime::host(project.path(), 5), Ok(5));
}
