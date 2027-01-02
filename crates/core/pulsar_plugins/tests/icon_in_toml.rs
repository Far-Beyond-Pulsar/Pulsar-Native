//! A plugin descriptor's `icon` gives the plugin its icon.

mod plugin {
    pub fn build(_: &mut pulsar_plugins::PluginBuilder) {}

    pulsar_plugins::installed!("tests/fixtures/icon/pulsar-plugin.toml", build);
}

#[test]
fn a_descriptor_with_icon_gives_the_plugin_its_icon() {
    let descriptor = plugin::plugin_descriptor();
    assert_eq!(descriptor.icon.as_deref(), Some("icon.svg"));
    assert_eq!(
        descriptor.version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    let icon = pulsar_plugins::icon_of(&descriptor.id).unwrap();
    assert_eq!(icon.format, pulsar_plugins::IconFormat::Svg);
    assert_eq!(icon.bytes, include_bytes!("fixtures/icon/icon.svg"));
}
