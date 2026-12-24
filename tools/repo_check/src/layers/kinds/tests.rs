use super::*;

#[test]
fn identifiers_split_into_words() {
    for (identifier, expected) in [
        ("MESH_BOUNDS", &["mesh", "bounds"][..]),
        ("meshBounds", &["mesh", "bounds"]),
        ("MeshBoundsRow", &["mesh", "bounds", "row"]),
        ("VGMesh", &["vg", "mesh"]),
        ("static_mesh2D", &["static", "mesh", "2"]),
        ("class.ts", &["class", "ts"]),
    ] {
        assert_eq!(words(identifier), expected, "{identifier}");
    }
}

#[test]
fn comments_go_and_strings_stay() {
    assert_eq!(strip_comments("a // mesh\nb /* fog */ c"), "a \nb  c");
    assert_eq!(strip_comments(r#""x // \" y" // z"#), r#""x // \" y" "#);
}

#[test]
fn a_recorded_line_needs_a_reason_and_leaves_alone() {
    let text = "# why\na.rs | fog | known\nb.rs | fog |\n";
    let (recorded, errors) = parse_recorded(text);
    assert_eq!(recorded.len(), 1);
    assert_eq!(errors.len(), 1);
    let gone = ("a.rs".to_owned(), "fog".to_owned());
    assert_eq!(without(text, &[&gone]), "# why\nb.rs | fog |\n");
}

#[test]
fn test_modules_are_not_read() {
    let patterns = Patterns::new().expect("the patterns are constants");
    let files = BTreeMap::from([
        (
            PathBuf::from("src/lib.rs"),
            "#[cfg(test)]\nmod tests;\nfn a() {}\n#[cfg(test)]\nmod more {\n}".to_owned(),
        ),
        (PathBuf::from("src/tests.rs"), String::new()),
        (PathBuf::from("src/tests/deeper.rs"), String::new()),
    ]);
    let checked = checked_files(&patterns, files);
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].1, "#[cfg(test)]\nmod tests;\nfn a() {}\n");
}

#[test]
fn an_idiom_names_no_kind() {
    let idioms = [vec!["high", "water", "mark"]];
    for (identifier, names) in [
        ("water", true),
        ("HighWater", true),
        ("waterMark", true),
        ("incomingHighWaterMark", false),
        ("HighWaterMarkOfWater", true),
    ] {
        let found = has(&words(identifier), &["water"], &idioms);
        assert_eq!(found, names, "{identifier}");
    }
}
