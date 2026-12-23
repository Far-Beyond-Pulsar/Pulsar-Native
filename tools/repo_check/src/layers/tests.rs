use super::*;

const CONFIG: &str = r#"
[layers.kernel]
may_use = ["kernel"]
[layers.plugin]
may_use = ["plugin", "kernel"]
[paths]
"crates/core" = { layer = "kernel" }
"crates/core/special/" = { layer = "plugin" }
"#;

fn link(name: &str, directory: &str, dev: bool) -> Link {
    Link {
        name: name.to_owned(),
        directory: PathBuf::from(directory),
        dev,
    }
}

#[test]
fn the_longest_path_prefix_names_the_layer() {
    let config = Config::parse(CONFIG).expect("valid");
    let root = Path::new("repo");
    let layer = |dir: &str| {
        config
            .entry(root, "x", &root.join(dir))
            .map(|e| e.layer.as_str())
    };
    assert_eq!(layer("crates/core/a"), Some("kernel"));
    assert_eq!(layer("crates/core/special"), Some("plugin"));
    assert_eq!(layer("crates/core_other"), None);
}

#[test]
fn a_kernel_crate_may_not_use_a_plugin() {
    let config = Config::parse(CONFIG).expect("valid");
    let root = Path::new("repo");
    let member = |dir: &str, links| Member {
        directory: root.join(dir),
        links,
    };
    let used = link("b", "repo/crates/core/special", true);
    let members = BTreeMap::from([
        ("a".to_owned(), member("crates/core/a", vec![used])),
        ("c".to_owned(), member("elsewhere", Vec::new())),
    ]);
    let (errors, found) = violations(root, &config, &members);
    assert_eq!(errors, ["c: no layer in architecture/layers.toml"]);
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        ["a -> b  (kernel -> dev plugin)"]
    );
}
