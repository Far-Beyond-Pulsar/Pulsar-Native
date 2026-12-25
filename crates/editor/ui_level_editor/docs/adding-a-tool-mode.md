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
needs an on-screen cursor must connect that output to the viewport renderer.

