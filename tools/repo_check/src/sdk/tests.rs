use super::*;

const PACKAGE: &str = "/repo/plugins/voxel";

/// `src/<file>` of a package whose `gpu` feature is on.
fn source(file: &str, text: &str) -> Source {
    let file = Path::new(PACKAGE).join("src").join(file);
    let patterns = Patterns::new().expect("valid");
    Source::of(file, text.into(), &BTreeSet::from(["gpu"]), &patterns).expect("valid")
}

fn below_repo(paths: impl IntoIterator<Item = PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .map(|path| disk::relative(&path, Path::new("/repo")).expect("inside"))
        .collect()
}

fn files(text: &str) -> Vec<String> {
    let patterns = Patterns::new().expect("valid");
    below_repo(source("presets.rs", text).embedded(Path::new(PACKAGE), &patterns))
}

#[test]
fn finds_what_a_source_embeds() {
    let text = r#"
        // include_str!("comment.txt")
        const A: &str = include_str!("../../../assets/a.level");
        const B: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../b.bin"));
        include!(concat!(env!("OUT_DIR"), "/generated.rs"));
        macro_rules! mesh { ($n:literal) => { include_bytes!(concat!("../meshes/", $n, ".mesh")) } }
        #[cfg(test)]
        mod tests { const C: &str = include_str!("../../../assets/test.txt"); }
        #[cfg(doctest)]
        #[doc = include_str!("../../../README.md")]
        struct Readme;
    "#;
    assert_eq!(
        files(text),
        ["assets/a.level", "plugins/b.bin", "plugins/voxel/meshes"]
    );
}

#[test]
fn leaves_out_what_a_game_does_not_build() {
    let text = r#"
        #[cfg(feature = "editor")]
        const A: &str = include_str!("../../../assets/editor.txt");
        #[cfg(feature = "gpu")]
        const B: &str = include_str!("../../../assets/gpu.txt");
    "#;
    assert_eq!(files(text), ["assets/gpu.txt"]);
    let whole = "#![cfg(feature = \"editor\")]\nconst A: &str = include_str!(\"../../../a.txt\");";
    assert!(files(whole).is_empty());

    let text = r#"
        #[cfg(feature = "editor")]
        mod editor;
        #[cfg(feature = "gpu")]
        mod drawing;
        #[cfg(test)]
        mod tests;
    "#;
    let patterns = Patterns::new().expect("valid");
    let off = |file| {
        let mut off = below_repo(source(file, text).modules_off(&patterns));
        off.sort();
        off
    };
    assert_eq!(
        off("lib.rs"),
        ["plugins/voxel/src/editor", "plugins/voxel/src/tests"]
    );
    assert_eq!(
        off("panel.rs"),
        [
            "plugins/voxel/src/panel/editor",
            "plugins/voxel/src/panel/tests"
        ]
    );
}

#[test]
fn the_copy_of_a_package_has_no_tests() {
    let package = Path::new("/repo/voxel");
    let has = |file: &str| copied(package, Path::new(file), &["/repo/voxel/fonts".into()]);
    assert!(has("/repo/voxel/src/tests/a.txt"));
    assert!(has("/repo/voxel/docs/page.md"));
    assert!(!has("/repo/voxel/tests/a.txt"));
    assert!(!has("/repo/voxel/regression/a.png"));
    assert!(!has("/repo/voxel/docs/images/a.PNG"));
    assert!(!has("/repo/voxel/fonts/ja.ttf"));
    assert!(!has("/repo/assets/a.txt"));
}

#[test]
fn a_game_does_not_link_an_editor_tool() {
    assert!(editor_only("id = \"tool\"\neditor_only = true").expect("valid"));
    assert!(!editor_only("id = \"kind\"").expect("valid"));
}

fn package(name: &str, features: &[(&str, &[&str])], dependencies: Vec<Dependency>) -> Package {
    Package {
        name: name.into(),
        dependencies,
        features: features
            .iter()
            .map(|(name, on)| ((*name).into(), on.iter().map(|f| (*f).into()).collect()))
            .collect(),
        ..Default::default()
    }
}

fn dependency(name: &str, optional: bool) -> Dependency {
    Dependency {
        name: name.into(),
        optional,
        uses_default_features: true,
        ..Default::default()
    }
}

#[test]
fn a_game_links_what_its_features_turn_on() {
    let packages = [
        package(
            "plugin",
            &[
                ("default", &["gpu"]),
                ("gpu", &["dep:drawing", "maybe?/extra"]),
                ("editor", &["dep:panels", "component/editor"]),
            ],
            vec![
                dependency("component", false),
                dependency("drawing", true),
                dependency("panels", true),
                dependency("maybe", true),
                Dependency {
                    kind: Some("dev".into()),
                    ..dependency("testing", false)
                },
            ],
        ),
        package(
            "component",
            &[("editor", &["dep:widgets"])],
            vec![dependency("widgets", true)],
        ),
    ];
    let linked = linked(&by_name(&packages), &["plugin"]);
    assert_eq!(
        linked.keys().copied().collect::<Vec<_>>(),
        ["component", "drawing", "plugin"]
    );
}
