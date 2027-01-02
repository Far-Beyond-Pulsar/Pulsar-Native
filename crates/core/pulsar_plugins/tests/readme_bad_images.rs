//! An image that cannot be compiled in is left out so its alt text shows.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/readme-bad-images/pulsar-plugin.toml", build);
}

#[test]
fn unsupported_oversized_and_missing_images_are_left_out_and_the_good_one_is_kept() {
    let descriptor = plugin::plugin_descriptor();
    let readme = pulsar_plugins::readme_of(&descriptor.id).expect("the README is registered");
    assert_eq!(
        readme.text,
        include_str!("fixtures/readme-bad-images/README.md")
    );
    assert_eq!(readme.images.len(), 1, "{:?}", readme.images);
    assert_eq!(readme.images[0].path, "ok.png");
    assert_eq!(readme.images[0].format, pulsar_plugins::IconFormat::Png);
    assert_eq!(
        readme.images[0].bytes,
        include_bytes!("fixtures/readme-bad-images/ok.png")
    );
}
