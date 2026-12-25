use super::*;

fn files(text: &str) -> Vec<String> {
    let include = Regex::new(r"\binclude(?:_str|_bytes)?!\s*\(").expect("valid");
    let (file, package) = ("/repo/plugins/voxel/src/presets.rs", "/repo/plugins/voxel");
    let found = embedded(text, Path::new(file), Path::new(package), &include).expect("valid");
    found
        .iter()
        .map(|path| disk::relative(path, Path::new("/repo")).expect("inside"))
        .collect()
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
fn the_copy_of_a_package_has_no_tests() {
    let package = Path::new("/repo/voxel");
    assert!(copied(package, Path::new("/repo/voxel/src/tests/a.txt")));
    assert!(!copied(package, Path::new("/repo/voxel/tests/a.txt")));
    assert!(!copied(package, Path::new("/repo/assets/a.txt")));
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
    let linked = linked(&packages, &["plugin"]);
    assert_eq!(
        linked.keys().copied().collect::<Vec<_>>(),
        ["component", "drawing", "plugin"]
    );
}
