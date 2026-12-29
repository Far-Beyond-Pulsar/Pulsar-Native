use super::lifted;

/// (what it is, lines found, source)
const CASES: &[(&str, &[usize], &str)] = &[
    ("a plain allow", &[1], "#[allow(clippy::disallowed_methods)]\nfn a() { std::fs::read(p); }"),
    ("no disk call needed", &[1], "#[allow(clippy::disallowed_methods)]\nfn a() { helper(p); }"),
    ("a whole file", &[2], "//! docs\n#![allow(clippy::disallowed_methods)]\nfn a() { d.create_shader_module(x); }"),
    ("one of several lints, over lines", &[1], "#[allow(\n    dead_code,\n    clippy::disallowed_methods,\n)]\nfn a() {}"),
    ("a reason with brackets", &[1], "#[allow(clippy::disallowed_methods, reason = \"a (b) c\")]\nfn a() {}"),
    ("expect and warn", &[1, 3], "#[expect(clippy::disallowed_methods)]\nfn a() {}\n#[warn(clippy::all)]\nfn b() {}"),
    ("groups and all warnings", &[1, 2, 3], "#[allow(clippy::all)] fn a() {}\n#[allow(clippy::style)] fn b() {}\n#[allow(warnings)] fn c() {}"),
    ("the old name", &[1], "#[allow(clippy::disallowed_method)] fn a() {}"),
    ("behind cfg_attr", &[1], "#[cfg_attr(windows, allow(clippy::disallowed_methods))] fn a() {}"),
    ("in test builds only", &[3], "#![cfg_attr(test, expect(clippy::disallowed_methods))]\n#[cfg_attr(test, allow(clippy::all))] fn a() {}\n#[allow(clippy::all)] fn b() {}"),
    ("without tests", &[1], "#![cfg_attr(not(test), expect(clippy::disallowed_methods))]"),
    ("a statement", &[2], "fn a() {\n    #[allow(clippy::disallowed_methods)]\n    let x = p.exists();\n}"),
    ("after other attributes", &[2], "#[inline]\n#[allow(clippy::disallowed_methods)]\nfn a() {}"),
    ("cfg(not(test))", &[1], "#[cfg(not(test))] #[allow(clippy::disallowed_methods)] fn a() {}"),
    ("after a char literal and a lifetime", &[2], "fn a<'x>(q: &'x str) { q.split('\"'); }\n#[allow(clippy::disallowed_methods)] fn b() {}"),
    ("a shader module and the disk", &[1], "#[allow(clippy::disallowed_methods)]\nfn a() { let s = fs::read(p); d.create_shader_module(s); }"),
    ("a shader module", &[], "fn a() {\n    #[allow(clippy::disallowed_methods)]\n    let m = d.create_shader_module(D { s });\n    p.exists();\n}"),
    ("another lint", &[], "#[allow(dead_code, clippy::type_complexity)] fn a() {}"),
    ("tests", &[], "#[cfg(test)]\nmod tests {\n    #[allow(clippy::disallowed_methods)]\n    fn a() {}\n}"),
    ("the ban put back", &[], "#[allow(clippy::all)]\n#[deny(clippy::disallowed_methods)]\nmod a {}"),
    ("comments and strings", &[], "// #[allow(clippy::all)]\n/* /* */ #[allow(clippy::all)] */\nconst A: &str = r#\"\n#[allow(clippy::all)]\"#;"),
];

#[test]
fn lifted_lines() {
    for (what, lines, source) in CASES {
        assert_eq!(
            &lifted(source).expect("the patterns are constants"),
            lines,
            "{what}"
        );
    }
}
