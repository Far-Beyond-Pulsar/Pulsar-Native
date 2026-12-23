//! A slot for another plugin's asset: pick one, open it in its own editor.
//! Nothing here shows or edits the asset itself.

use std::path::PathBuf;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{
    AnyElement, App, AppContext as _, Context, Corner, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Subscription, Window, div,
};
use plugin_editor_api::OpenAsset;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{Disableable as _, Sizable as _, h_flex};
use ui_common::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery};
use ui_common::in_task::InTask as _;
use vehicles_assets::Reference;

/// Opens a project file in the editor that owns it.
pub fn open_asset(path: PathBuf, window: &mut Window, cx: &mut App) {
    window.dispatch_action(Box::new(OpenAsset { path }), cx);
}

/// The button beside a slot.
pub fn open_button(id: impl Into<SharedString>, path: Option<PathBuf>) -> Button {
    let id: SharedString = id.into();
    let selector = id.to_string();
    Button::new(id)
        .debug_selector(move || selector)
        .outline()
        .xsmall()
        .label(t!("Vehicles.Slot.Open").to_string())
        .disabled(path.is_none())
        .on_click(move |_, window, cx| {
            if let Some(path) = path.clone() {
                open_asset(path, window, cx);
            }
        })
}

/// What the audio plugin reads.
pub const SOUNDS: [&str; 4] = ["wav", "ogg", "mp3", "flac"];

pub struct AssetSlot {
    id: &'static str,
    root: Option<PathBuf>,
    picker: Entity<AssetPicker>,
    _picked: Subscription,
}

impl AssetSlot {
    /// `picked` gets the chosen asset as the plugin's files name one: by the
    /// project's id for it, with its path as the hint.
    pub fn new<V: 'static>(
        id: &'static str,
        extensions: &[&str],
        root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<V>,
        picked: impl Fn(&mut V, Reference, &mut Context<V>) + Clone + 'static,
    ) -> Self {
        let queries = extensions
            .iter()
            .map(|e| AssetQuery::extension(*e))
            .collect();
        let of = root.clone();
        let picker = cx.new(|cx| AssetPicker::new("", Vec::new(), of, queries, window, cx));
        let of = root.clone();
        let _picked = cx.subscribe(&picker, move |_, picker, _: &AssetPickedEvent, cx| {
            let path = picker.read(cx).selected_path().to_owned();
            let (root, picked) = (of.clone(), picked.clone());
            let named = TaskDescription::new(
                t!("Vehicles.Task.Name", name = path).to_string(),
                "vehicles.editor",
                TaskDuration::Short,
            );
            cx.in_task(
                named,
                move |_| {
                    let index = root
                        .as_ref()
                        .and_then(|root| engine_fs::open_project_file_index(root).ok().flatten());
                    let ids = index
                        .zip(root.as_ref())
                        .and_then(|(index, root)| index.asset_ids_for_path(&root.join(&path)).ok());
                    let id = ids.and_then(|ids| ids.into_iter().next());
                    Reference::new(id.unwrap_or_default(), path)
                },
                move |view, reference, cx| picked(view, reference, cx),
            )
            .detach();
        });
        Self {
            id,
            root,
            picker,
            _picked,
        }
    }

    /// The slot holding the asset at `path` (`""`: none).
    pub fn element(&self, path: &str, enabled: bool, cx: &mut App) -> AnyElement {
        if self.picker.read(cx).selected_path() != path {
            self.picker
                .update(cx, |picker, _| picker.set_selected_path(path));
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        let name = if name.is_empty() {
            t!("Vehicles.Slot.None").to_string()
        } else {
            name.to_owned()
        };
        let trigger = Button::new(self.id).ghost().small().disabled(!enabled);
        let file = self.root.as_ref().filter(|_| !path.is_empty());
        let file = file.map(|root| root.join(path));
        let picker = AssetPicker::control(
            self.picker.clone(),
            self.id,
            Corner::BottomRight,
            trigger,
            name,
        );
        h_flex()
            .gap_1()
            .min_w_0()
            .child(div().flex_1().min_w_0().child(picker))
            .child(open_button(format!("open-{}", self.id), file))
            .into_any_element()
    }
}
