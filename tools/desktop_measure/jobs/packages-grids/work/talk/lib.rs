//! Says how long something took, in words.
pulsar_plugins::installed!("pulsar-plugin.toml", build);

pub fn build(_plugin: &mut pulsar_plugins::PluginBuilder) {}

pub fn said(seconds: i64) -> String {
    let time = std::time::Duration::from_secs(seconds.max(0) as u64);
    format!("acme.talk says {}", humantime::format_duration(time))
}

inventory::submit! {
    pulsar_script_vm::NativeRegistration {
        build: || {
            pulsar_script_vm::NativeFn::builder("talk::said")
                .doc("How long that is, in words.")
                .side_effect_free()
                .attr("category", "Talk")
                .params(["seconds"])
                .build(said)
        },
    }
}
