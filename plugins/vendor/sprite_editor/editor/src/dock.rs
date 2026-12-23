//! The editor's dock: every part of the editor is a panel in an engine dock
//! workspace, so the panes resize, tab together, and can be rearranged.
//!
//! The document and the view stay in the one [`SpriteEditor`] entity; a
//! [`SpritePanel`] holds that entity and a [`Kind`], and draws its part of it.
//!
//! The arrangement is saved (debounced) as the dock's own state in the user's
//! app data (`configs/sprite_editor_layout.json`, rewritten in place) and read
//! back when an editor opens. View > Reset layout and the Show items bring a
//! closed or lost panel back.

use crate::{panel::SpriteEditor, widgets::Cx};
use gpui::*;
use rust_i18n::t;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use ui::dock::{
    register_panel, DockArea, DockAreaState, DockEvent, DockItem, DockPlacement, Panel, PanelEvent,
    PanelInfo, PanelState, PanelView,
};
use ui::workspace::Workspace;
use ui::{ActiveTheme as _, IconName};

/// The dock channel the sprite editor's panels share (others use 0 to 9 and 21, 22).
const DOCK_CHANNEL: u32 = 23;
/// How long the layout must stay unchanged before it is written.
const SAVE_DELAY: Duration = Duration::from_millis(600);
/// A saved layout larger than this is ignored (it is a few KB).
const MAX_LAYOUT_BYTES: usize = 256 * 1024;

actions!(
    sprite_editor,
    [
        ResetLayout,
        ShowTools,
        ShowCanvas,
        ShowTimeline,
        ShowTool,
        ShowColor,
        ShowLayers,
        ShowTags,
        ShowSlices,
        ShowSprite,
        ShowPreview,
    ]
);

/// The parts of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tools,
    Canvas,
    Timeline,
    Tool,
    Color,
    Layers,
    Tags,
    Slices,
    Sprite,
    Preview,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Tools,
        Kind::Canvas,
        Kind::Timeline,
        Kind::Tool,
        Kind::Color,
        Kind::Layers,
        Kind::Tags,
        Kind::Slices,
        Kind::Sprite,
        Kind::Preview,
    ];

    fn name(self) -> &'static str {
        match self {
            Kind::Tools => "sprite-tools",
            Kind::Canvas => "sprite-canvas",
            Kind::Timeline => "sprite-timeline",
            Kind::Tool => "sprite-tool-options",
            Kind::Color => "sprite-color",
            Kind::Layers => "sprite-layers",
            Kind::Tags => "sprite-tags",
            Kind::Slices => "sprite-slices",
            Kind::Sprite => "sprite-sprite",
            Kind::Preview => "sprite-preview",
        }
    }

    pub fn title(self) -> String {
        match self {
            Kind::Tools => t!("Sprite.Panel.Tools").to_string(),
            Kind::Canvas => t!("Sprite.Panel.Canvas").to_string(),
            Kind::Timeline => t!("Sprite.Panel.Timeline").to_string(),
            Kind::Tool => t!("Sprite.Panel.Tool").to_string(),
            Kind::Color => t!("Sprite.Panel.Color").to_string(),
            Kind::Layers => t!("Sprite.Panel.Layers").to_string(),
            Kind::Tags => t!("Sprite.Panel.Tags").to_string(),
            Kind::Slices => t!("Sprite.Panel.Slices").to_string(),
            Kind::Sprite => t!("Sprite.Panel.Sprite").to_string(),
            Kind::Preview => t!("Sprite.Panel.Preview").to_string(),
        }
    }

    /// Where a panel opens when it is shown again.
    fn home(self) -> DockPlacement {
        match self {
            Kind::Tools => DockPlacement::Left,
            Kind::Canvas => DockPlacement::Center,
            Kind::Timeline => DockPlacement::Bottom,
            _ => DockPlacement::Right,
        }
    }
}

/// The editor a dock restore is building panels for. Set around
/// `DockArea::load`, which builds each panel through the global registry.
struct Restoring(WeakEntity<SpriteEditor>);

impl Global for Restoring {}

/// One dock panel over the shared editor.
pub struct SpritePanel {
    editor: WeakEntity<SpriteEditor>,
    kind: Kind,
    focus: FocusHandle,
    _observe: Option<Subscription>,
}

impl SpritePanel {
    pub fn new(editor: WeakEntity<SpriteEditor>, kind: Kind, cx: &mut Context<Self>) -> Self {
        // The editor notifies after every edit; the panel redraws with it.
        let observe = editor
            .upgrade()
            .map(|e| cx.observe(&e, |_, _, cx| cx.notify()));
        Self {
            editor,
            kind,
            focus: cx.focus_handle(),
            _observe: observe,
        }
    }
}

impl EventEmitter<PanelEvent> for SpritePanel {}

impl Focusable for SpritePanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for SpritePanel {
    fn panel_name(&self) -> &'static str {
        self.kind.name()
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        div().text_sm().child(self.kind.title()).into_any_element()
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        None
    }

    fn dump(&self, _cx: &App) -> PanelState {
        PanelState {
            panel_name: self.panel_name().to_string(),
            ..Default::default()
        }
    }

    fn inner_padding(&self, _cx: &App) -> bool {
        false
    }
}

impl Render for SpritePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.kind;
        match self.editor.upgrade() {
            Some(editor) => editor.update(cx, |ed, ecx| ed.panel_body(kind, window, ecx)),
            None => div().into_any_element(),
        }
    }
}

/// Teaches the dock's registry to build this editor's panels when it restores a layout.
fn register_panels(cx: &mut App) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    for kind in Kind::ALL {
        register_panel(cx, kind.name(), move |_, _, _, _, cx| {
            let editor = cx
                .try_global::<Restoring>()
                .map(|r| r.0.clone())
                .unwrap_or_else(WeakEntity::new_invalid);
            Box::new(cx.new(|cx| SpritePanel::new(editor, kind, cx)))
        });
    }
}

impl SpriteEditor {
    /// What one panel shows.
    fn panel_body(&mut self, kind: Kind, window: &mut Window, cx: &mut Cx) -> AnyElement {
        let theme = cx.theme().clone();
        let scroll = |id: &'static str, body: AnyElement| {
            div()
                .id(id)
                .size_full()
                .bg(theme.sidebar)
                .overflow_y_scroll()
                .child(body)
                .into_any_element()
        };
        match kind {
            Kind::Tools => self.tool_column(cx).into_any_element(),
            Kind::Canvas => self.canvas_panel(window, cx).into_any_element(),
            Kind::Timeline => self.render_timeline(window, cx).into_any_element(),
            Kind::Preview => self.render_preview(window, cx).into_any_element(),
            Kind::Tool => scroll("sprite-scroll-tool", self.tab_tool(cx).into_any_element()),
            Kind::Color => scroll(
                "sprite-scroll-color",
                self.tab_color(window, cx).into_any_element(),
            ),
            Kind::Layers => scroll(
                "sprite-scroll-layers",
                self.tab_layers(cx).into_any_element(),
            ),
            Kind::Tags => scroll("sprite-scroll-tags", self.tab_tags(cx).into_any_element()),
            Kind::Slices => scroll(
                "sprite-scroll-slices",
                self.tab_slices(cx).into_any_element(),
            ),
            Kind::Sprite => scroll(
                "sprite-scroll-sprite",
                self.tab_sprite(cx).into_any_element(),
            ),
        }
    }

    fn dock_area(&self, cx: &App) -> Option<Entity<DockArea>> {
        self.workspace
            .as_ref()
            .map(|w| w.read(cx).dock_area().clone())
    }

    /// Puts the default arrangement in the dock.
    pub(crate) fn reset_layout(&mut self, window: &mut Window, cx: &mut Cx) {
        let Some(area) = self.dock_area(cx) else {
            return;
        };
        let editor = cx.entity().downgrade();
        default_layout(&editor, &area, window, cx);
        cx.notify();
    }

    /// Opens `kind` where it belongs unless it is already somewhere in the dock.
    pub(crate) fn show_panel(&mut self, kind: Kind, window: &mut Window, cx: &mut Cx) {
        let Some(area) = self.dock_area(cx) else {
            return;
        };
        let mut open = Vec::new();
        leaves(&area.read(cx).dump(cx).center, &mut open);
        let state = area.read(cx).dump(cx);
        for dock in [&state.left_dock, &state.right_dock, &state.bottom_dock]
            .into_iter()
            .flatten()
        {
            leaves(dock.panel(), &mut open);
        }
        if open.iter().any(|n| n == kind.name()) {
            self.doc.status = t!("Sprite.Status.PanelOpen", panel = kind.title()).to_string();
            cx.notify();
            return;
        }
        let editor = cx.entity().downgrade();
        let panel: Arc<dyn PanelView> = Arc::new(cx.new(|cx| SpritePanel::new(editor, kind, cx)));
        area.update(cx, |area, cx| {
            area.add_panel(panel, kind.home(), None, window, cx)
        });
    }

    /// Writes the layout once it has stopped changing.
    fn schedule_layout_save(&mut self, cx: &mut Cx) {
        self.layout_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            _ = this.update(cx, |this, cx| {
                this.layout_task = None;
                if let Some(area) = this.dock_area(cx) {
                    let state = area.read(cx).dump(cx);
                    write_layout(&state);
                }
            });
        }));
    }
}

/// The panel names of the leaves under `state`.
fn leaves(state: &PanelState, out: &mut Vec<String>) {
    match state.info {
        PanelInfo::Panel(_) => out.push(state.panel_name.clone()),
        _ => state.children.iter().for_each(|c| leaves(c, out)),
    }
}

fn layout_path() -> PathBuf {
    pulsar_install_layout::appdata_dir()
        .join("configs")
        .join("sprite_editor_layout.json")
}

fn write_layout(state: &DockAreaState) {
    let path = layout_path();
    let Ok(bytes) = serde_json::to_vec_pretty(state) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = engine_fs::virtual_fs::create_dir_all(dir);
    }
    if let Err(e) = engine_fs::virtual_fs::write_file_atomically(&path, &bytes) {
        tracing::warn!(
            "sprite editor: could not save the layout to {}: {e}",
            path.display()
        );
    }
}

/// The saved arrangement, if there is one this build can restore.
fn read_layout() -> Option<DockAreaState> {
    let bytes = engine_fs::virtual_fs::read_file(&layout_path()).ok()?;
    if bytes.len() > MAX_LAYOUT_BYTES {
        return None;
    }
    let state: DockAreaState = serde_json::from_slice(&bytes).ok()?;
    let mut names = Vec::new();
    leaves(&state.center, &mut names);
    for dock in [&state.left_dock, &state.right_dock, &state.bottom_dock]
        .into_iter()
        .flatten()
    {
        leaves(dock.panel(), &mut names);
    }
    // Every leaf must be one of ours, and the saved file must hold something.
    let known = |n: &String| Kind::ALL.iter().any(|k| k.name() == n);
    (!names.is_empty() && names.iter().all(known)).then_some(state)
}

/// Tools on the left, the canvas in the middle with the timeline under it, and
/// the option panels and the preview on the right.
fn default_layout(
    editor: &WeakEntity<SpriteEditor>,
    area: &Entity<DockArea>,
    window: &mut Window,
    cx: &mut App,
) {
    let dock = area.downgrade();
    let panel = |kind: Kind, cx: &mut App| -> Arc<dyn PanelView> {
        Arc::new(cx.new(|cx| SpritePanel::new(editor.clone(), kind, cx)))
    };
    let canvas = DockItem::tabs(vec![panel(Kind::Canvas, cx)], Some(0), &dock, window, cx);
    let tools = DockItem::tabs(vec![panel(Kind::Tools, cx)], Some(0), &dock, window, cx);
    let timeline = DockItem::tabs(vec![panel(Kind::Timeline, cx)], Some(0), &dock, window, cx);
    let options = DockItem::tabs(
        vec![panel(Kind::Tool, cx), panel(Kind::Color, cx)],
        Some(0),
        &dock,
        window,
        cx,
    );
    let data = DockItem::tabs(
        vec![
            panel(Kind::Layers, cx),
            panel(Kind::Tags, cx),
            panel(Kind::Slices, cx),
            panel(Kind::Sprite, cx),
        ],
        Some(0),
        &dock,
        window,
        cx,
    );
    let preview = DockItem::tabs(vec![panel(Kind::Preview, cx)], Some(0), &dock, window, cx);
    let right = DockItem::split_with_sizes(
        Axis::Vertical,
        vec![options, data, preview],
        vec![Some(px(300.0)), None, Some(px(190.0))],
        &dock,
        window,
        cx,
    );
    area.update(cx, |area, cx| {
        area.set_center(canvas, window, cx);
        area.set_left_dock(tools, Some(px(96.0)), true, window, cx);
        area.set_right_dock(right, Some(px(300.0)), true, window, cx);
        area.set_bottom_dock(timeline, Some(px(230.0)), true, window, cx);
    });
}

/// The workspace for the editor `cx` belongs to: the saved arrangement if there
/// is one, else the default. The subscription keeps saving it as it changes.
pub fn build_workspace(
    window: &mut Window,
    cx: &mut Context<SpriteEditor>,
) -> (Entity<Workspace>, Subscription) {
    register_panels(cx);
    let editor = cx.entity().downgrade();
    let workspace = cx.new(|cx| {
        Workspace::new_with_channel(
            "sprite-editor-workspace",
            ui::dock::DockChannel(DOCK_CHANNEL),
            window,
            cx,
        )
    });
    let area = workspace.read(cx).dock_area().clone();
    let restored = read_layout().is_some_and(|state| {
        cx.set_global(Restoring(editor.clone()));
        DockArea::load(&area, state, window, cx).is_ok()
    });
    if !restored {
        default_layout(&editor, &area, window, cx);
    }
    let sub = cx.subscribe(&area, |this, _, ev: &DockEvent, cx| {
        if matches!(ev, DockEvent::LayoutChanged) {
            this.schedule_layout_save(cx);
        }
    });
    (workspace, sub)
}
