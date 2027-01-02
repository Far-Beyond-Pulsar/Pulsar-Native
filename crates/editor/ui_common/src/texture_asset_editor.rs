//! Reflected texture asset editor backed by the shared searchable asset picker.

use crate::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery, LinkLookup};
use gpui::{prelude::*, *};
use pulsar_reflection::{
    AssetKind as _, BoundPropertyEditor, PropertyEditorArgs, PropertyEditorFactory,
    TextureAssetKind, TextureSrc,
};
use std::path::PathBuf;
use ui::button::{Button, ButtonVariants as _};
use ui::Sizable;

struct TextureSrcEditor {
    label: String,
    id_prefix: String,
    prop_name: String,
    picker: Entity<AssetPicker>,
    path: String,
    /// Finds `path` from a typed reference, off the UI thread.
    link: LinkLookup,
    write_back: pulsar_reflection::PropertyWriteBack,
    _subscriptions: Vec<Subscription>,
}

impl TextureSrcEditor {
    fn new(args: &PropertyEditorArgs<'_>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = args
            .current_value
            .downcast_ref::<TextureSrc>()
            .cloned()
            .unwrap_or_default();
        let project_root = engine_state::get_project_path().map(PathBuf::from);
        let picker = cx.new(|cx| {
            AssetPicker::new(
                String::new(),
                Vec::new(),
                project_root,
                AssetQuery::for_kind::<TextureAssetKind>(),
                window,
                cx,
            )
        });
        let subscriptions = vec![cx.subscribe_in(
            &picker,
            window,
            |this: &mut Self, picker, _event: &AssetPickedEvent, window, cx| {
                let selected = picker.read(cx).selected_path().to_owned();
                this.link.cancel();
                if this.path == selected {
                    return;
                }
                this.path = selected.clone();
                let value = picker
                    .read(cx)
                    .selected_or_create_asset_ref::<TextureAssetKind>()
                    .map(TextureSrc::from_ref)
                    .unwrap_or_else(|| TextureSrc::new(selected));
                (this.write_back)(Box::new(value), window, cx);
                cx.notify();
            },
        )];

        let mut editor = Self {
            label: args.display_name.to_owned(),
            id_prefix: args.id_prefix.to_owned(),
            prop_name: args.prop_name.to_owned(),
            picker,
            path: String::new(),
            link: LinkLookup::default(),
            write_back: args.write_back.clone(),
            _subscriptions: subscriptions,
        };
        editor.set_value(&value, cx);
        editor
    }

    fn set_value(&mut self, value: &TextureSrc, cx: &mut Context<Self>) {
        if let Some(path) = value.legacy_path() {
            self.link.cancel();
            self.show_path(path.to_owned(), cx);
            return;
        }
        let root = engine_state::get_project_path().map(PathBuf::from);
        let (Some(reference), Some(root)) = (value.asset_ref(), root) else {
            self.link.cancel();
            self.show_path(String::new(), cx);
            return;
        };
        let found = self.link.follow(
            &root,
            TextureAssetKind::KIND,
            reference.as_str(),
            cx,
            |this: &mut Self, path, cx| {
                this.link.finish();
                this.show_path(path, cx);
                // The "Loading…" label goes even when the path did not change.
                cx.notify();
            },
        );
        if let Some(path) = found {
            self.show_path(path, cx);
        }
    }

    fn show_path(&mut self, path: String, cx: &mut Context<Self>) {
        if self.path == path {
            return;
        }
        self.path = path.clone();
        self.picker
            .update(cx, |picker, _| picker.set_selected_path(path));
        cx.notify();
    }
}

impl Render for TextureSrcEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let display = if self.path.is_empty() && self.link.pending() {
            "Loading…".to_owned()
        } else if self.path.is_empty() {
            "No texture selected".to_owned()
        } else {
            std::path::Path::new(&self.path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&self.path)
                .to_owned()
        };
        let picker = self.picker.clone();
        let control = AssetPicker::control(
            picker,
            format!("texture-asset-picker-{}-{}", self.id_prefix, self.prop_name),
            Corner::BottomLeft,
            Button::new(format!(
                "texture-asset-picker-btn-{}-{}",
                self.id_prefix, self.prop_name
            ))
            .xsmall()
            .ghost(),
            display,
        );
        pulsar_reflection::prims::style::property_row(&self.label, control, cx)
    }
}

fn texture_src_editor(
    args: &PropertyEditorArgs<'_>,
    window: &mut Window,
    cx: &mut App,
) -> BoundPropertyEditor {
    let entity = cx.new(|cx| TextureSrcEditor::new(args, window, cx));
    BoundPropertyEditor::new(
        entity,
        |editor: &mut TextureSrcEditor, value: &TextureSrc, _window, cx| {
            editor.set_value(value, cx)
        },
    )
}

pulsar_reflection::inventory::submit! {
    pulsar_reflection::UiPropertyEditorHint {
        type_id: std::any::TypeId::of::<TextureSrc>(),
        fn_ptr: pulsar_reflection::erase_property_editor_fn_ptr(
            texture_src_editor as PropertyEditorFactory
        ),
    }
}
