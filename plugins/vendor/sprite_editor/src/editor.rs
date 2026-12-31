//! What the plugin registers for the editor (the `editor` feature): the
//! `.sprite` file type and its editor.

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(plugin_manager::PluginEditorProvider {
        origin: p.origin(),
        id: sprite_editor::PROVIDER_ID,
        create: sprite_editor::SpriteEditorProvider::create,
    });
    // Reading and writing the file type with the asset tools.
    p.add(sprite_editor::assistant::format(p.origin()));
    p.add(sprite_editor::assistant::companions(p.origin()));
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_provider_offers_the_sprite_file_type() {
        let provider = sprite_editor::SpriteEditorProvider::create();
        let types = provider.file_types();
        assert_eq!(types.len(), 1);
        assert_eq!(types[0].extension, sprite_format::EXTENSION);
    }
}
