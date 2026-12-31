//! The editor entity: owns the document and the view, turns pointer and key
//! input into document calls, mirrors the document's history into the host's
//! undo service, and lays the editor out.

use crate::{
    dock::{
        self, Kind, ResetLayout, ShowCanvas, ShowColor, ShowLayers, ShowPreview, ShowSlices,
        ShowSprite, ShowTags, ShowTimeline, ShowTool, ShowTools,
    },
    gpu::Surfaces,
    timeline::Playback,
    widgets::{self, bytes, chip, color, icon_button, Cx},
};
use gpui::*;
use plugin_editor_api::{
    track_asset, undo::lock, DocumentId, EditorMenu, EditorMenuStrip, EditsAsset, History,
    OpenAssetState, Redo, SharedHistory, Undo, UndoEntry, UndoService,
};
use rust_i18n::t;
use sprite_format::{
    document::{Document, HistoryEvent, Tool, HISTORY_CAP},
    raster::Pt,
    shared::{self, SharedCache},
    view::{View, ViewOptions},
    Sprite,
};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use ui::{
    collab::{share_model, ModelShare, SharedModel},
    color_picker::{ColorPickerEvent, ColorPickerState},
    dock::{Panel, PanelEvent},
    h_flex,
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, IconName,
};
use ui_common::document_io;

actions!(
    sprite_editor,
    [
        Save,
        ExportAll,
        ImportBeside,
        CutPixels,
        CopyPixels,
        PastePixels,
        DeletePixels,
        SelectAll,
        Deselect,
        InvertSelection,
        GrowSelection,
        ShrinkSelection,
        FillSelection,
        TrimCanvas,
        RotateCw,
        RotateCcw,
        FlipCanvasH,
        FlipCanvasV,
        CropToSelection,
        FitView,
        NewLayer,
        DuplicateLayer,
        DeleteLayer,
        MergeDown,
        NewFrame,
        DuplicateFrame,
        DeleteFrame,
        ReverseFrames,
        InvertColors,
        Grayscale,
        OutlineLayer,
        TogglePlay,
    ]
);

/// What the host's Edit menu sees of one undo step.
struct Marker(String);

impl UndoEntry for Marker {
    fn label(&self) -> String {
        crate::labels::history(&self.0)
    }
}

/// The text fields, so one handler can tell which committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    LayerName,
    FrameMs,
    TagName,
    SliceName,
    CanvasW,
    CanvasH,
    ScaleW,
    ScaleH,
    GridW,
    GridH,
}

pub struct Inputs {
    pub layer_name: Entity<InputState>,
    pub frame_ms: Entity<InputState>,
    pub tag_name: Entity<InputState>,
    pub slice_name: Entity<InputState>,
    pub canvas_w: Entity<InputState>,
    pub canvas_h: Entity<InputState>,
    pub scale_w: Entity<InputState>,
    pub scale_h: Entity<InputState>,
    pub grid_w: Entity<InputState>,
    pub grid_h: Entity<InputState>,
}

pub struct SpriteEditor {
    pub focus: FocusHandle,
    pub doc: Document,
    pub view: View,
    pub opts: ViewOptions,
    host: SharedHistory<Marker>,
    pub(crate) workspace: Option<Entity<ui::workspace::Workspace>>,
    pub playback: Playback,
    pub inputs: Inputs,
    pub fg_picker: Entity<ColorPickerState>,
    pub bg_picker: Entity<ColorPickerState>,
    /// Which tag, slice and canvas-resize anchor the side panels have selected.
    pub sel_tag: Option<usize>,
    pub sel_slice: Option<usize>,
    pub anchor: sprite_format::edit::Anchor,
    /// The animation preview's scale (whole numbers).
    pub preview_zoom: u32,
    // The canvas element's place in the window, learned while painting.
    pub(crate) canvas_origin: Rc<Cell<[f32; 2]>>,
    pub(crate) canvas_size: Rc<Cell<[f32; 2]>>,
    pub(crate) fitted: bool,
    pub(crate) pan_from: Option<([f32; 2], [f32; 2])>,
    space_held: bool,
    pub(crate) hover: Option<Pt>,
    /// The tool to return to after a temporary eyedropper (alt held).
    pub status_time: Option<std::time::Instant>,
    /// The surfaces the canvas, timeline, palette and preview are drawn into.
    pub gpu: Surfaces,
    /// The timeline's scroll, zoom and pointer state.
    pub tl: crate::timeline::TimelineUi,
    /// The palette surface's place and hover.
    pub pal: crate::palette::PaletteUi,
    pub(crate) layout_task: Option<Task<()>>,
    /// False when the file could not be read: the blank sprite standing in
    /// for it must not reach others.
    pub(crate) shareable: bool,
    /// The file being read. The sprite is not shown until it is, so nothing
    /// can be drawn that reading it would replace, or saved over it.
    loading: Option<Task<()>>,
    /// Why the file could not be opened; it is never written over.
    open_error: Option<String>,
    /// Why the last save failed, until the next one.
    save_error: Option<String>,
    /// The sprite was replaced from outside the panel: the text fields show
    /// the one before.
    fields_behind: bool,
    /// What the asset tools gave is being read, to be held then.
    replacing: bool,
    texts: Arc<parking_lot::Mutex<Texts>>,
    /// The images beside the sprite being read for an import.
    importing: Option<Task<()>>,
    share: Option<ModelShare>,
    shared_cache: RefCell<SharedCache>,
    _subs: Vec<Subscription>,
}

impl SpriteEditor {
    pub fn new(doc: Document, undo: UndoService, window: &mut Window, cx: &mut Cx) -> Self {
        track_asset(cx);
        let host: SharedHistory<Marker> = Arc::new(Mutex::new(History::with_capacity(HISTORY_CAP)));
        if let Some(path) = &doc.path {
            undo.adopt(&DocumentId::for_path(path), &host);
        }
        // Replacing has no window at hand, which filling the fields needs.
        let mut subs = vec![cx.observe_in(&cx.entity(), window, |this, _, window, cx| {
            if std::mem::take(&mut this.fields_behind) {
                this.sync_inputs(window, cx);
            }
        })];

        let make = |window: &mut Window,
                    cx: &mut Cx,
                    field: Field,
                    placeholder: &str,
                    subs: &mut Vec<Subscription>| {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.to_owned()));
            subs.push(cx.subscribe_in(
                &input,
                window,
                move |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.commit_field(field, window, cx);
                    }
                },
            ));
            input
        };
        let inputs = Inputs {
            layer_name: make(
                window,
                cx,
                Field::LayerName,
                t!("Sprite.Placeholder.LayerName").as_ref(),
                &mut subs,
            ),
            frame_ms: make(window, cx, Field::FrameMs, "ms", &mut subs),
            tag_name: make(
                window,
                cx,
                Field::TagName,
                t!("Sprite.Placeholder.TagName").as_ref(),
                &mut subs,
            ),
            slice_name: make(
                window,
                cx,
                Field::SliceName,
                t!("Sprite.Placeholder.SliceName").as_ref(),
                &mut subs,
            ),
            canvas_w: make(
                window,
                cx,
                Field::CanvasW,
                t!("Sprite.Field.Width").as_ref(),
                &mut subs,
            ),
            canvas_h: make(
                window,
                cx,
                Field::CanvasH,
                t!("Sprite.Field.Height").as_ref(),
                &mut subs,
            ),
            scale_w: make(
                window,
                cx,
                Field::ScaleW,
                t!("Sprite.Field.Width").as_ref(),
                &mut subs,
            ),
            scale_h: make(
                window,
                cx,
                Field::ScaleH,
                t!("Sprite.Field.Height").as_ref(),
                &mut subs,
            ),
            grid_w: make(
                window,
                cx,
                Field::GridW,
                t!("Sprite.Placeholder.GridW").as_ref(),
                &mut subs,
            ),
            grid_h: make(
                window,
                cx,
                Field::GridH,
                t!("Sprite.Placeholder.GridH").as_ref(),
                &mut subs,
            ),
        };

        let fg_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color(doc.fg)));
        let bg_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color(doc.bg)));
        subs.push(
            cx.subscribe(&fg_picker, |this, _, ev: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(c)) = ev {
                    this.doc.fg = bytes(*c);
                    this.doc.touch();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&bg_picker, |this, _, ev: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(c)) = ev {
                    this.doc.bg = bytes(*c);
                    this.doc.touch();
                    cx.notify();
                }
            }),
        );

        let mut me = Self {
            focus: cx.focus_handle(),
            doc,
            view: View::default(),
            opts: ViewOptions::default(),
            host,
            workspace: None,
            playback: Playback::default(),
            inputs,
            fg_picker,
            bg_picker,
            sel_tag: None,
            sel_slice: None,
            anchor: sprite_format::edit::Anchor::Centre,
            preview_zoom: 2,
            canvas_origin: Rc::new(Cell::new([0.0, 0.0])),
            canvas_size: Rc::new(Cell::new([0.0, 0.0])),
            fitted: false,
            pan_from: None,
            space_held: false,
            hover: None,
            status_time: None,
            gpu: Surfaces::default(),
            tl: Default::default(),
            pal: Default::default(),
            layout_task: None,
            shareable: true,
            loading: None,
            open_error: None,
            save_error: None,
            fields_behind: false,
            replacing: false,
            texts: Arc::default(),
            importing: None,
            share: Some(share_model(SHARED_FIELDS, window, cx)),
            shared_cache: Default::default(),
            _subs: subs,
        };
        me.sync_inputs(window, cx);
        me
    }

    /// An editor on the file at `path`, which is read off the UI thread.
    pub fn open(path: PathBuf, undo: UndoService, window: &mut Window, cx: &mut Cx) -> Self {
        // Stands in until the file is read; it is not shown.
        let blank = Document::from_file(Some(&path), None)
            .expect("a blank 32x32 sprite can always be made");
        let mut editor = Self::new(blank, undo, window, cx);
        editor.shareable = false;
        editor.loading = Some(document_io::read_in(
            window,
            cx,
            &path,
            read_sprite,
            Self::loaded,
        ));
        editor
    }

    /// Show what the file holds.
    fn loaded(&mut self, read: Result<(Document, bool), String>, window: &mut Window, cx: &mut Cx) {
        self.loading = None;
        match read {
            Ok((doc, readable)) => {
                self.doc = doc;
                // A file that is not there yet must not reach others.
                self.shareable = readable;
                self.fitted = false;
                self.sync_inputs(window, cx);
            }
            Err(message) => {
                self.open_error = Some(
                    t!(
                        "Sprite.Error.Open",
                        path = format!("{:?}", self.doc.path.as_deref().unwrap_or(Path::new(""))),
                        error = message
                    )
                    .to_string(),
                );
            }
        }
        cx.notify();
    }

    /// Whether the sprite shown is the file's.
    fn ready(&self) -> bool {
        self.loading.is_none() && self.open_error.is_none()
    }

    // ── document access ─────────────────────────────────────────────────────

    /// Runs a document edit, mirrors its history and redraws.
    pub fn act(&mut self, cx: &mut Cx, f: impl FnOnce(&mut Document)) {
        f(&mut self.doc);
        self.after(cx);
    }

    /// Like [`Self::act`], then refreshes the text fields from the document.
    pub fn act_w(&mut self, window: &mut Window, cx: &mut Cx, f: impl FnOnce(&mut Document)) {
        f(&mut self.doc);
        self.sync_inputs(window, cx);
        self.after(cx);
    }

    /// Mirrors what the document's history did into the host's, and redraws.
    pub fn after(&mut self, cx: &mut Cx) {
        for ev in self.doc.take_history_events() {
            let mut h = lock(&self.host);
            match ev {
                HistoryEvent::Push(label) => {
                    h.push(Marker(label));
                    h.seal();
                }
                HistoryEvent::Undo(_) => {
                    h.undo(|_| true);
                }
                HistoryEvent::Redo(_) => {
                    h.redo(|_| true);
                }
                HistoryEvent::Saved => h.mark_saved(),
                HistoryEvent::Forgot(count) => h.forget_oldest(count),
            }
        }
        cx.notify();
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Cx) {
        self.act_w(window, cx, |d| d.undo());
    }

    pub fn redo(&mut self, window: &mut Window, cx: &mut Cx) {
        self.act_w(window, cx, |d| d.redo());
    }

    /// Encode and write the sprite and its sheet, off the UI thread. It stays
    /// unsaved until its file has it.
    pub fn save(&mut self, cx: &mut Cx) {
        if !self.ready() {
            return;
        }
        self.save_error = None;
        let Some(path) = self.doc.path.clone() else {
            let why = "this sprite has no file".to_owned();
            self.save_error = Some(why.clone());
            self.doc.status = why;
            self.after(cx);
            return;
        };
        // Both share their pixels with the sprite that is drawn on.
        let written = self.doc.sprite.clone();
        let sprite = written.clone();
        let text = self.texts.lock().of(&sprite).and_then(Result::ok);
        // Why there is no new sheet, from the thread that writes.
        let no_sheet = Arc::new(parking_lot::Mutex::new(None));
        let told = no_sheet.clone();
        document_io::write(
            cx,
            path,
            move |path| {
                *told.lock() = write_sprite(path, &sprite, text)?;
                Ok(())
            },
            move |this, result, cx| {
                match result {
                    // What was drawn meanwhile is not in the file.
                    Ok(()) if this.doc.sprite == written => this.doc.mark_saved(),
                    Ok(()) => this.doc.mark_unsaved(),
                    Err(e) => {
                        this.save_error = Some(e.clone());
                        this.doc.status = e;
                    }
                }
                if let Some(error) = no_sheet.lock().take() {
                    this.doc.status =
                        t!("Sprite.Status.SavedWithoutSheet", error = error).to_string();
                }
                this.after(cx);
            },
        );
    }

    pub fn export_all(&mut self, cx: &mut Cx) {
        if !self.ready() {
            return;
        }
        let tag = self.sel_tag;
        let files = match self.doc.export_files(tag) {
            Ok(files) => files,
            Err(e) => {
                self.doc.status = e;
                self.after(cx);
                return;
            }
        };
        let Some(path) = self.doc.path.clone() else {
            return;
        };
        document_io::write(
            cx,
            path.with_extension("png"),
            move |_| write_files(files),
            |this, result, cx| {
                this.doc.status = match result {
                    Ok(()) => t!("Sprite.Status.Exported").to_string(),
                    Err(e) => e,
                };
                this.after(cx);
            },
        );
    }

    /// Replaces the sprite with `<name>.import.png` / `.gif` (a sheet is split by the grid size).
    /// It is one undo step, so what was drawn while the image was read is
    /// still there to undo to.
    pub fn import_beside(&mut self, window: &mut Window, cx: &mut Cx) {
        if !self.ready() {
            return;
        }
        let Some(path) = self.doc.path.clone() else {
            return;
        };
        let grid = self.doc.sprite.grid;
        let size = (self.doc.sprite.width, self.doc.sprite.height);
        self.importing = Some(document_io::read_in(
            window,
            cx,
            &path,
            move |path| {
                let try_read = |ext: &str| {
                    engine_fs::virtual_fs::read_file(&path.with_extension(format!("import.{ext}")))
                        .ok()
                };
                if let Some(b) = try_read("gif") {
                    Some(sprite_format::io::import_gif(&b).map_err(|e| e.to_string()))
                } else if let Some(b) = try_read("png") {
                    let sheet = grid.w > 0 && grid.h > 0 && (grid.w, grid.h) != size;
                    Some(
                        if sheet {
                            sprite_format::io::import_sheet(&b, grid.w, grid.h)
                        } else {
                            sprite_format::io::import_image(&b)
                        }
                        .map_err(|e| e.to_string()),
                    )
                } else {
                    None
                }
            },
            move |this, imported, window, cx| {
                match imported {
                    Some(Ok(s)) => {
                        // A stroke still held ends before the sprite is replaced.
                        if this.doc.is_stroking() {
                            this.doc.end();
                        }
                        this.act_w(window, cx, |d| {
                            d.structural("Import", |sp| {
                                *sp = s;
                                Ok(())
                            });
                        });
                        this.fitted = false;
                        return;
                    }
                    Some(Err(e)) => this.doc.status = e,
                    None => {
                        let name = this
                            .doc
                            .path
                            .as_ref()
                            .and_then(|p| {
                                p.with_extension("import.png")
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                            })
                            .unwrap_or_default();
                        this.doc.status = t!("Sprite.Status.PutImage", name = name).to_string();
                    }
                }
                this.after(cx);
            },
        ));
    }

    // ── the text fields ─────────────────────────────────────────────────────

    /// Each text field with the document's value for it.
    fn field_values(&self) -> [(Entity<InputState>, String); 10] {
        let s = &self.doc.sprite;
        let layer = s
            .layers
            .get(self.doc.layer)
            .map(|l| l.name.clone())
            .unwrap_or_default();
        let ms = s
            .frames
            .get(self.doc.frame)
            .map(|f| f.duration_ms.to_string())
            .unwrap_or_default();
        let tag = self
            .sel_tag
            .and_then(|i| s.tags.get(i))
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let slice = self
            .sel_slice
            .and_then(|i| s.slices.get(i))
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let (w, h, g) = (s.width.to_string(), s.height.to_string(), s.grid);
        let i = &self.inputs;
        [
            (i.layer_name.clone(), layer),
            (i.frame_ms.clone(), ms),
            (i.tag_name.clone(), tag),
            (i.slice_name.clone(), slice),
            (i.canvas_w.clone(), w.clone()),
            (i.canvas_h.clone(), h.clone()),
            (i.scale_w.clone(), w),
            (i.scale_h.clone(), h),
            (i.grid_w.clone(), g.w.to_string()),
            (i.grid_h.clone(), g.h.to_string()),
        ]
    }

    /// Shows others' carets in the fields that edit the document directly.
    fn bind_carets(&self, window: &mut Window, cx: &mut Cx) {
        let Some(share) = &self.share else { return };
        let i = &self.inputs;
        let layer = format!("layers/@{}/name", self.doc.layer);
        share.caret(&i.layer_name, &layer, window, cx);
        let frame = format!("frames/@{}/duration_ms", self.doc.frame);
        share.caret(&i.frame_ms, &frame, window, cx);
        if let Some(tag) = self.sel_tag {
            share.caret(&i.tag_name, &format!("tags/@{tag}/name"), window, cx);
        }
        if let Some(slice) = self.sel_slice {
            share.caret(&i.slice_name, &format!("slices/@{slice}/name"), window, cx);
        }
        share.caret(&i.grid_w, "grid/w", window, cx);
        share.caret(&i.grid_h, "grid/h", window, cx);
    }

    /// Shows the document's current values in the fields.
    pub fn sync_inputs(&mut self, window: &mut Window, cx: &mut Cx) {
        for (input, text) in self.field_values() {
            input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
        // The color pickers follow the colors the document changed (eyedropper, swatches).
        let (fg, bg) = (color(self.doc.fg), color(self.doc.bg));
        self.fg_picker.update(cx, |p, cx| {
            if p.value() != Some(fg) {
                p.set_value(fg, window, cx);
            }
        });
        self.bg_picker.update(cx, |p, cx| {
            if p.value() != Some(bg) {
                p.set_value(bg, window, cx);
            }
        });
    }

    fn text(&self, input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_owned()
    }

    fn number(&self, input: &Entity<InputState>, cx: &App) -> Option<u32> {
        self.text(input, cx).parse().ok()
    }

    fn commit_field(&mut self, field: Field, window: &mut Window, cx: &mut Cx) {
        let (layer, frame) = (self.doc.layer, self.doc.frame);
        match field {
            Field::LayerName => {
                let name = self.text(&self.inputs.layer_name, cx);
                if !name.is_empty() && self.doc.sprite.layers[layer].name != name {
                    self.act(cx, |d| {
                        d.structural("Rename layer", |s| {
                            s.layers[layer].name = name;
                            Ok(())
                        });
                    });
                }
            }
            Field::FrameMs => {
                if let Some(ms) = self.number(&self.inputs.frame_ms, cx) {
                    let ms = ms.clamp(10, 60_000);
                    if self.doc.sprite.frames[frame].duration_ms != ms {
                        self.act(cx, |d| {
                            d.structural("Frame duration", |s| {
                                s.frames[frame].duration_ms = ms;
                                Ok(())
                            });
                        });
                    }
                }
            }
            Field::TagName => {
                let name = self.text(&self.inputs.tag_name, cx);
                if let (Some(i), false) = (self.sel_tag, name.is_empty()) {
                    self.act(cx, |d| {
                        d.structural("Rename tag", |s| {
                            if let Some(t) = s.tags.get_mut(i) {
                                t.name = name;
                            }
                            Ok(())
                        });
                    });
                }
            }
            Field::SliceName => {
                let name = self.text(&self.inputs.slice_name, cx);
                if let (Some(i), false) = (self.sel_slice, name.is_empty()) {
                    self.act(cx, |d| {
                        d.structural("Rename slice", |s| {
                            if let Some(t) = s.slices.get_mut(i) {
                                t.name = name;
                            }
                            Ok(())
                        });
                    });
                }
            }
            Field::GridW | Field::GridH => {
                if let (Some(w), Some(h)) = (
                    self.number(&self.inputs.grid_w, cx),
                    self.number(&self.inputs.grid_h, cx),
                ) {
                    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
                    if (self.doc.sprite.grid.w, self.doc.sprite.grid.h) != (w, h) {
                        self.act(cx, |d| {
                            d.structural("Grid size", |s| {
                                s.grid.w = w;
                                s.grid.h = h;
                                Ok(())
                            });
                        });
                    }
                }
            }
            // The canvas and scale fields are read when their Apply buttons are pressed.
            Field::CanvasW | Field::CanvasH | Field::ScaleW | Field::ScaleH => {}
        }
        let _ = window;
    }

    /// The width and height typed into a pair of fields.
    pub fn size_fields(
        &self,
        w: &Entity<InputState>,
        h: &Entity<InputState>,
        cx: &App,
    ) -> Option<(u32, u32)> {
        Some((self.number(w, cx)?, self.number(h, cx)?))
    }

    // ── the canvas ──────────────────────────────────────────────────────────

    pub(crate) fn device_scale(window: &Window) -> f32 {
        window.scale_factor().max(1.0)
    }

    /// The pointer position in the viewport image's device pixels.
    pub(crate) fn to_device(&self, p: Point<Pixels>, scale: f32) -> [f32; 2] {
        let o = self.canvas_origin.get();
        [
            (f32::from(p.x) - o[0]) * scale,
            (f32::from(p.y) - o[1]) * scale,
        ]
    }

    fn on_canvas_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Cx) {
        window.focus(&self.focus, cx);
        let scale = Self::device_scale(window);
        let dev = self.to_device(ev.position, scale);
        let panning = ev.button == MouseButton::Middle
            || ev.button == MouseButton::Right
            || self.space_held
            || (ev.button == MouseButton::Left && self.doc.tool == Tool::Pan);
        if panning {
            self.pan_from = Some((dev, self.view.pan));
            return;
        }
        if ev.button == MouseButton::Left {
            self.playback.stop();
            let p = self.view.to_canvas(dev);
            self.doc.begin(p, ev.modifiers.alt);
            self.after(cx);
        }
    }

    fn on_canvas_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Cx) {
        let scale = Self::device_scale(window);
        let dev = self.to_device(ev.position, scale);
        if let Some((from, pan0)) = self.pan_from {
            self.view.pan = [pan0[0] + dev[0] - from[0], pan0[1] + dev[1] - from[1]];
            cx.notify();
            return;
        }
        let p = self.view.to_canvas(dev);
        let changed = self.hover != Some(p);
        self.hover = Some(p);
        if ev.pressed_button == Some(MouseButton::Left) && self.doc.is_stroking() {
            self.doc.drag(p);
            self.after(cx);
        } else if changed {
            cx.notify();
        }
    }

    fn on_canvas_up(&mut self, window: &mut Window, cx: &mut Cx) {
        if self.pan_from.take().is_some() {
            cx.notify();
            return;
        }
        if self.doc.is_stroking() {
            self.doc.end();
            self.sync_inputs(window, cx);
            self.after(cx);
        }
    }

    fn on_wheel(&mut self, ev: &ScrollWheelEvent, window: &mut Window, cx: &mut Cx) {
        let scale = Self::device_scale(window);
        let dev = self.to_device(ev.position, scale);
        let dy: f32 = match ev.delta {
            ScrollDelta::Pixels(p) => p.y.into(),
            ScrollDelta::Lines(l) => l.y * 32.0,
        };
        if dy == 0.0 {
            return;
        }
        if ev.modifiers.shift {
            self.view.pan[0] += dy * scale;
        } else {
            self.view.step_at(dev, dy > 0.0);
        }
        cx.notify();
    }

    pub fn fit(&mut self, window: &Window) {
        let size = self.canvas_size.get();
        let scale = Self::device_scale(window);
        if size[0] > 0.0 && size[1] > 0.0 {
            self.view.fit(
                size[0] * scale,
                size[1] * scale,
                self.doc.sprite.width,
                self.doc.sprite.height,
            );
            self.fitted = true;
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Cx) {
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let command = k.modifiers.control || k.modifiers.platform;
        if key == "space" {
            self.space_held = true;
            return;
        }
        if command {
            match key {
                "s" => self.save(cx),
                "a" => self.act(cx, |d| d.select_all()),
                "d" => self.act(cx, |d| d.deselect()),
                "c" => self.act(cx, |d| d.copy()),
                "x" => self.act(cx, |d| d.cut()),
                "v" => self.act(cx, |d| d.paste()),
                "0" => {
                    self.fit(window);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        match key {
            "delete" | "backspace" => self.act(cx, |d| d.clear_selection_pixels()),
            "[" => self.act(cx, |d| {
                d.settings.brush_size = d.settings.brush_size.saturating_sub(1).max(1)
            }),
            "]" => self.act(cx, |d| {
                d.settings.brush_size = (d.settings.brush_size + 1).min(64)
            }),
            "x" => self.act(cx, |d| std::mem::swap(&mut d.fg, &mut d.bg)),
            "," | "left" => self.step_frame(-1, window, cx),
            "." | "right" => self.step_frame(1, window, cx),
            "enter" => self.toggle_play(cx),
            "+" | "=" => {
                let c = self.canvas_centre(window);
                self.view.step_at(c, true);
                cx.notify();
            }
            "-" => {
                let c = self.canvas_centre(window);
                self.view.step_at(c, false);
                cx.notify();
            }
            "escape" => self.act(cx, |d| d.deselect()),
            other => {
                if let Some(t) = Tool::ALL.iter().find(|t| t.key() == Some(other)) {
                    let t = *t;
                    self.act(cx, |d| d.tool = t);
                }
            }
        }
    }

    fn canvas_centre(&self, window: &Window) -> [f32; 2] {
        let s = Self::device_scale(window);
        let size = self.canvas_size.get();
        [size[0] * s / 2.0, size[1] * s / 2.0]
    }

    pub fn step_frame(&mut self, delta: isize, window: &mut Window, cx: &mut Cx) {
        let n = self.doc.sprite.frames.len() as isize;
        let f = (self.doc.frame as isize + delta).rem_euclid(n) as usize;
        self.playback.stop();
        self.act_w(window, cx, |d| {
            d.frame = f;
            d.touch();
        });
    }

    pub fn toggle_play(&mut self, cx: &mut Cx) {
        if self.playback.playing {
            self.playback.stop();
        } else {
            self.playback.start(self.doc.frame);
        }
        cx.notify();
    }
}

/// The sprite in the file at `path`, and whether there was a file. Blocks: not
/// for the UI thread.
fn read_sprite(path: &Path) -> Result<(Document, bool), String> {
    let bytes = match engine_fs::virtual_fs::read_file(path) {
        Ok(bytes) => Some(bytes),
        // Only a file that is not there is a new sprite. One that could not be
        // read must not be replaced by a blank one.
        Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => None,
        Err(error) => return Err(format!("{error:#}")),
    };
    Document::from_file(Some(path), bytes.as_deref()).map(|doc| (doc, bytes.is_some()))
}

/// Write `sprite` to `path`, with its `text` if that is at hand, and then its
/// sheet. It encodes every cel and frame. Blocks: not for the UI thread.
///
/// The sprite is written whatever becomes of the sheet, so that nobody loses
/// what they drew. `Ok` says why the sheet was not written, if it was not.
fn write_sprite(
    path: &Path,
    sprite: &Sprite,
    text: Option<String>,
) -> Result<Option<String>, String> {
    let text = match text {
        Some(text) => text,
        None => crate::assistant::text_of(sprite)?,
    };
    write_files(vec![(path.to_path_buf(), text.into_bytes())])?;
    let sheet = sprite_format::io::export_sheet(sprite).map_err(|error| error.to_string());
    let written = sheet.and_then(|(png, _)| write_files(vec![(Document::sheet_path(path), png)]));
    Ok(written.err())
}

/// Write every file, stopping at the first that fails. Blocks: not for the UI
/// thread.
fn write_files(files: Vec<(PathBuf, Vec<u8>)>) -> Result<(), String> {
    for (path, data) in files {
        engine_fs::virtual_fs::write_file_atomically(&path, &data).map_err(|e| {
            t!(
                "Sprite.Status.CouldNotWrite",
                path = path.display(),
                error = e
            )
            .to_string()
        })?;
    }
    Ok(())
}

/// The most pixels of cels that are encoded while the UI thread waits.
const QUICK_PIXELS: usize = 512 * 512;

/// The file's text of a sprite, for the asset tools: making it encodes every
/// cel.
#[derive(Default)]
struct Texts {
    /// The last one made, and the sprite it is of.
    made: Option<(Sprite, Result<String, String>)>,
    /// The sprite whose text is being made in the background.
    making: Option<Sprite>,
}

impl Texts {
    /// The text of `sprite`, if it is the one made last. Cels are compared by
    /// their buffers first, so this is quick.
    fn of(&self, sprite: &Sprite) -> Option<Result<String, String>> {
        let (of, text) = self.made.as_ref()?;
        (of == sprite).then(|| text.clone())
    }
}

/// How the asset tools read and replace an open sprite. The pixels of a large
/// one are encoded and decoded off the UI thread.
impl EditsAsset for SpriteEditor {
    fn asset_path(&self) -> Option<&Path> {
        self.doc.path.as_deref()
    }

    fn asset_state(&self, cx: &App) -> OpenAssetState {
        if self.loading.is_some() {
            return OpenAssetState::Reading;
        }
        if let Some(why) = &self.open_error {
            return OpenAssetState::Unreadable(why.clone());
        }
        match self.text_or_make(cx) {
            None => OpenAssetState::Reading,
            Some(Err(why)) => OpenAssetState::Unreadable(why),
            Some(Ok(text)) => OpenAssetState::Ready {
                text,
                saved: !self.doc.is_dirty() && !self.doc.is_stroking() && !self.replacing,
                save_failed: self.save_error.clone(),
            },
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Cx) -> Result<(), String> {
        if !self.ready() {
            return Err("its editor has not read it".to_owned());
        }
        if self.replacing {
            return Err("its editor is still taking other contents".to_owned());
        }
        self.replacing = true;
        self.save_error = None;
        let text = text.to_owned();
        let read = cx
            .background_executor()
            .spawn(async move { crate::assistant::sprite_of(&text).map(|sprite| (sprite, text)) });
        // Held until then: closing the tab does not lose it.
        let view = cx.entity();
        cx.spawn(async move |_, cx| {
            let read = read.await;
            view.update(cx, |view, cx| view.replaced(read, cx));
        })
        .detach();
        Ok(())
    }
}

impl SpriteEditor {
    /// The file's text of the sprite as it is now. `None` while that of a large
    /// one is being made, which this starts.
    fn text_or_make(&self, cx: &App) -> Option<Result<String, String>> {
        let sprite = &self.doc.sprite;
        let mut texts = self.texts.lock();
        if let Some(text) = texts.of(sprite) {
            return Some(text);
        }
        let cels = sprite.layers.iter().flat_map(|layer| &layer.cels);
        let pixels = cels
            .flatten()
            .map(|cel| cel.pixels.len() / 4)
            .sum::<usize>();
        if pixels <= QUICK_PIXELS {
            let text = crate::assistant::text_of(sprite);
            texts.made = Some((sprite.clone(), text.clone()));
            return Some(text);
        }
        if texts.making.as_ref() == Some(sprite) {
            return None;
        }
        texts.making = Some(sprite.clone());
        let (texts, sprite) = (self.texts.clone(), sprite.clone());
        cx.background_executor()
            .spawn(async move {
                let text = crate::assistant::text_of(&sprite);
                let mut texts = texts.lock();
                // Unless it was drawn on and asked for again meanwhile.
                if texts.making.as_ref() == Some(&sprite) {
                    texts.making = None;
                    texts.made = Some((sprite, text));
                }
            })
            .detach();
        None
    }

    /// Hold the sprite that was read of the asset tools' text, as one undo step,
    /// and save it. What was drawn while it was read is still there to undo to.
    fn replaced(&mut self, read: Result<(Sprite, String), String>, cx: &mut Cx) {
        self.replacing = false;
        let (sprite, text) = match read {
            Ok(read) => read,
            // It was read when it was checked. Were it not, the tools have to
            // hear that their text is not in the file.
            Err(why) => {
                self.save_error = Some(why.clone());
                self.doc.mark_unsaved();
                self.doc.status = why;
                return self.after(cx);
            }
        };
        // A stroke still held ends before the sprite is replaced.
        if self.doc.is_stroking() {
            self.doc.end();
        }
        let size = (self.doc.sprite.width, self.doc.sprite.height);
        if (sprite.width, sprite.height) != size {
            self.refit();
        }
        self.fields_behind = true;
        self.act(cx, |doc| {
            doc.structural("Replace sprite", |held| {
                *held = sprite;
                Ok(())
            });
        });
        // It is the text of the sprite held now: neither the save nor the next
        // look has to make it again.
        self.texts.lock().made = Some((self.doc.sprite.clone(), Ok(text)));
        self.save(cx);
    }
}

/// What of a sprite replicates: what the file holds.
const SHARED_FIELDS: &[&str] = &[
    "width",
    "height",
    "layers/**",
    "frames/**",
    "tags/**",
    "slices/**",
    "palette/**",
    "pivot",
    "pixels_per_unit",
    "grid/**",
    "background",
];

impl SharedModel for SpriteEditor {
    fn shared_file(&self, _cx: &App) -> Option<std::path::PathBuf> {
        self.doc.path.clone().filter(|_| self.shareable)
    }

    fn shared_snapshot(&self, _cx: &App) -> Option<serde_json::Value> {
        if !self.shareable {
            return None;
        }
        shared::to_shared(&self.doc.sprite, &mut self.shared_cache.borrow_mut())
    }

    fn shared_apply(&mut self, model: serde_json::Value, window: &mut Window, cx: &mut Cx) {
        let sprite = match shared::from_shared(&model, &mut self.shared_cache.borrow_mut()) {
            Ok(sprite) => sprite,
            Err(e) => {
                tracing::warn!("sprite: couldn't take a shared change: {e}");
                return;
            }
        };
        let size = (self.doc.sprite.width, self.doc.sprite.height);
        let before = self.field_values();
        let tag = self
            .sel_tag
            .and_then(|i| self.doc.sprite.tags.get(i))
            .map(|t| t.id);
        let slice = self
            .sel_slice
            .and_then(|i| self.doc.sprite.slices.get(i))
            .map(|s| s.id);
        self.doc.apply_shared(sprite);
        {
            // The host's history follows the steps the document kept.
            let mut history = lock(&self.host);
            history.clear();
            for label in self.doc.undo_labels() {
                history.push(Marker(label.to_owned()));
                history.seal();
            }
        }
        let s = &self.doc.sprite;
        self.sel_tag = s.tags.iter().position(|t| Some(t.id) == tag);
        self.sel_slice = s.slices.iter().position(|x| Some(x.id) == slice);
        if (s.width, s.height) != size {
            self.fitted = false;
        }
        // Only what changed, so that text being typed elsewhere stays.
        for ((input, text), (_, old)) in self.field_values().into_iter().zip(before) {
            if text != old {
                input.update(cx, |i, cx| i.set_value_silent(text, window, cx));
            }
        }
        cx.notify();
    }
}

impl Panel for SpriteEditor {
    fn panel_name(&self) -> &'static str {
        "sprite_editor"
    }

    fn tab_name(&self, _cx: &App) -> Option<SharedString> {
        self.doc
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| SharedString::from(n.to_string_lossy().into_owned()))
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::EditPencil)
    }

    fn tab_unsaved(&self, _cx: &App) -> bool {
        self.doc.is_dirty()
    }

    fn panel_file_path(&self, _cx: &App) -> Option<std::path::PathBuf> {
        self.doc.path.clone()
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        let name = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| t!("Sprite.Panel.Sprite").to_string());
        format!("{}{}", name, if self.doc.is_dirty() { " *" } else { "" }).into_any_element()
    }
}

impl EventEmitter<PanelEvent> for SpriteEditor {}

impl Focusable for SpriteEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SpriteEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        if self.loading.is_some() {
            return document_io::loading_view(cx);
        }
        if let Some(error) = &self.open_error {
            return div()
                .size_full()
                .p_4()
                .track_focus(&self.focus)
                .bg(cx.theme().background)
                .text_color(cx.theme().danger)
                .child(error.clone())
                .into_any_element();
        }
        // Playback advances the shown frame; the next frame is requested while it runs.
        if self.playback.playing {
            if self.playback.advance(&mut self.doc, self.sel_tag) {
                window.request_animation_frame();
            }
            self.doc.touch();
            self.tl_reveal();
        }
        let theme = cx.theme().clone();
        self.bind_carets(window, cx);

        let edit_menu = EditorMenu::new(t!("Sprite.Menu.Edit").to_string())
            .undo_redo(
                t!("Sprite.Menu.Undo").to_string(),
                t!("Sprite.Menu.Redo").to_string(),
                Some(self.host.clone() as _),
            )
            .separator()
            .action(t!("Sprite.Menu.CutPixels").to_string(), CutPixels)
            .action(t!("Sprite.Menu.CopyPixels").to_string(), CopyPixels)
            .action(t!("Sprite.History.Paste").to_string(), PastePixels)
            .action(t!("Sprite.History.Delete").to_string(), DeletePixels)
            .separator()
            .action(t!("Sprite.Menu.SelectAll").to_string(), SelectAll)
            .action(t!("Sprite.Menu.Deselect").to_string(), Deselect)
            .action(
                t!("Sprite.Menu.InvertSelection").to_string(),
                InvertSelection,
            )
            .action(t!("Sprite.Menu.GrowSelection").to_string(), GrowSelection)
            .action(
                t!("Sprite.Menu.ShrinkSelection").to_string(),
                ShrinkSelection,
            )
            .action(
                t!("Sprite.History.FillSelection").to_string(),
                FillSelection,
            );
        let file_menu = EditorMenu::new(t!("Sprite.Menu.File").to_string())
            .action(t!("Sprite.Menu.Save").to_string(), Save)
            .separator()
            .action(t!("Sprite.Menu.ExportAll").to_string(), ExportAll)
            .action(t!("Sprite.Menu.ImportBeside").to_string(), ImportBeside);
        let sprite_menu = EditorMenu::new(t!("Sprite.Panel.Sprite").to_string())
            .action(t!("Sprite.Menu.TrimCanvas").to_string(), TrimCanvas)
            .action(
                t!("Sprite.Menu.CropToSelection").to_string(),
                CropToSelection,
            )
            .separator()
            .action(t!("Sprite.Menu.RotateCw").to_string(), RotateCw)
            .action(t!("Sprite.Menu.RotateCcw").to_string(), RotateCcw)
            .action(t!("Sprite.Menu.FlipCanvasH").to_string(), FlipCanvasH)
            .action(t!("Sprite.Menu.FlipCanvasV").to_string(), FlipCanvasV)
            .separator()
            .action(t!("Sprite.Menu.FitView").to_string(), FitView);
        let layer_menu = EditorMenu::new(t!("Sprite.Menu.Layer").to_string())
            .action(t!("Sprite.History.NewLayer").to_string(), NewLayer)
            .action(
                t!("Sprite.History.DuplicateLayer").to_string(),
                DuplicateLayer,
            )
            .action(t!("Sprite.History.DeleteLayer").to_string(), DeleteLayer)
            .action(t!("Sprite.History.MergeDown").to_string(), MergeDown)
            .separator()
            .action(t!("Sprite.Menu.InvertColors").to_string(), InvertColors)
            .action(t!("Sprite.Menu.Grayscale").to_string(), Grayscale)
            .action(t!("Sprite.History.Outline").to_string(), OutlineLayer);
        let frame_menu = EditorMenu::new(t!("Sprite.Menu.Frame").to_string())
            .action(t!("Sprite.History.NewFrame").to_string(), NewFrame)
            .action(
                t!("Sprite.History.DuplicateFrame").to_string(),
                DuplicateFrame,
            )
            .action(t!("Sprite.History.DeleteFrame").to_string(), DeleteFrame)
            .action(t!("Sprite.Menu.ReverseFrames").to_string(), ReverseFrames)
            .separator()
            .action(t!("Sprite.Menu.TogglePlay").to_string(), TogglePlay);

        let view_menu = EditorMenu::new(t!("Sprite.Menu.View").to_string())
            .action(t!("Sprite.Menu.ShowTools").to_string(), ShowTools)
            .action(t!("Sprite.Menu.ShowCanvas").to_string(), ShowCanvas)
            .action(t!("Sprite.Menu.ShowTimeline").to_string(), ShowTimeline)
            .action(t!("Sprite.Menu.ShowTool").to_string(), ShowTool)
            .action(t!("Sprite.Menu.ShowColor").to_string(), ShowColor)
            .action(t!("Sprite.Menu.ShowLayers").to_string(), ShowLayers)
            .action(t!("Sprite.Menu.ShowTags").to_string(), ShowTags)
            .action(t!("Sprite.Menu.ShowSlices").to_string(), ShowSlices)
            .action(t!("Sprite.Menu.ShowSprite").to_string(), ShowSprite)
            .action(t!("Sprite.Menu.ShowPreview").to_string(), ShowPreview)
            .separator()
            .action(t!("Sprite.Menu.ResetLayout").to_string(), ResetLayout)
            .separator()
            .action(t!("Sprite.Menu.FitView").to_string(), FitView);

        let doc = &self.doc;
        let status = format!(
            "{}x{}   {}   {}{}{}",
            doc.sprite.width,
            doc.sprite.height,
            t!(
                "Sprite.Status.Zoom",
                percent = (self.view.zoom * 100.0 / Self::device_scale(window)).round()
            ),
            self.hover
                .map(|p| format!("x {} y {}   ", p.0, p.1))
                .unwrap_or_default(),
            doc.selection
                .as_ref()
                .and_then(|m| m.bounds())
                .map(|b| format!(
                    "{}   ",
                    t!("Sprite.Status.Selection", width = b[2], height = b[3])
                ))
                .unwrap_or_default(),
            doc.status,
        );

        let top_bar = h_flex()
            .w_full()
            .h(px(36.0))
            .px_2()
            .gap_1()
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                EditorMenuStrip::new("sprite-editor-menus")
                    .menu(file_menu)
                    .menu(edit_menu)
                    .menu(sprite_menu)
                    .menu(layer_menu)
                    .menu(frame_menu)
                    .menu(view_menu)
                    .action_context(self.focus.clone()),
            )
            .child(div().w(px(1.0)).h(px(20.0)).bg(theme.border))
            .child(icon_button(
                "save",
                IconName::FloppyDisk,
                t!("Sprite.Button.SaveShortcut").as_ref(),
                false,
                cx,
                |this, _, cx| this.save(cx),
            ))
            .child(icon_button(
                "undo",
                IconName::Undo,
                t!("Sprite.Menu.Undo").as_ref(),
                false,
                cx,
                |this, w, cx| this.undo(w, cx),
            ))
            .child(icon_button(
                "redo",
                IconName::Redo,
                t!("Sprite.Menu.Redo").as_ref(),
                false,
                cx,
                |this, w, cx| this.redo(w, cx),
            ));

        if self.workspace.is_none() {
            let (workspace, sub) = dock::build_workspace(window, cx);
            self.workspace = Some(workspace);
            self._subs.push(sub);
        }

        v_flex()
            .size_full()
            .bg(theme.background)
            .track_focus(&self.focus)
            .key_context("SpriteEditor")
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, window, cx| this.key_down(ev, window, cx)),
            )
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _, _| {
                if ev.keystroke.key == "space" {
                    this.space_held = false;
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, w, cx| this.undo(w, cx)))
            .on_action(cx.listener(|this, _: &Redo, w, cx| this.redo(w, cx)))
            .on_action(cx.listener(|this, _: &Save, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &ExportAll, _, cx| this.export_all(cx)))
            .on_action(cx.listener(|this, _: &ImportBeside, w, cx| this.import_beside(w, cx)))
            .on_action(cx.listener(|this, _: &CutPixels, _, cx| this.act(cx, |d| d.cut())))
            .on_action(cx.listener(|this, _: &CopyPixels, _, cx| this.act(cx, |d| d.copy())))
            .on_action(cx.listener(|this, _: &PastePixels, _, cx| this.act(cx, |d| d.paste())))
            .on_action(cx.listener(|this, _: &DeletePixels, _, cx| {
                this.act(cx, |d| d.clear_selection_pixels())
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.act(cx, |d| d.select_all())))
            .on_action(cx.listener(|this, _: &Deselect, _, cx| this.act(cx, |d| d.deselect())))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| {
                this.act(cx, |d| d.invert_selection())
            }))
            .on_action(
                cx.listener(|this, _: &GrowSelection, _, cx| this.act(cx, |d| d.grow_selection(1))),
            )
            .on_action(cx.listener(|this, _: &ShrinkSelection, _, cx| {
                this.act(cx, |d| d.grow_selection(-1))
            }))
            .on_action(
                cx.listener(|this, _: &FillSelection, _, cx| this.act(cx, |d| d.fill_selection())),
            )
            .on_action(cx.listener(|this, _: &TrimCanvas, w, cx| {
                this.act_w(w, cx, |d| {
                    d.structural("Trim", sprite_format::edit::trim);
                })
            }))
            .on_action(cx.listener(|this, _: &CropToSelection, w, cx| {
                this.act_w(w, cx, |d| {
                    if let Some(b) = d.selection.as_ref().and_then(|m| m.bounds()) {
                        d.structural("Crop", |s| sprite_format::edit::crop(s, b));
                        d.selection = None;
                    }
                })
            }))
            .on_action(cx.listener(|this, _: &RotateCw, w, cx| {
                this.act_w(w, cx, |d| {
                    d.structural("Rotate", |s| {
                        sprite_format::edit::rotate_sprite(s, true);
                        Ok(())
                    });
                });
                this.fitted = false;
            }))
            .on_action(cx.listener(|this, _: &RotateCcw, w, cx| {
                this.act_w(w, cx, |d| {
                    d.structural("Rotate", |s| {
                        sprite_format::edit::rotate_sprite(s, false);
                        Ok(())
                    });
                });
                this.fitted = false;
            }))
            .on_action(cx.listener(|this, _: &FlipCanvasH, w, cx| this.flip_all(true, w, cx)))
            .on_action(cx.listener(|this, _: &FlipCanvasV, w, cx| this.flip_all(false, w, cx)))
            .on_action(cx.listener(|this, _: &FitView, w, cx| {
                this.fit(w);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NewLayer, w, cx| this.new_layer(w, cx)))
            .on_action(cx.listener(|this, _: &DuplicateLayer, w, cx| this.duplicate_layer(w, cx)))
            .on_action(cx.listener(|this, _: &DeleteLayer, w, cx| this.delete_layer(w, cx)))
            .on_action(cx.listener(|this, _: &MergeDown, w, cx| this.merge_down(w, cx)))
            .on_action(cx.listener(|this, _: &NewFrame, w, cx| this.new_frame(w, cx)))
            .on_action(cx.listener(|this, _: &DuplicateFrame, w, cx| this.duplicate_frame(w, cx)))
            .on_action(cx.listener(|this, _: &DeleteFrame, w, cx| this.delete_frame(w, cx)))
            .on_action(cx.listener(|this, _: &ReverseFrames, w, cx| this.reverse_frames(w, cx)))
            .on_action(cx.listener(|this, _: &InvertColors, _, cx| {
                this.act(cx, |d| d.adjust_cel(sprite_format::edit::Adjust::Invert))
            }))
            .on_action(cx.listener(|this, _: &Grayscale, _, cx| {
                this.act(cx, |d| d.adjust_cel(sprite_format::edit::Adjust::Grayscale))
            }))
            .on_action(
                cx.listener(|this, _: &OutlineLayer, _, cx| this.act(cx, |d| d.outline_cel())),
            )
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &ResetLayout, w, cx| this.reset_layout(w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowTools, w, cx| this.show_panel(Kind::Tools, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowCanvas, w, cx| this.show_panel(Kind::Canvas, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowTimeline, w, cx| this.show_panel(Kind::Timeline, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowTool, w, cx| this.show_panel(Kind::Tool, w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowColor, w, cx| this.show_panel(Kind::Color, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowLayers, w, cx| this.show_panel(Kind::Layers, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowTags, w, cx| this.show_panel(Kind::Tags, w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowSlices, w, cx| this.show_panel(Kind::Slices, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowSprite, w, cx| this.show_panel(Kind::Sprite, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowPreview, w, cx| this.show_panel(Kind::Preview, w, cx)),
            )
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(match &self.workspace {
                        Some(w) => w.clone().into_any_element(),
                        None => div().size_full().into_any_element(),
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .h(px(22.0))
                    .px_2()
                    .items_center()
                    .bg(theme.sidebar)
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.7))
                    .child(status),
            )
            .into_any_element()
    }
}

// The panels the dock draws from the editor's state (`dock.rs` holds them).
impl SpriteEditor {
    /// The tool palette: it wraps to the width the dock gives it.
    pub(crate) fn tool_column(&mut self, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (fg, bg) = (color(self.doc.fg), color(self.doc.bg));
        h_flex()
            .id("sprite-tools-scroll")
            .size_full()
            .flex_wrap()
            .content_start()
            .gap_1()
            .p_1()
            .bg(theme.sidebar)
            .overflow_y_scroll()
            .children(Tool::ALL.iter().map(|t| {
                let t = *t;
                icon_button(
                    format!("tool-{t:?}"),
                    tool_icon(t),
                    &crate::labels::tool(t),
                    self.doc.tool == t,
                    cx,
                    move |this, _, cx| this.act(cx, |d| d.tool = t),
                )
            }))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .pt_2()
                    .items_center()
                    .child(
                        div()
                            .size(px(20.0))
                            .rounded(px(4.0))
                            .bg(fg)
                            .border_1()
                            .border_color(theme.foreground.opacity(0.6)),
                    )
                    .child(
                        div()
                            .size(px(20.0))
                            .rounded(px(4.0))
                            .bg(bg)
                            .border_1()
                            .border_color(theme.border),
                    )
                    .child(icon_button(
                        "swap-colors",
                        IconName::Undo,
                        t!("Sprite.Button.SwapColors").as_ref(),
                        false,
                        cx,
                        |this, w, cx| this.act_w(w, cx, |d| std::mem::swap(&mut d.fg, &mut d.bg)),
                    )),
            )
    }

    /// The canvas with its pointer handling, and the view options floating over it.
    pub(crate) fn canvas_panel(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let canvas = self.canvas_element(window, cx);
        let theme = cx.theme().clone();
        let (pixel, grid, tile, onion) = (
            self.opts.pixel_grid,
            self.opts.user_grid,
            self.opts.tile_preview,
            self.opts.onion.enabled,
        );
        let view_bar = h_flex()
            .absolute()
            .top_2()
            .left_2()
            .gap_1()
            .p_1()
            .items_center()
            .rounded(theme.radius_lg)
            .bg(theme.background.opacity(0.88))
            .border_1()
            .border_color(theme.border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(chip(
                "grid",
                t!("Sprite.View.PixelGrid").to_string(),
                pixel,
                cx,
                |this, _, cx| {
                    this.opts.pixel_grid = !this.opts.pixel_grid;
                    cx.notify();
                },
            ))
            .child(chip(
                "ugrid",
                t!("Sprite.View.Grid").to_string(),
                grid,
                cx,
                |this, _, cx| {
                    this.opts.user_grid = !this.opts.user_grid;
                    cx.notify();
                },
            ))
            .child(chip(
                "tile",
                t!("Sprite.View.Tile").to_string(),
                tile,
                cx,
                |this, _, cx| {
                    this.opts.tile_preview = !this.opts.tile_preview;
                    cx.notify();
                },
            ))
            .child(chip(
                "onion-canvas",
                t!("Sprite.View.OnionSkin").to_string(),
                onion,
                cx,
                |this, _, cx| {
                    this.opts.onion.enabled = !this.opts.onion.enabled;
                    cx.notify();
                },
            ));
        let zoom_bar = h_flex()
            .absolute()
            .top_2()
            .right_2()
            .gap_1()
            .p_1()
            .items_center()
            .rounded(theme.radius_lg)
            .bg(theme.background.opacity(0.88))
            .border_1()
            .border_color(theme.border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon_button(
                "zoom-out",
                IconName::Minus,
                t!("Sprite.Button.ZoomOut").as_ref(),
                false,
                cx,
                |this, w, cx| {
                    let c = this.canvas_centre(w);
                    this.view.step_at(c, false);
                    cx.notify();
                },
            ))
            .child(div().min_w(px(40.0)).text_center().text_xs().child(format!(
                "{}%",
                (self.view.zoom * 100.0 / Self::device_scale(window)).round()
            )))
            .child(icon_button(
                "zoom-in",
                IconName::Plus,
                t!("Sprite.Button.ZoomIn").as_ref(),
                false,
                cx,
                |this, w, cx| {
                    let c = this.canvas_centre(w);
                    this.view.step_at(c, true);
                    cx.notify();
                },
            ))
            .child(chip(
                "fit",
                t!("Sprite.Button.Fit").to_string(),
                false,
                cx,
                |this, w, cx| {
                    this.fit(w);
                    cx.notify();
                },
            ));
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgba(0x1e1e23ff))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|t, e, w, cx| t.on_canvas_down(e, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|t, e, w, cx| t.on_canvas_down(e, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|t, e, w, cx| t.on_canvas_down(e, w, cx)),
            )
            .on_mouse_move(cx.listener(|t, e, w, cx| t.on_canvas_move(e, w, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|t, _: &MouseUpEvent, w, cx| t.on_canvas_up(w, cx)),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|t, _: &MouseUpEvent, w, cx| t.on_canvas_up(w, cx)),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|t, _: &MouseUpEvent, w, cx| t.on_canvas_up(w, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|t, _: &MouseUpEvent, w, cx| t.on_canvas_up(w, cx)),
            )
            .on_scroll_wheel(cx.listener(|t, e, w, cx| t.on_wheel(e, w, cx)))
            .child(canvas)
            .child(view_bar)
            .child(zoom_bar)
    }
}

fn tool_icon(t: Tool) -> IconName {
    match t {
        Tool::Pencil => IconName::EditPencil,
        Tool::Eraser => IconName::Erase,
        Tool::Line => IconName::Ruler,
        Tool::Rect => IconName::Square,
        Tool::Ellipse => IconName::Circle,
        Tool::Fill => IconName::FillColor,
        Tool::Eyedropper => IconName::ColorPicker,
        Tool::SelectRect => IconName::SquareDashed,
        Tool::SelectEllipse => IconName::SelectWindow,
        Tool::Lasso => IconName::CurveArray,
        Tool::Wand => IconName::MagicWand,
        Tool::Move => IconName::Expand,
        Tool::Slice => IconName::Scissor,
        Tool::Pivot => IconName::Compass,
        Tool::Pan => IconName::DragHandGesture,
    }
}

// Structural edits the menus and the side panels share.
impl SpriteEditor {
    pub fn flip_all(&mut self, horizontal: bool, w: &mut Window, cx: &mut Cx) {
        self.act_w(w, cx, |d| {
            d.structural("Flip", |s| {
                let (sw, sh) = (s.width, s.height);
                for l in &mut s.layers {
                    for cel in l.cels.iter_mut().flatten() {
                        sprite_format::edit::flip(&mut cel.pixels, sw, sh, horizontal, None);
                    }
                }
                Ok(())
            });
        });
    }

    pub fn new_layer(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.layer;
        self.act_w(w, cx, |d| {
            d.structural("New layer", |s| {
                s.add_layer(at, None);
                Ok(())
            });
            d.layer = at + 1;
        });
    }

    pub fn duplicate_layer(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.layer;
        self.act_w(w, cx, |d| {
            d.structural("Duplicate layer", |s| {
                s.duplicate_layer(at);
                Ok(())
            });
            d.layer = at + 1;
        });
    }

    pub fn delete_layer(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.layer;
        self.act_w(w, cx, |d| {
            d.structural("Delete layer", |s| s.remove_layer(at));
        });
    }

    pub fn merge_down(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.layer;
        self.act_w(w, cx, |d| {
            if d.structural("Merge down", |s| s.merge_down(at)) {
                d.layer = at.saturating_sub(1);
            }
        });
    }

    pub fn new_frame(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.frame;
        self.act_w(w, cx, |d| {
            d.structural("New frame", |s| {
                s.add_frame(at);
                Ok(())
            });
            d.frame = at + 1;
        });
    }

    pub fn duplicate_frame(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.frame;
        self.act_w(w, cx, |d| {
            d.structural("Duplicate frame", |s| {
                s.duplicate_frame(at);
                Ok(())
            });
            d.frame = at + 1;
        });
    }

    pub fn delete_frame(&mut self, w: &mut Window, cx: &mut Cx) {
        let at = self.doc.frame;
        self.act_w(w, cx, |d| {
            d.structural("Delete frame", |s| s.remove_frame(at));
        });
    }

    pub fn reverse_frames(&mut self, w: &mut Window, cx: &mut Cx) {
        self.act_w(w, cx, |d| {
            d.structural("Reverse frames", |s| {
                let last = s.frames.len() - 1;
                s.reverse_frames(0, last);
                Ok(())
            });
        });
    }

    /// Redraws after an edit that changes the canvas size.
    pub fn refit(&mut self) {
        self.fitted = false;
    }
}

fn _unused(_: &RefCell<()>, _: widgets::Cx) {}

#[cfg(test)]
mod load_tests {
    use gpui::TestAppContext;

    use core::prelude::v1::test;

    use super::*;

    #[gpui::test]
    fn a_sprite_not_read_yet_cannot_be_saved_over(cx: &mut TestAppContext) {
        cx.update(ui::init);
        let dir = std::env::temp_dir().join(format!("sprite_editor_load_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("held.sprite");
        std::fs::write(&path, "{ definitely not json").unwrap();

        let opened = path.clone();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            SpriteEditor::open(opened, UndoService::new(), window, cx)
        });
        // Saving before the read is done must do nothing.
        editor.update(cx, |editor, cx| editor.save(cx));
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();

        assert!(editor.read_with(cx, |editor, _| editor.loading.is_none()
            && editor.open_error.is_some()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ definitely not json"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
