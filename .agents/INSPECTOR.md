# Inspector (properties panels)

One virtualized list for every properties panel. Nothing nests a scroll area;
nothing pages. Content of any size and any row height is windowed by the one
`gpui::list` the panel owns.

| Piece | Where | Job |
|---|---|---|
| `inspector_model` | `ui_common` | Pure model: `CardDesc`/`PropDesc`, search `Query`, `CollapseState`, `flatten` → `InspectorItem`s (`Card`, `Category`, `Property`, `Child`, `Body`). |
| `Inspector<V>` | `ui_common` | Search box, collapse-all, scrollbar, the list, card/category chrome. Host gives it `CardDesc`s and a `render_row` callback. |
| `VirtualRows` | `pulsar_reflection` | An editor offers its content as rows of the panel's list: `row_count`, `render_row`, `on_change(wake)`, `mark_stale`. Carried by `BoundPropertyEditor::rows` / `.with_rows(..)`. |
| `CompositeEditor` | `ui_common::composite_editor` | Fallback editor for any array/map/struct with no editor of its own: a tree over the value's JSON (`composite_model`), only expanded branches become rows. |
| `ReflectedListEditor` | `ui_common::reflected_list` | Editor of a `Vec<T>` of reflected items (`helio_component`'s `ReflectedListItem`), same `VirtualRows` contract. |
| The terrain layer stack | `plugins/vendor/voxel/editor/src/stack_editor.rs` | A plugin's own list editor over the same contract. |

## The look

Blueprint and Material node details use the same virtual inspector. Editable
unconnected pins have value chips drawn by Graphy. Activating a chip mounts one
reflected editor at the pin, using the same edit path as the side panel.
The editor and its controls scale with the graph zoom while the pin labels are
visible. A Material texture input with an assigned asset reserves
a preview row below its pin. Graphy lays out the subsequent pins and wires around
that row and requests its thumbnail when the row is visible at detail zoom.

`pulsar_reflection::prims::style` (feature `prims-gpui`, in the reflection
repository) is the one definition of how a reflected value looks, shared by the
property editors, this panel's chrome, `CompositeEditor` and the SceneDB
Inspector: `property_row` (the name in a column `NAME_SHARE` wide, the value
beside it, `ROW_HEIGHT` at least), `control_box` for inputs, and the pieces for
values drawn by kind (`bool_value`, `vector_value`, `color_swatch`,
`variant_box`, `heading`, `chevron`, `mono`).

The rules for a value shown as a tree (what starts open, how long containers split into ranges, how a closed one
is summarized, how numbers are written) are `pulsar_reflection::value_tree`. Change them there: the properties
panel and the SceneDB Inspector both follow it. Each still walks its own tree, because the panel edits and the
inspector only reads (entity links, changed values, copying).

A new editor lays out with `property_row` (or `prims::editor_row`, which is the
same) and takes its widgets from there; do not hand-roll a label and control
row, or the columns stop lining up. `Inspector::wrap_row` draws the hairlines,
the tint of every second property and the hover.

## Changed values

A property whose value differs from its default has an accent bar before it and a revert button after it
(`ui_common::decorate_property_override`; both keep their room when absent, so nothing moves). The default is the
class slot's for a component a class placed, else what the component declares (`PropertyDefaults`, see
`REFLECTION.md`). The properties panel and World Settings show it. The button runs
`SceneCommand::RevertComponentProperty`: undoable, on every object of a selection that is edited as one, each to its
own default. Whether a value differs is found out when its row is first drawn and kept until the card's values
change, so a long list is not compared every frame.

## Card status lines

A plugin whose component has work going on in the background registers
`pulsar_world_registry::ComponentStatusRegistration`: from the component's value it returns a closure that reads the
line to show (`Inspector::set_card_status`, muted, under the card title). The properties section calls it when the card
is built and on a 250 ms UI tick while any card has one; the closure must not read the world. The mesh impostor's bake
state is the first (`meshes_component::impostor_status`).

## Rules

- A property row stays small. Anything that can be big implements `VirtualRows`.
  Static mesh material slots offer one row per slot and initialize each slot's
  asset picker when the inspector requests that row. Create is the first
  result when it matches the picker search.
- The host (`ObjectTypeFieldsSection`) reads `PropertyStateManager::virtual_row_counts` each render and calls
  `Inspector::set_extra_rows`; editors wake it through `PropertyStateManager::set_wake`.
- Editors must not do work proportional to their data per frame. Skip `set_value` unless the value's address changed
  or `mark_stale` was called; the host calls `PropertyStateManager::mark_stale(editor_key)` when it re-reads a value.
- An editor is given its own property only. One whose choices follow from another property of the card (the channels of
  the chosen sound file) reads that with `ui_common::card_values::beside`, while it is made or its value is set. The
  level editor puts the card's values up; where a panel does not, `beside` is `None` and the editor needs an answer for
  that.
- Cards and sections start collapsed, and so does everything inside a composite value; field editors are created
  when first drawn. The exception: a composite property with 1 to `value_tree::OPEN_BY_DEFAULT` (16) children starts open, in a
  host that registered a wake (`PropertyStateManager::set_wake`). It is decided when the editor is built, so edits
  never open or close it.
- A composite list or map with more than `value_tree::CHUNK` (100) children shows as ranges, each opening to
  its items or to narrower ranges. A struct always lists its fields.
- A sub-scroll area is opt-in only (`composite_editor::request_subscroll`), never a shortcut.
- The level editor resolves the project class registry only for a selected class root or generated child, where class variables or slot defaults can appear. Ordinary entities use their attached SceneDB components without scanning project class directories. The selected section retains its registry until the class-definition generation changes.

## Measuring

`cargo test -p ui_level_editor --lib inspector_stress -- --include-ignored --nocapture --test-threads=1`
(1,000,000-leaf array, 200×50 feature spawns, 300-layer stack, 20,000-row card).
Tests that draw a window take `RENDER_LOCK`: `render_stats` is process-global.

Sidebar resize: `cargo test -p ui_level_editor --lib properties_panel_resize_report -- --ignored --nocapture --test-threads=1`
changes the panel width every frame and prints the views rebuilt, the list rows built (`list: item built (visible)` vs
`(measure only)`) and the time per row kind (`properties row: ...`). A resize must cost one draw per step and build
only the rows on screen:

- `gpui::list` keeps off-screen row heights as estimates when its width changes (rows on screen are re-measured every
  frame anyway); it used to discard them all, re-measuring the overdraw above and below the viewport each frame.
- A single-line `InputState` does not notify when only its size changed. That notify, issued during the draw, scheduled
  a second frame that rebuilt every ancestor view.
