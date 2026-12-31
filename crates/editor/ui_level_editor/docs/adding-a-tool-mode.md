# Adding a Level Editor Tool Mode

The level editor routes pointer events and mode-specific UI through the
`ToolMode` trait in `src/tool_modes/mod.rs`. `LevelEditMode` is the only mode
the editor has itself; every other one comes from a plugin (terrain sculpting
from the voxel plugin, splines from the splines plugin).

## Implement and register a mode

1. Implement `id`, labels, icon, `on_pointer`, and `clone_box`. Return
   `Consumed` from `on_pointer` when the mode handled the event; return
   `PassThrough` to allow normal selection and gizmo behavior.
2. Override `toolbar_controls`, `status`, `layout`,
   `build_panels` when the mode contributes dock panels. The editor shell docks
   the returned views without branching on the mode ID.
3. Register the mode from the plugin's root, in its `editor` build:
   `p.add(ToolModeRegistration { origin: p.origin(), id, order, make })`
   (`src/extend/mod.rs`). The mode picker lists it while the plugin is enabled.

The dropdown, toolbar, status bar, dock layout, and viewport dispatch use the
selected trait object. They do not need a mode-specific branch for pointer
events.

## Tools that work on the selection

A tool that only edits the selected object needs no entry in the mode picker. Return `false` from `listed`, and `true` from `applies_to_selection` while the selection is something the tool can edit. In Level Edit the tool's overlay, toolbar controls, pointer handling and Escape then run on top of Level Edit, so pass through every event it has no use for. It gets no keys, panels or right-click menu entries. A mode that takes every click, like Tile Paint, stays a mode of its own, unlisted, and a second selection tool puts a toolbar button on the object that sets `requested_tool_mode`.

## Keys and commands

The active mode is offered input before the editor acts on it, and returns
`true` to consume it:

- `on_key`: a key pressed with the level editor focused. A consumed key never
  reaches the editor's shortcuts (Q, W, E, R, Space, F, Ctrl+A). Repeats are
  not offered.
- `on_command`: `EditorCommand::Delete`, `Duplicate` (from menus and bound
  keys) and `Cancel` (Escape; unconsumed, it clears the selection). The
  hierarchy's own delete controls act on objects and do not ask the mode.

Neither is called while a text field has the keys or the camera is being
flown.

## Drawing over the viewport

`overlay` returns a `ToolOverlay` built from the mode's and the editor's
state: lines with a width in pixels, points, triangles and text labels, in
world space. Lines, points and triangles are `OverlayDepth::Tested` (the scene
hides them) or `OverlayDepth::OnTop`; labels are always on top. Each viewport
draws it with its own camera. Triangles and points that must blend take their
colour's alpha; one-pixel lines do not blend.

For lines that follow the scene rather than a tool's state (a light's range),
a plugin registers an `EditorLinesRegistration` instead.

## State and UI updates

Keep state used only by the mode on the mode struct. Put state used by other
editor views in a named domain under `EditorDomain`. The cached
`ToolbarSignature` and `StatusBarSignature` must include any domain values
that affect their respective views; otherwise those views can show stale
values.

`ToolModeDispatcher::dispatch_widget_edit` currently has no generic
write-back hook for interactive toolbar widgets. A new mode that needs
clickable widgets must add its own routing or extend the trait/dispatcher.
The spline mode uses pointer events for edits and read-only toolbar values.

A mode for one kind of object lives in that kind's plugin, with its panels: this
crate may not name a kind (`just arch`). Construct its
`PanelView`s in `ToolMode::build_panels`; keep panel construction separate from
per-frame updates.

`brush_cursor` is currently not wired to a renderer overlay. A mode that
needs an on-screen cursor can draw it in `overlay`.

