# Sprite editor (`pulsar.sprite_editor`)

`plugins/vendor/sprite_editor`, in-tree. Separate from `pulsar.sprites` (the 2D renderer and
`SpriteComponent`): this plugin authors sprites and animates them.

| Crate | What |
|---|---|
| `sprite_format` (`format/`) | No UI. The `.sprite` model (layers, frames, cels, tags, slices, palette, pivot), compositing (9 blend modes), raster tools, selection masks, edits, history, palette presets, `playback::frame_at`, IO (JSON with PNG cels, sheet/PNG/atlas JSON/GIF export, image/sheet/GIF import) and `document::Document` (the editor's state and undo, testable without GPUI). |
| `sprite_editor` (`editor/`) | `SpriteEditor` (the document and view state, menus, keys, actions), `dock.rs` (the panels), provider (`.sprite` file type, editor id `sprite-editor`), timeline, panel content in `side.rs`. The canvas, timeline, palette and preview are GPU surfaces (see below). |
| `sprite_component` (`component/`) | `SpriteAnimatorComponent` (a `WorldActor`) and its script methods `play(tag)`, `stop`, `is_finished`. |
| `sprite_editor_plugin` (root) | Descriptor, icon, registrations. `editor` feature adds the provider. |

## File and sheet

`.sprite` is JSON (`VERSION = 1`, cels as base64 PNG). Saving also writes `<name>.sheet.png`: frames in a
grid, `columns = ceil(sqrt(n))` (`SheetLayout::for_sprite`), so a runtime needs no metadata beyond the `.sprite`.
Import in the editor reads `<name>.import.png` / `.gif` beside the file.

## Animator

Place `SpriteAnimatorComponent` next to a `SpriteComponent`. Each tick it advances a clock, maps it through
`playback::frame_at` (the editor preview's function) and writes `texture`, `atlas_columns`, `atlas_rows`
(once, and on change) and `atlas_frame` of the sibling through
`pulsar_world_registry::dispatch::set_component_property`, by class name. The plugin links no other plugin and
requires no contract; an object without a `SpriteComponent` has nothing to animate. Setting `tag` or calling
`play` restarts the clock.

## Verified / not verified

- `cargo test -p sprite_format`: 73 tests.
- `cargo check -p sprite_editor --tests` and `-p sprite_component --tests`: clean.
- Not run: the editor UI visually, debug test links (LNK1189 on `wgpui_dylib`), `just arch`,
  `installed_set` (the generated block in `plugins/installed` was edited by hand to match), the root crate (blocked
  when written by a `helio_component` compile error in the working tree).
- The animator's frame writes are unit-tested only as pure functions (`step`), not in a running session.

## Custom renderer

The canvas, timeline grid, palette and animation preview are not UI elements: each is a GPU surface drawn by
one shader (`editor/src/gpu/`), modelled on the profiler timeline (`ui_flamegraph::view::gpu`: a
`WgpuSurfaceHandle`, instanced quads, the UI's glyph rasterisation in an atlas, the UI's text correction).

| Part | What |
|---|---|
| `gpu/shader.wgsl` | One instance kind per shape: box (rounded, bordered, dashed), glyph, segment, triangle, **image** (nearest-sampled sprite frame), **checker**, **grid** (repeating lines), **ants** (selection edges from a mask texture). |
| `gpu/draw.rs` | `DrawList`: shapes in the surface's logical pixels, clipping, text. |
| `gpu/pictures.rs` | The sprite frames and selection mask as textures; `pack` shelf-packs them, a picture uploads only when its key changes. |
| `gpu/mod.rs` | `GpuView` (surface, glyph atlas, textures, retry when the glyph atlas fills), `surface_element`. |
| `canvas.rs` | The sprite, onion skins, tile preview, grids, symmetry axes, slices, pivot, ants, lasso, brush cursor. Pan and zoom redraw the surface only. |
| `timeline.rs` | The cel grid, tags, ruler, gutter (visibility, lock, name), playhead, scroll bars; pointer handling. |
| `palette.rs` | Swatches (256 colours are one draw). |
| `sprite_format::timeline`, `::swatches` | Geometry and hit tests with no UI, unit-tested: what is drawn is what is clicked. |

Anything dense (many cells, many items, large images) belongs on a surface; forms, buttons and short lists stay UI
elements. The sibling `view::render` in `sprite_format` is a CPU reference renderer no longer used by the editor.
The shader is validated with naga (`gpu::tests`, and by hand in a scratch crate, since debug test links of this
crate hit LNK1189). `ui_flamegraph`'s `gpu` module and this one share a design but not code: moving the common part
to one crate is a follow-up.

## Layout: a dock workspace

Designed first as an HTML prototype (`plugins/vendor/sprite_editor/design/sprite_editor.html`, built from
`themes/default.json` and the dock's metrics: 30 px tab strip, 1 px resize lines with a 4 px grab area), then
ported. The editor is one `ui::workspace::Workspace` on dock channel 23 (`editor/src/dock.rs`):

| Dock area | Panels (tabs) | Default size |
|---|---|---|
| Left | Tools (wraps to its width, colour swatches under) | 96 px |
| Centre | Canvas, with view options (grids, tile, onion) and zoom floating over it | rest |
| Bottom | Timeline (transport bar, then the cel grid surface) | 230 px |
| Right, top | Tool, Color | 300 px column, 300 px |
| Right, middle | Layers, Tags, Slices, Sprite | rest |
| Right, bottom | Preview | 190 px |

Every panel is a `SpritePanel { editor: WeakEntity<SpriteEditor>, kind }`; it observes the editor and draws its
part through `SpriteEditor::panel_body`, so the document stays in one place and the dock supplies resizing,
tabbing, dragging between areas and zoom. The Tool panel shows only the options the active tool reads; layer rows
carry eye and lock toggles; the foreground and background colour pickers are in Color.

**Saved layout.** `DockEvent::LayoutChanged` schedules a write 600 ms after the last change; the dock's own
`DockAreaState` (tree, tabs, sizes, open docks) goes to `<appdata>/configs/sprite_editor_layout.json`, rewritten in
place (declared under `configs` in `engine_fs::disk_budget`, so no new location). One layout is shared by every
sprite editor of the user. On open, `read_layout` accepts the file only if it is under 256 KB and every leaf is one
of this editor's panels; otherwise the default arrangement is built. Restoring goes through the dock's global
panel registry: `register_panels` registers each panel name once, and a `Restoring` global names the editor the
restore is building for (set around `DockArea::load`, which is synchronous).

**Getting a panel back.** The View menu has `Show <panel>` for each of the ten (opens it in its home area unless
it is already open somewhere) and `Reset layout` (rebuilds the default arrangement and saves it).

Not verified: all of this is compile-checked only, not run. Check the default sizes, that a layout survives
closing and reopening the editor (and a second editor opening beside the first), that `Show` after closing a
panel puts it in a sensible place, and that keys reach the editor when a panel other than the canvas has focus.
