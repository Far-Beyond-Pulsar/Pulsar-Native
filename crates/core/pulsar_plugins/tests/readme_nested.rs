//! A README in a subfolder finds its images beside itself.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/readme-nested/pulsar-plugin.toml", build);
}

#[test]
fn a_nested_readme_and_its_relative_image_are_compiled_in() {
    let descriptor = plugin::plugin_descriptor();
    assert_eq!(descriptor.readme.as_deref(), Some("docs/page.md"));
    let readme = pulsar_plugins::readme_of(&descriptor.id).expect("the README is registered");
    assert_eq!(
        readme.text,
        include_str!("fixtures/readme-nested/docs/page.md")
    );
    assert_eq!(readme.images.len(), 1);
    assert_eq!(readme.images[0].path, "pic.png");
    assert_eq!(
        readme.images[0].bytes,
        include_bytes!("fixtures/readme-nested/docs/pic.png")
    );
}
