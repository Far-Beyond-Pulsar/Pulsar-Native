# UI element inventory (retained node tree, decision D4)

Companion to `UI_REFACTOR_PLAN.md`. Written 2026-12-19 by reading the code; nothing was built or run.
Items marked unchecked or unaudited in a section are not verified.

## Totals

| Section | Scope | `impl Element` | `canvas(` calls |
|---|---|---|---|
| A | `crates/ui/wgpui`, `WGPUI-Motion/src` | 28 (24 framework, 2 test, 1 example, 1 Motion) | 52 (44 test, 8 example, 0 production) |
| B | `crates/ui/wgpui-base` | 19 (17 production, 1 test support, 1 test) | 16 (3 production, 13 test) |
| C | `crates/ui/wgpui-component` | 22 sites (25 concrete types) | 36 |
| D | `crates/editor`, `plugins/vendor` | 2 | 45 (22 editor, 23 plugins) |
| All | | **71** | **149** (84 production outside `wgpui`) |

The plan's D4 row says 23 implementations and 82 `canvas` uses outside the framework. Outside
`crates/ui/wgpui` this finds 43 implementation sites (44 with Motion) and 84 production `canvas` calls.

## Handing out work

One agent takes one group (F1-F7, M1, B-G1..B-G6, the C groups G1-G7, D-A..D-N); groups within a
section share no files. Overlaps to respect:

- Framework groups (F*) go one agent at a time (the plan's rule), and first: every other group builds on their declaration API.
- `wgpui-component` duplicates 9 `wgpui-base` types and `ui` uses its own copies; convert a base type and its copy to the same declaration shape (section C notes which).
- Plugin groups are separate submodule repositories.

## Hazards most likely to show stale content (all sections)

1. **Window-space bounds captured in prepaint/paint** (bounds cells, entity fields, listener captures). A move or scroll that skips the node leaves pixels right and clicks, drags, popup anchors and IME offset. The oracle must compare this state, not only primitives.
2. **Time-driven work inside layout/prepaint/paint** (motion, animations, GIFs, smooth scroll, scrollbar fade, caret blink, shimmer): "inputs unchanged" freezes it. Needs an explicit frame request that dirties the node.
3. **State outside entities** (`Rc`/`Cell`/`RefCell`, another object's scroll or layout, PTY session, shared scene, `window.refresh()` side channels): nothing marks the node dirty. Needs a revision or an explicit invalidate.
4. **Work that must happen every frame or be lost:** listener registration during paint, text selection's `finish_frame` dropping participants that did not re-register, `WgpuSurface` deferred resize, deferred popups and scroll-to-item, the webview's OS window move.
5. **Paint-time input and inherited context** (mouse position, viewport size, text style, content mask, rem, scale, group hover): must be part of the dependency set.
6. **Opaque closures** (`canvas`, `render_item`, `Component`): no comparable inputs. Without a declared key they must re-run whenever their view is dirty.
7. **Measure-then-notify loops:** must also re-run when the consumer drops the measurement or only scroll changes; wrong invalidation can loop.

## Framework (`crates/ui/wgpui`) and `WGPUI-Motion`

Paths are under `crates/ui/wgpui/src/` unless stated. Line numbers are of the `impl` line. "Deps" is what must force the node to re-run. Read by code, not run. Not read line by line: `h_list.rs` (assumed to mirror `uniform_list.rs`, from matching grep lines), `scroll_buffer.rs`, `smooth_scroll.rs`, the body of `StyledText` paint/`TextLayout::paint`, and the example `canvas` closures.

### Group F1: core plumbing (`element.rs`, `view.rs`)

- **A1 `Component<C>`** element.rs:273. Layout runs `RenderOnce::render` (opaque: any global/entity/window read). Prepaint/paint forward. Side effects: whatever `render` does. Deps: the component value (not comparable), so it re-runs with its parent view. Mechanical. Test: a child RenderOnce reading a model updates on notify.
- **A2 `AnyElement`** element.rs:982. Pure forwarder. Deps: child. Mechanical.
- **A3 `Empty`** element.rs:1054. Constant `display:none` node. Deps: none. Mechanical.
- **A4 `Entity<V>`** view.rs:78. Layout calls `V::render`; prepaint `set_view_id` (dispatch node, needed for `dirty_views`). Deps: view notify + entities read. Finicky. Test: notify of a read-only model rebuilds it.
- **A5 `AnyView`** view.rs:375. Reads cached style, remembered height (element state), bounds, content mask, text style, `dirty_views`, accessed entities, layer re-record requests, inspector picking. Writes: remembered height, `AnyViewState` (cache key, deps, culled), view records, isolated-view notes, `extend_accessed`. Deps: exactly that list. Finicky (becomes the node boundary). Test: existing view-cache tests in window.rs/isolated.rs plus the oracle: nested notify, off-screen cull and return, auto-height change, ancestor replay then click.

### Group F2: `div` (`elements/div.rs`; also `key_dispatch.rs` test)

- **A6 `Div`** div.rs:1627. Layout reads: style refinements incl. hover/focus/active/group/drag (element state, mouse, focus), text style, rem, image cache, layer policy, and for buffered scrollers the scroll handle's **previous-frame** bounds and offset. Prepaint: child bounds, scroll offset, hitbox, tooltips. Paint: `hitbox.is_hovered`, `cx.active_drag`, focus, opacity.
  Side effects a skip would lose:
  - ScrollHandle state: `child_bounds`, `bounds`, `max_offset`, `overflow`, consumed `scroll_to_bottom`; offset clamped in place; `scroll_to_active_item`; `ScrollAnchor.last_origin` (read by `scroll_to` next frame).
  - focus handle created and `set_focus_handle`; tab stops and tab group; focus/key/action listeners (dispatch tree).
  - `GroupHitboxes` push/pop around children (descendants' `group_hover` depends on it); window-control hitbox; cursor style; inspector hitbox; debug bounds.
  - every mouse/scroll listener, re-registered per paint, capturing element-state `Rc`s.
  - `prepaint_listener` (`on_children_prepainted`, field :1457) is called only when walked; `on_frame` (:2140) is recorded and replayed (window.rs:4490).
  - `.layer()` may skip the whole paint closure.
  Deps: style, children identities and layout, content size, scroll offset, hover/active/focus/drag/group state, text style, rem, scale, clip, a11y label, the listener closures themselves (not comparable: replace them whenever the parent view re-renders). Finicky. Test: per state (hover, group hover, focus-visible, drag-over, scroll, tooltip) oracle + click-after-skip; `on_children_prepainted` delivers current bounds after move/scroll; `diff_key` returns `None` for pseudo-state styles.
- **A7 `Stateful<E>`** div.rs:4275. Forwards all phases, a11y and `on_frame`. Mechanical; keep the `on_frame` forward. Test: `.id(..).on_frame` fires on replay.
- **A8 (test only)** key_dispatch.rs:768 `CustomElement`: registers input handler/focus in paint. Mechanical.

### Group F3: text (`elements/text.rs`)

- **A9 `&'static str`** :21, **A10 `SharedString`** :95. Deps: string + `window.text_style()` (their `diff_key`), rem, wrap/truncate width from layout. Prepaint writes `TextLayout.bounds` (absolute). Mechanical. Test: text update, width change rewraps, inherited colour change repaints.
- **A11 `StyledText`** :301. Same plus runs/highlights; no `diff_key` today; `TextLayout` handle is shared with callers (selection, InteractiveText) who read `bounds`/`index_for_position` later. Finicky: a moved-but-not-repainted node must update `bounds`. Test: highlight-only change repaints; `index_for_position` right after a scroll.
- **A12 `InteractiveText`** :774. Reads mouse position and element state (`mouse_down_index`, `hovered_index`, tooltip) in paint; registers **different listeners** depending on whether a mouse-down is pending; sets cursor; tooltip registration in prepaint and paint. It relies on `window.refresh()` to swap down→up listeners, so refresh must dirty this node. Finicky. Test: click a range twice with no other change; hover range callback; tooltip after scroll.

### Group F4: assets and surfaces (`img.rs`, `image_cache.rs`, `svg.rs`, `surface.rs`, `wgpu_surface.rs`)

- **A13 `Img`** img.rs:290. Layout reads asset load state, **time** (GIF frame, 200 ms loading delay), element state; spawns the delay task (notify view); `request_animation_frame` for multi-frame; builds fallback/loading child. Paint re-reads the asset. No `diff_key` on purpose. Deps: source, style, asset generation, frame index, loading-delay elapsed. Finicky. Test: loading→loaded, error fallback, loading slot after 200 ms, GIF advances while nothing else changes.
- **A14 `ImageCacheElement`** image_cache.rs:100. Provides the cache in layout and paint (element state); `RetainAllImageCache::load` records `current_view` and notifies it when done, so **the node that asked must be what gets invalidated**. Finicky-light. Test: image under a cache appears without input; cache release drops images.
- **A15 `Svg`** svg.rs:51. Paint reads style colour, transformation, and `use_asset` for external paths (draws nothing until ready; `diff_key` is `None` then, and for pseudo-state styles). Deps: path, colour, transform, bounds, scale, asset state. Mechanical except external path. Test: external SVG appears; spinner transform updates.
- **A16 `Surface`** surface.rs:68. Paint is a no-op on Windows/Linux. Mechanical.
- **A17 `WgpuSurface`** wgpu_surface.rs:530. Prepaint reads bounds, scale, pressed mouse button, `is_window_resizing`; **requests/defers/cancels resize and calls `on_resize`**. Paint emits the surface quad; the content changes outside the UI. Deps: bounds, scale, handle id + size, left button state while a resize is deferred. Finicky: if prepaint is skipped after mouse-up, the deferred resize never happens. Test: resize with button held then released with no other change; device-loss test (in file).

### Group F5: virtual lists (`list.rs`, `uniform_list.rs`, `h_list.rs`, `virtual_list.rs`)

- **A18 `List`** list.rs:1070. Layout may build and measure rows (inferred sizing). Prepaint mutates `ListState` (`reset`, `items` measurements, `logical_scroll_top` on autoscroll, `last_layout_bounds`, `last_padding`) and calls `render_item` (opaque entity reads). Paint registers the scroll listener and `on_next_frame`, which **advances the smooth scroll** and notifies. Deps: ListState revision (splice/reset/scroll/remeasure), bounds, rows' reads, hover/focus. Finicky. Test: wheel glide completes; splice while off view; follow-tail; click a row after replay.
- **A19 `UniformList`** uniform_list.rs:255. Prepaint: writes `last_item_size`, takes `deferred_scroll_to_item`, clamps the shared offset, **advances smooth scroll (time)** with animation frame + notify + `invalidate_scrolled_layer`, calls the row closure and decorations. Paint: children; scrollbar-related listeners/`window.refresh` (:836, :852). Deps: item count, closure (view notify), offset, handle state, bounds, y_flipped. Finicky. Test: `scroll_to_item` with no other change; animation runs to rest; existing scroll-strategy test.
- **A20 `HList`** h_list.rs:163. As A19, horizontal. Finicky. Same tests.
- **A21 `VirtualList`** virtual_list.rs:149. Prepaint takes `deferred_scroll`, **always calls `scroll_handle.set_offset`**, steps smooth scroll (time) with animation frame, builds visible rows. Deps: heights/offsets, offset, bounds, row closure. Finicky (writes its own dependency every prepaint: guard against self-invalidation). Test: deferred scroll, clamp after items shrink, idle list requests no frames.

### Group F6: wrappers (`canvas.rs`, `anchored.rs`, `deferred.rs`, `animation.rs`)

- **A22 `Canvas<T>`** canvas.rs:37. Two `FnOnce` closures: opaque, can read anything, no id, no `diff_key`. Needs an explicit dependency API (`canvas(..).depends(key)`), default "re-run every time the parent is rendered **and every frame it was walked before**". Its closures routinely register hitboxes/listeners and stash bounds; a retained node must keep those. Finicky (framework API design). Test: canvas with a listener still clicks after an ancestor replay; bounds stash updates on move; keyed canvas skips when key equal.
- **A23 `Anchored`** anchored.rs:86. Prepaint reads child layout bounds, parent bounds, **viewport size**, client inset. Deps: those + anchor/corner/offset/fit. Mechanical. Test: popover flips on window resize.
- **A24 `Deferred`** deferred.rs:31. Prepaint moves the child into the window's deferred list with the current element offset and priority. A retained parent must keep the deferred entry or popups vanish. Finicky. Test: popup persists across unrelated notify; follows a scroll; priority order.
- **A25 `AnimationElement`** animation.rs:131. Layout reads **time** and element state (`start`, `animation_ix`), runs the animator, requests animation frames until done. Deps: time while running; base element after. Finicky-light. Test: oneshot ends and then requests no frames; repeat keeps running under a cached ancestor.

### Group M1: motion framework (`D:/GitHub/WGPUI-Motion/src`)

- **A26 `Motion<E>`** motion.rs:565. Everything is in `request_layout`: **time**, element state, child style + overlays, variants/conditions, rem, `current_view` (owner), and process-global gesture state (`gesture.rs`, keyed by `ElementId` only, so equal ids in two windows share hover/press). Side effects: mutates playback state, `ticker::register(owner, ±)`, `window.defer` of `on_settle`/`on_exit_complete`, `request_animation_frame`. Prepaint forwards; paint only env-var probes. Hover/press listeners call `window.refresh()` and write the global map, which no dependency system sees: the node needs those bits declared (or the listeners must notify the owner). The ticker (ticker.rs) notifies owner views at ~120 Hz, so the node must re-run layout on an owner notify even with unchanged props. `MotionState` has no `Drop`, so an element removed mid-animation appears to stay registered with the ticker (read, not reproduced). Finicky. No `canvas` uses in the crate. Test: hover/press overlay applies with no other change; exit callback fires once; element removed mid-run leaves the app idle; layout channel animates under a cached ancestor. Build with a `--config` patch per the plan.

### Group F7: tests and examples (no conversion needed beyond compiling)

- **A27** `tests/dll_fixture/dll_fixture.rs:63` `DropProbe`: never laid out. Mechanical.
- **A28** `examples/legacy/input.rs:406` `TextElement`: example text input (cursor, selection, input handler). Mechanical unless examples are used as tests.
- Test-only `canvas(` calls, 44: `window.rs` 36 (all in `#[cfg(test)]` modules from :9665), `window/isolated.rs` 5 (:330, :361, :540, :562, :650), `window/oracle.rs:158`, `window/replay_records.rs:597`, `elements/list.rs:1533`. Many count paints or register listeners to prove replay: their expectations change when replay is deleted.
- Example `canvas(` calls, 8: bench/data_table.rs:320, bench/paths_bench.rs:58, learn/blur_showcase.rs:71, learn/custom_drawing.rs:30, :112, :305, legacy/gradient.rs:206, legacy/window_shadow.rs:33.
- Production `canvas(` calls inside the framework: **0**.

### Counts

`impl Element`: 28 (framework src 24, framework tests 2 incl. A8 and A27, examples 1, Motion 1). `canvas(` calls: 52, all test or example. Difficulty among the 25 non-test, non-example elements: mechanical 9 (A1, A2, A3, A7, A9, A10, A15, A16, A23), finicky 16.

### Top stale-content hazards

1. Time-driven elements (Motion, AnimationElement, GIF `Img`, list smooth scroll): they advance inside layout/prepaint, so "inputs unchanged" freezes them.
2. State published during prepaint/paint and read later: ScrollHandle bounds/max offset, `TextLayout.bounds`, `ListState.last_layout_bounds`, `on_children_prepainted`, canvas bounds stashes. A transform-only move must still update these.
3. Work that only happens when prepaint runs: WgpuSurface deferred resize, `deferred_scroll_to_item`, `deferred_draw`.
4. Invalidation through side channels: `window.refresh()` in listeners (InteractiveText, Motion, tooltips), global gesture map, asset completion notifying a view rather than a node.
5. Opaque closures (`canvas`, `render_item`, `Component`): no comparable inputs; skipping them without a declared key shows stale content.
6. Inherited context not in a node's own props: text style, content mask, rem, scale, group hover, image cache.

## wgpui-base (`crates/ui/wgpui-base/src`)

Paths below are relative to that folder. Found by reading; nothing was built or run. "Frame registrations" = hitbox, mouse listener, cursor style, input handler, selection registration: all must be carried by the node when paint is skipped.

### B-G1 Text and selection (text/*, selectable_text.rs, text_selection.rs)

| id | where | reads (L=layout, P=prepaint, Pt=paint) | side effects later read | dependency declaration | difficulty | test |
|---|---|---|---|---|---|---|
| B1 | `text/inline.rs:600` `Inline` | L: inherited text style, highlights. P: paint_origin, `GlobalState` text_view_state stack. Pt: selection state, view selectable/all-selected, **mouse_position** (link cursor), theme | P: pushes `line_spans` (when max_lines). Pt: writes `state.selection`, shared `selection_source.selection`, `selection_adapter.register_selection_edges/register_inline/register_text_run`; mouse-down/move/up listeners capture hitbox + text layout | text, highlights, links, text style, rem, selection revision, selection endpoints, multi-click, hovered link, theme | finicky | drag-select across blocks while an unrelated sibling notifies, then copy; link hover cursor after scroll with no mouse move; max_lines clip stable over 2 frames |
| B2 | `text/inline_flow.rs:212` `InlineFlow` | L: window text style, rem, line height (captured into measure closure), image load sizes. P: measured fragments | builds child elements in P (`InlineObject`, `Inline` with a **fresh `InlineState` each frame**, images); measured closure writes shared layout read by P | items, typography, rem, wrap width, image asset readiness | finicky | image loads after first frame -> reflow; theme/font-size change; selection survives rebuild |
| B3 | `text/inline_object.rs:210` `InlineObject` | P: metrics, `content_measured`, view state. Pt: view selectable, all-selected, multi-click, selection points, theme | P: pushes `line_spans`. Pt: writes shared `selected` (read by later paint/copy); MouseUp link listener | metrics, selection state, link, content | finicky | select over an inline object, notify sibling, highlight and copied text unchanged; link click after skipped paint |
| B4 | `text/text_view.rs:511` `TextView` | L: `use_keyed_state`, theme/defaults, text style; **writes the props into `TextViewState` every frame**. P: max_lines, line_spans, state.bounds. Pt: selection state, scroll offset | P: clears `line_spans`, writes `state.clamped` + notify, pushes view stack, touch handles. Pt: `selection_adapter.begin_frame()`, pushes view stack around child paint | text, format, style, selectable, scrollable, max_lines, handlers; state entity; selection; scroll | finicky | `is_clamped` button appears; streaming text update; select-all + copy after unrelated frames. Stack push/pop means a child cannot be re-run without its TextView context |
| B5 | `text/state.rs:799` `on_prepaint` (TextViewState render) | bounds, selection snapshot, is_selecting, revision, compatible_layout_update | writes `state.bounds` (used by `block_ix_at`, clamping), layout revision, clears `compatible_layout_update`; may clear window selection. Render requests animation frames while a stream fade runs (time) | bounds, selection_revision | finicky | resize clears selection; stream append keeps it; move without resize keeps `bounds.origin` current |
| B6 | `selectable_text.rs:138` `SelectableText` | L: element-state handle, text style. Pt: selected text, projected ranges, theme | P: hitbox + `handle.register(..)` **every frame**. Pt: `handle.update_runs`, may `window.refresh()` | text, style, document_order, selection snapshot, selection color, bounds | finicky | select, redraw N unrelated frames, selection still there |
| B7 | `text_selection.rs:2453` `TextSelectionLayer` | P/Pt: window selection state, touch state; deferred closure reads mouse_position | P: `begin_selection_frame()`, `touch.begin_frame()`. Pt: schedules `finish_frame`, which **removes every participant not re-registered in this generation** (`:1158-1180`) and runs clear handlers; mouse/touch/long-press listeners; publishes state in `SelectionStateRegistry` | must never be skipped independently of participants; or participant removal must become unmount-driven | finicky | with two participants, repaint only one branch: the other stays selected |
| B8 | `text_selection.rs:2376` `TextSelectionScopeMarker<E>` | pushes scope around child L/P/Pt | scope is stamped into registrations | scope id + child | mechanical | scoped selection isolation after partial repaint |

Test-only `on_prepaint` callers in `text_selection.rs:2875-2934` (register participants from a canvas; they model app code doing the same).

### B-G2 Input (input/base/element.rs)

| id | where | reads | side effects | dependency declaration | difficulty | test |
|---|---|---|---|---|---|---|
| B9 | `:1743` `TextElement<M>` | L/P: text style, InputState (text, mask, placeholder, disabled, selection, scroll handle, search/hover/completion/ghost data, last_layout), rem, line height. Pt: focus, window active, **blink timer** (`show_cursor`), modifiers (alt) | P: `display_map.set_font/ensure_text_prepared/on_layout_changed`, sets `editor_scrollbar_snapshot` (~`:2181`). Pt: writes `last_layout`, `last_bounds`, `input_bounds`, `last_cursor`, `last_selected_range`, `scroll_size`, scroll offset, clears `deferred_scroll_offset`; notify if geometry changed; `window.handle_input` (IME); mouse, drag, long-press listeners | InputState revision, blink visibility, focus, window active, bounds, scroll offset, text style, theme, modifiers | finicky | caret blinks with nothing else changing; type + IME after idle frames; click-to-position after scroll; scroll_to deferred offset applied |
| B10 | `:190` `EditorScrollbar<M>` | P: snapshot written by B9, scroll handle | P: `scroll_handle.set_offset` to snapshot offset; builds child `Scrollbar` | B9's snapshot (ordering: B9 before B10 in the frame) | finicky | wheel-scroll editor: thumb follows; scrollbar correct when only B9 changed |
| B11 | `:1301` `canvas` fold chevron | Pt: inherited text color | none (parent div holds the click handler) | is_folded, color | mechanical | theme change recolors chevron |

### B-G3 Scrolling (scrollbar.rs, scrollable_mask.rs, scroll_bounce.rs, virtual_list.rs)

| id | where | reads | side effects | dependency declaration | difficulty | test |
|---|---|---|---|---|---|---|
| B12 | `scrollbar.rs:1250` `Scrollbar` | P: scroll offset + content size (shared handle, not an entity), `ScrollbarState`, theme, **Instant::now** (fade, idle, width animation) | P: state writes (last scroll, visibility, widths), idle-timer task, animation frame requests. Pt: wheel/touch/mouse-down/move/up listeners capturing thumb bounds, geometry, `is_visible`; drag state | handle offset + content/viewport size, hover/drag state, time while animating, theme, mode | finicky | fade-out after idle; programmatic `set_offset` moves thumb; drag thumb after skipped frames |
| B13 | `scrollbar.rs:2623` test `Probe` | wraps B12 | records thumb bounds | n/a (test) | mechanical | keeps passing |
| B14 | `scrollable_mask.rs:120` `ScrollableMask<H>` | P: bounds (hitbox shifted **up by own height**). Pt: element-state axis lock, line height, debug color | wheel capture listener; handler reads handle sizes live, calls set_offset + notify | bounds, axis, handle identity | mechanical | wheel after skipped frames; occlusion by a dialog |
| B15 | `scroll_bounce.rs:168` `ScrollBounce` | P: physics state, **time**, reduce_motion, props | P: physics step, animation frame, child offset; Pt: wheel listener mutating physics | enabled, motion, physics offset (time while animating), child | finicky | overscroll returns to rest with no input; `enabled(false)` pass-through |
| B16 | `virtual_list.rs:422` `VirtualList` | L: last content width, measured longest item, sizes. P: scroll offset (handle), padding/borders, **`render_items` closure (arbitrary app state)** | P: writes `scroll_state` (items_count, content size, axis), **consumes `deferred_scroll_to_item`**, clamps offset; builds and lays out items; items live in the frame state and are painted from it | item_sizes, count, offset, viewport, plus everything the closure reads (undeclarable: rerun when owning view is dirty) | finicky | `scroll_to_item` with no other change; data change behind closure with same sizes; clamp after items removed |

### B-G4 Resize and dock (resizable/*, dock/dock_area.rs)

| id | where | reads | side effects | dependency declaration | difficulty | test |
|---|---|---|---|---|---|---|
| B17 | `resizable/panel.rs:397` `ResizePanelGroupElement` | Pt: `resizing_panel_ix` **captured into the listeners at paint time** | mouse move/up listeners | resizing_panel_ix (or read it inside the handler) | finicky | press handle, move at once: panel resizes; release ends drag and calls on_resize once |
| B18 | `resizable/panel.rs:175` `on_prepaint` (group) | bounds, axis | writes `state.bounds`; on size change adjusts sizes + deferred notify | bounds along axis | finicky | window resize redistributes and settles with no input |
| B19 | `resizable/panel.rs:354` `on_prepaint` (panel) | bounds, size_range | `state.update_panel_size` (read by B17 handlers) | bounds | mechanical | panel moved but not resized still drags from the right origin |
| B20 | `resizable/resize_handle.rs:122` `ResizeHandle` | L: element state `active`, theme, appearance closure; builds child in L. Pt: bounds | mouse down/up listeners + `window.refresh()` | axis, placement, active, theme, appearance | mechanical | hover/drag highlight and drag start after skipped frames. Note: `ResizeHandleState` derives Clone over a `Cell<bool>` and listeners get clones, so `active` appears never to persist (existing bug, not run) |
| B21 | `dock/dock_area.rs:1404` `on_prepaint` | bounds | `area.bounds = bounds` | bounds | mechanical | dock drop/resize math correct after the area moves |

### B-G5 Overlays, motion, slider (positioner.rs, popup.rs, toast.rs, motion/reveal.rs, slider.rs)

| id | where | reads | side effects | dependency declaration | difficulty | test |
|---|---|---|---|---|---|---|
| B22 | `positioner.rs:278` `Positioner` | P: child layout bounds, viewport size, client inset, anchor/trigger prop | P: occluding hitbox, offsets child prepaint | strategy (incl. trigger bounds), popup size, viewport, inset, margin | finicky | window resize flips placement; trigger moves, popup follows |
| B23 | `popup.rs:110` `on_prepaint` | bounds | writes `position` cell read by the deferred Positioner **same frame** and `PopupAnchorState.bounds/captured` read by next render; animation frame on first capture | trigger bounds, anchor | finicky | first open shows on frame 2 at the right place; open popup tracks a scrolled trigger |
| B24 | `toast.rs:538` `on_prepaint` | item bounds | writes measured height map; `refresh_windows` on change | item height | mechanical | stacked toast content grows: others move |
| B25 | `toast.rs:555` `canvas` | Pt: bounds, expanded, anchored_bottom, stack/collapsed heights | writes measured width (+refresh); mouse-move listener capturing bounds sets `hovered` | bounds, expanded, anchor, heights | finicky | hover expand/collapse after toasts added while canvas unchanged |
| B26 | `motion/reveal.rs:36` `MotionReveal` | L: cached height (element state), progress | P: measures child, stores height, animation frame on change | progress, child content height, width | finicky | open animation reaches full height; content grows while open |
| B27 | `slider.rs:681` `on_prepaint` | bounds | `SliderState::set_bounds` (click/drag value mapping) | bounds | mechanical | drag after the slider moved without resizing |

### B-G6 Helper and test-only canvases (element_ext.rs, accordion/button/checkbox/dialog/link/radio/switch/tabs/toggle.rs, test_support.rs)

| id | where | notes | difficulty | test |
|---|---|---|---|---|
| B28 | `element_ext.rs:11` `on_prepaint` canvas | The shared mechanism for B5, B18, B19, B21, B23, B24, B27. Callback is `FnOnce` with no declared inputs and is used for measurement write-back. Framework choice: run it whenever bounds (incl. origin) change **or** the owner re-renders; callbacks that register per frame (selection) need always-run | finicky | callback fires when only origin changes (`tests/element_ext.rs` covers only first draw) |
| B29 | `test_support.rs:273` `Observed<E>` | P: a11y info + bounds into a thread-local registry (weak refs, element state). Pt: visible/focused from computed style, content mask, viewport, focus | facts read by test queries: a skipped node leaves stale bounds/focus | finicky | query facts after focus change and scroll |
| B30 | test canvases: `accordion.rs:386,474`; `button.rs:510`; `checkbox.rs:653`; `dialog.rs:651,793`; `link.rs:423`; `radio.rs:389`; `switch.rs:681`; `tabs.rs:342,405`; `text/inline.rs:1150`; `toggle.rs:418` | run code inside prepaint in unit tests (dialog:793 captures backdrop bounds). Rely on first draw running prepaint. Test `on_prepaint` callers: button.rs:407/411, tabs.rs:309/313, toggle.rs:337/341 | mechanical | existing tests |

### wgpui-base counts

- `impl Element for`: 19 (17 production, `Observed` test support, 1 test `Probe`).
- `canvas(` uses: 16 (3 production: element_ext, fold chevron, toast; 13 in tests).
- Production `on_prepaint` callers: 7 (B5, B18, B19, B21, B23, B24, B27).

### wgpui-base top stale-content hazards

1. Selection participants (B1, B6, B7): `finish_frame` drops any not re-registered this frame, so skipping paint/prepaint clears selections.
2. State written in prepaint/paint that handlers read: input `last_layout/last_bounds` and IME registration (B9), slider/panel/dock bounds (B19, B21, B27): wrong click mapping if a node moves and is not revisited.
3. Listeners capturing paint-time values: `resizing_panel_ix` (B17), thumb geometry (B12), toast bounds (B25).
4. Inputs that are not entities: scroll handle offset (B10, B12, B16), time/blink/fade/physics (B9, B12, B15, B26), mouse_position (B1), viewport size (B22).
5. `VirtualList` `render_items` closure (B16): its inputs cannot be declared.

## wgpui-component (crates/ui/wgpui-component/crates/ui/src)

Paths below are relative to that folder. The crate is depended on as `ui`. Verified by reading unless marked "not checked".

Duplication with wgpui-base: TextElement, EditorScrollbar, Scrollbar, ScrollableMask, ResizePanelGroupElement, ResizeHandle, Inline, TextView, VirtualList exist in both. The `ui` versions are separate implementations (no `wgpui_base` import in scroll/, resizable/, virtual_list, text/, input/element.rs), and they are the ones `ui` widgets and `ui::` editor imports use. Whether anything outside this crate uses the base copies was not checked. `ui` does use base (optional, on in the engine via `chat-components`) for select/combobox/dialog/sheet and `ElementExt`.

Common rule for "bounds capture" canvases (BC): prepaint writes window-absolute bounds into an entity; handlers or the next frame read them. Declaration: **absolute bounds**, so prepaint must re-run when the node or any ancestor moves or scrolls, not only when it resizes. Or convert to a node-bounds query at event time (deletes the canvas). Difficulty: mechanical unless noted. Shared test (T-BC): move/scroll the widget without changing its entity (scroll parent, move dock splitter), then click/drag without any notify; assert the hit maps to the new position.

### G1 input/ (TextElement family and its popovers)
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C1 TextElement | input/element.rs:918 | InputState (text, wrapper, selection, cursor, IME, mode, masked, scroll handle and offset, deferred offset, scroll_size, line_highlights), blink_cursor visibility, focus, window active, theme + highlight theme, text style/rem/line height, search panel matcher and hover popover entities, Root.focused_input, remote carets (input/remote.rs:116/246: entity + time, request_animation_frame :238) | paint: handle_input; Root.focused_input update; on_next_frame (:1340); state.update writes last_layout, last_bounds, last_cursor, input_bounds, last_selected_range, scroll_size, **scroll offset**, clears deferred offset, conditional notify (:1623-1700); drag mouse listener; hover hitbox + cursor; remote spawns a label-fade timer | InputState, blink entity, search panel, hover popover, focus, window-active, theme, text style, bounds, scroll, collab clock | finicky | type, blink, focus/blur, IME position after scroll, drag-select, remote caret glide and label fade, search highlight change with InputState otherwise unchanged |
| C2 EditorScrollbar | input/editor_scrollbar.rs:92 | scroll offset, content/viewport height props, drag Cell, theme | prepaint hitbox; paint listeners capture bounds, thumb_bounds, heights | scroll offset, heights, drag cell (not an entity: handlers do not notify for it), theme, bounds | finicky | wheel-scroll editor → thumb moves; press thumb → colour; drag after content grows |
| C3 Minimap | input/minimap.rs:171 | scroll offset, rope text, line count, highlighter (`try_borrow`, may be None), span cache in drag_state, theme | fills span cache in paint; listeners capture first_line, visible count, max_scroll | text revision, highlighter revision, scroll, bounds, theme | finicky | scroll → indicator; edit a line; async highlight arriving with no text change |
| C4 canvas BC | input/search.rs:469 | own bounds | writes SearchPanel.input_width, read at :553 by render (no notify: one frame late already) | bounds | mechanical | resize search panel → replace input width follows |
| C5 canvas BC | input/popovers/code_action_menu.rs:341 | bounds | writes menu.bounds (no reader found by grep) | bounds | mechanical (maybe delete) | T-BC |
| C6 canvas BC | input/popovers/completion_menu.rs:935 | bounds | writes menu.bounds (no reader found) | bounds | mechanical (maybe delete) | T-BC |
| C7 canvas BC | input/popovers/hover_popover.rs:194 | bounds | writes popover.bounds, read by :89 padding hit test | abs bounds | mechanical | T-BC: popover stays open while pointer is inside after editor scroll |

### G2 scrolling and lists: scroll/, virtual_list.rs, table/
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C8 VirtualList | virtual_list.rs:384 | item_sizes, items_count, scroll handle offset + deferred/scroll_to_end requests, smooth-scroll clock, style, rem/font size; **`render_items` closure runs in prepaint and reads arbitrary entity state** | element state (handle, ItemSizeLayout); prepaint writes last_layout_bounds, previous_layout, offset; request_animation_frame + notify | sizes, offset, pending requests, clock, plus everything the closure reads (cannot be declared: rebuild items whenever the owner view renders) | finicky | change row data without size change; scroll_to_item; smooth scroll; anchor preserved on row-height change |
| C9 Scrollbar | scroll/scrollbar.rs:703 | scroll handle offset + content_size (written by the sibling's layout), ScrollbarState Cell (hover, drag, last_scroll_time, slide), Instant::now, theme scrollbar mode, UiAppearance | prepaint: state.set, fade timer spawn, request_animation_frame (:893); paint: last_scroll_offset + notify; listeners capture track/thumb geometry | offset, content size, state cell, clock, theme, appearance, bounds | finicky | content grows with no scroll; fade out after idle; hover colour; drag; held arrow repeat |
| C10 Scrollable<E> | scroll/scrollable.rs:134 | element state (handle, ScrollbarState), children | none beyond element state; delegates | children, axis | mechanical | scroll, then parent re-render keeps offset |
| C11 ScrollableMask | scroll/scrollable_mask.rs:48 | scroll handle, line height, **window.mouse_position() captured at paint** | hitbox (shifted up by its height); listener captures mouse position and last_offset from paint time | must repaint on mouse move and offset change, or move both reads into the handler (preferred) | finicky | wheel over table/message scroller after moving the pointer with no other change |
| C12 canvas BC | table/mod.rs:950 | bounds | col_groups[ix].bounds (column drag/resize) | abs bounds incl. horizontal scroll | mechanical | scroll horizontally then resize column |
| C13 canvas BC | table/mod.rs:1010 | bounds | fixed_head_cols_bounds | abs bounds | mechanical | T-BC |
| C14 canvas BC | table/mod.rs:1484 | bounds | table.bounds (auto-scroll during column drag, :487-499) | abs bounds | mechanical | move table, drag column to edge |

### G3 overlays/hover popups: popover.rs, tooltip.rs, menu/, clipboard.rs
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C15 Popover | popover.rs:230 | element state (content_view, trigger_bounds from previous paint), trigger style, anchor, theme; builds trigger and content in request_layout | paint stores trigger_bounds (read next layout); mouse-down listener builds view, focuses, subscribes Dismiss, notifies owner; on_mouse_down_out clears the Rc | open state (Rc, not an entity), trigger bounds, content view, theme | finicky | open, dismiss, reopen; trigger moves while open (popover follows) |
| C16 HoverTooltip | tooltip.rs:201 | hover Rc<RefCell> (visible, mouse_position), UiAppearance.tooltips/delay, window size for anchoring | prepaint hitbox from layout bounds; paint mouse-move listener, spawns delay task, notifies owner; resets state when disabled | hover state, appearance, bounds | finicky | hover delay shows; leave hides; toggle setting |
| C17 ContextMenu | menu/context_menu.rs:99 | element-state Rc (open, position, menu view), menu.is_empty | **request_layout focuses the menu**; paint right-click listener (builds menu, subscribe, notify owner) | open state (Rc), menu entity, hitbox | finicky | existing tests in file (overlap/empty/clipped/occluded) + focus on open, dismiss then reopen |
| C18 canvas BC | menu/popup_menu.rs:1277 | bounds | menu.bounds, read at :1006 (submenu side) and :1244 (child's mouse-down-out) | abs bounds | mechanical | submenu flips at window edge after menu moves |
| C19 Clipboard | clipboard.rs:81 | value/value_fn/content_builder, element-state Cell `copied`; builds its subtree in request_layout | click sets copied, 2 s task clears it **without notify** | copied flag (add a notify), content_builder's reads | finicky | copy → check icon reverts after 2 s on an idle window |

### G4 pickers, form controls, window chrome
(color_picker/, dropdown.rs, dropdown/base.rs, select.rs, combobox.rs, slider.rs, separator.rs, command/state.rs, root.rs, window_border.rs, webview.rs, title_bar.rs)
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C20 canvas BC+paint | color_picker/picker.rs:279 | channel, rgba, value | prepaint: slider_bounds[ch] | abs bounds; rgba, value | mechanical | drag channel after popup moves; gradient follows colour |
| C21 canvas BC+paint | picker.rs:468 | hue, sat, val, dragging, triangle_cache, Instant bake throttle (helpers/paint.rs:440-464, request_animation_frame) | picker_bounds; image cache, drop_image | abs bounds, hue/sat/val, dragging, pending bake | finicky | drag hue then stop while held → triangle reaches final hue |
| C22 canvas BC | picker.rs:753 | bounds | palette_header_bounds → anchor of palette popup (:842) | abs bounds | mechanical | palette popup position |
| C23 canvas BC | picker.rs:916 | bounds | state.bounds → popup corner | abs bounds | mechanical | open near window edge |
| C24 canvas paint x2 | picker.rs:216, :571 | swatch colour rows, cell/gap; checkerboard none | none | colours, bounds | mechanical | screenshot |
| C25 canvas BC x2 | dropdown.rs:1000; dropdown/base.rs:964 | bounds | state.bounds → menu width/position | abs bounds | mechanical | open after layout moved |
| C26 on_prepaint BC x2 | select.rs:523; combobox.rs:674 | bounds | state.bounds (menu width; combobox dismiss test :523) | abs bounds | mechanical | click trigger after scroll does not dismiss-and-reopen |
| C27 on_prepaint | command/state.rs:870 | bounds width, rem size, line height, inherited text style | set_list_measurement_key (invalidates row-size cache) | width, rem, line height, text style | finicky (depends on inherited style) | change font size/zoom → rows re-measured (tests in same file) |
| C28 canvas BC | slider.rs:518 | bounds | SliderState.bounds, read :393, :453 | abs bounds | mechanical | drag after splitter move |
| C29 canvas paint | separator.rs:92 | colour, axis | none | colour, axis, bounds | mechanical | screenshot |
| C30 canvas prepaint write | root.rs:370 | drawer_size captured | Root.drawer_size, read :340-341 by the notification layer (no notify) | drawer size | mechanical | notifications offset when drawer opens/resizes |
| C31 canvas hitbox+paint | window_border.rs:84 | window bounds, **window.mouse_position() in paint** | full-window hitbox; cursor style | mouse position, window size; better: cursor from handler/regions | finicky | hover each edge with idle UI (Linux/CSD path only visible) |
| C32 canvas BC | webview.rs:99 | bounds | WebView.bounds | abs bounds | mechanical | T-BC |
| C33 WebViewElement | webview.rs:136 | parent.visible(), bounds | prepaint **moves the native child window**; hitbox; paint blur listener | visibility, abs bounds incl. ancestor transforms/clip | finicky | scroll/move/hide → native view follows (feature `webview`) |
| C34 TitleBarElement | title_bar.rs:334 | none | paint move/window-menu listeners | bounds | mechanical: never constructed in this crate, delete | none |

### G5 layout containers: dock/, resizable/, panel_canvas/, carousel/
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C35 DockElement | dock/dock.rs:436 | `resizing` flag, view | paint listeners capture resizing | resizing | mechanical | drag dock edge; release stops |
| C36 canvas BC | dock/mod.rs:1377 | bounds | cx.defer → DockArea.bounds | abs bounds | mechanical | resize dock after window resize |
| C37 canvas BC | dock/tiles.rs:1113 | bounds | Tiles.bounds (all tile drag math) | abs bounds incl. scroll | mechanical | scroll tiles then drag |
| C38 ResizePanelGroupElement | resizable/panel.rs:282 | state entity, axis | paint listeners read state live | axis | mechanical | drag panel divider |
| C39 canvas BC | resizable/panel.rs:236 | bounds, size_range | state.update_panel_size (feeds sizes back into layout) | abs bounds, size_range | finicky (layout feedback) | window resize redistributes; drag after move |
| C40 ResizeHandle | resizable/resize_handle.rs:83 | element-state active Cell, theme, placement, on_drag; builds child in request_layout | listeners capture bounds, set active + **window.refresh()** | active, theme, placement, bounds | finicky (refresh must invalidate this node) | press → highlight, release → clear |
| C41 canvas tracker | panel_canvas/canvas.rs:412 | state.interaction | paint sets window cursor, registers move/up listeners | interaction state | mechanical | drag card outside canvas; release without event; cursor per kind |
| C41a | panel_canvas/canvas.rs:188, :464, rnd_panel.rs:134 (Div `on_frame`, not canvas) | frame bounds | write geometry RefCell read by drag math | abs bounds | mechanical | T-BC |
| C42 CarouselScrollMask | carousel/scroll_mask.rs:55 | state entity, axis, element-state OngoingScroll | hitbox; paint mouse/wheel listeners | axis, bounds | mechanical | drag, click suppression, wheel step (tests exist) |
| C43 CarouselLoopItem | carousel/carousel.rs:305 | state.loop_item_offset(index) in prepaint | element offset | CarouselState loop offset (entity) | finicky (transform depends on state) | loop wrap moves item with child unchanged |
| C44 on_prepaint | carousel/carousel.rs:483 | frame bounds, scroll handle item bounds | geometry entity + state update + notify when changed; next render keys the spring on revision | bounds, child bounds, item count | finicky (frame feedback) | add/remove item, resize → snap target correct |

### G6 profiler/ (all BC via `update_measured_bounds` mod.rs:3094, which notifies only on change)
| id | file:line | slot written / reader | diff | test |
|---|---|---|---|---|
| C45 | profiler/mod.rs:1234; record/flame.rs:489 | flame_lane_bounds[i] → hover/click hit test | mechanical | scroll lanes vertically then hover a bar |
| C46 | mod.rs:1351; flame.rs:644 | flame_chart_bounds → wheel zoom anchor, right-drag pan, chart width | mechanical | T-BC zoom anchor |
| C47 | mod.rs:1748 | counters_chart_bounds → zoom | mechanical | same |
| C48 | mod.rs:2649 | deep_capture_panel_bounds → preview display width | mechanical (layout feedback) | resize sidebar |
| C49 | mod.rs:2760 | deep_capture_preview_bounds → zoom cursor | mechanical | T-BC |
| C50 | record/memory_chart.rs:346 | memory.bounds → surface size | mechanical | splitter resize resizes chart |
| C51 | record/mod.rs:449 | record.panels_bounds → shared panel width | mechanical (layout feedback) | resize window |
| C52 | record/overview.rs:514 | overview.bounds → strip width, drag select | mechanical | resize, then drag-select |
| C53 canvas paint | record/overview.rs:561 | cpu_area_bands/colours moved through prepaint (FnOnce data) | mechanical; declare bands + colours | new capture/selection redraws curve |

Note: the profiler also paints wgpu surfaces from `render` (flame bars, gridlines, overview, memory); not canvas/Element, but a skipped render leaves them as last drawn.

### G7 text, shimmer, charts: text/, shimmer.rs, chart/, plot/, ui-macros
| id | file:line | reads | side effects | declare | diff | test |
|---|---|---|---|---|---|---|
| C54 TextView | text/text_view.rs:548 | TextViewState (parsed_result, focus, selection, is_selecting), selectable | request_layout spawns parse tasks once; async result notifies `parent_entity` recorded in paint; paint writes bounds/is_selectable, **pushes GlobalState text_view_state stack around child paint**; selection listeners registered conditionally on is_selecting/has_selection | TextViewState, abs bounds, selectable | finicky | async parse appears; select, extend, copy, click outside clears; scroll while selected |
| C55 Inline | text/inline.rs:224 | **ambient TextViewState from the global stack** (selection_bounds, selectable), mouse position (link cursor), theme | writes InlineState.selection (copy reads it); hitbox; cursor; hover/link listeners | parent's TextViewState selection, mouse over links, runs, theme | finicky | selection changes repaint every Inline; copy text correct when only some nodes repaint; cursor over link |
| C56 ShimmerGlyphs | shimmer.rs:366 | animation phase, text layout, text style, colours | none | phase (time), layout, colours | mechanical | animates; `once` stops |
| C57 IntoPlot derive | ui-macros/src/derive_into_plot.rs:19 | delegates paint to `Plot::paint`; size 100% | none | owned data + theme + bounds (no dependency info: rebuilt on each owner render is correct) | mechanical | macro covers C58-C61 |
| C58-C61 | chart/area_chart.rs:16, bar_chart.rs:17, line_chart.rs:16, pie_chart.rs:15 | owned data, closures (x/y/fill may capture external state), cx.theme; no mouse/time reads found by grep | none (`&mut self` paint: whether any consumes data on paint not checked) | data, theme, bounds | mechanical (one change in the macro) | new data redraws (editor performance overlay uses AreaChart); theme switch |

### Counts
- `impl Element` sites: 22 (21 hand-written + 1 in the derive macro); concrete element types 25 (4 charts). One (TitleBarElement) is never constructed.
- `canvas(` call sites: 36. 29 are bounds captures into entity state, 1 (root) writes a size in prepaint, 6 are paint/hitbox only (picker x2, separator, overview curve, window_border, panel_canvas tracker).
- Canvas-like callbacks also covered: `ElementExt::on_prepaint` 4 callers (select, combobox, command, carousel); Div `on_frame` 3 (panel_canvas). `command/state.rs:1128/1925` `on_children_prepainted` not inspected.

### Top stale-content hazards
1. Absolute bounds captured in prepaint (29 canvases + on_prepaint/on_frame): a transform-only move or scroll that skips prepaint leaves hit tests, zoom anchors, popup anchors and drag math at the old position. Invisible on screen.
2. Paint-time `window.mouse_position()`: ScrollableMask (C11, captured into the wheel listener), window_border cursor (C31), Inline link cursor (C55).
3. State that is not an entity, so nothing marks the node dirty: Clipboard 2 s reset with no notify (C19), Scrollbar/EditorScrollbar/Minimap drag Cells, Popover/ContextMenu/Tooltip Rc state, ResizeHandle `window.refresh()`.
4. Closures and ambient state: VirtualList `render_items` (C8), Inline reading the TextView stack pushed by an ancestor's paint (C54/C55): a child repainted without its parent gets no selection.
5. Time-driven: scrollbar fade, smooth scroll, shimmer, remote caret glide, colour-triangle throttled bake, caret blink.
6. Frame feedback (prepaint writes then notifies): carousel geometry, resizable panel sizes, profiler widths, command measurement key. Skipped prepaint freezes the old size; wrong invalidation can loop.
7. Native side effect: WebViewElement positions an OS window from prepaint.

## Editor and plugin UIs (crates/editor, plugins/vendor)

Verified by reading; no cargo. "P" = prepaint closure, "Pt" = paint closure. "mech" = mechanical, "fin" = finicky.
Test keys: **T-eq** = change only the listed inputs, compare with from-scratch tree (oracle); **T-move** = move/resize the node with no prop change (splitter, scroll), then click/drag and check hit maths; **T-idle** = re-run the owning view unchanged, listeners/registrations still fire.
Rule that covers most canvases: a canvas closure is new on every `render` and captures opaque values, so the framework cannot compare it. Each needs either "repaint whenever the owning view re-renders" (safe default) or an explicit key listed under Dep.

### Group D-A: ui_common (crates/editor/ui_common)
- D1 `src/inspector.rs:82` `impl Element PinEditorOverlay` (wrapped in `deferred`). Layout: child under `rem_size`. P: props `chip`, `canvas_mask`, `rem_size`, own bounds; inserts BlockMouse hitbox; prepaints child offset to chip. Pt: `on_mouse_down_outside_subtree(hitbox, close)` registered each paint. Effects: hitbox + outside-click listener + the Escape key handler on the child. Dep: chip, canvas_mask, rem_size, child, close. fin. Test: T-move (pan graph with editor open), T-idle click-outside closes.
- D2 `src/code_background.rs:113` canvas. Pt: captured `Arc<RenderImage>` (from global via entity at render), bounds. No effects. Dep: image identity (opacity/blur are baked into it), bounds. mech. Test: change background setting, image swaps without other change (note: the *view* must re-render for this today; not checked who notifies).
- D3 `src/radial_menu.rs:248` canvas. Pt: n, selected, center, r, big_r, 4 theme colours; ignores bounds (draws at window-space `center`). Dep: all of those; node transform must NOT move it. mech. Test: T-eq hover selects another wedge.
- (`src/frame_pump.rs` uses `on_next_frame`; not an element.)

### Group D-B: ui_core (crates/editor/ui_core)
- D4 `app/agent_chat_panel/mod.rs:88` canvas. P: bounds.width; writes `panel_width`, `history_open`, notifies. Read by render (compact layout, next_steps, header, padding). Dep: own width (run on every layout change). fin (skipped P = layout stuck at old width). Test: resize dock across 692/492/300 px.
- D5-D11 `app/agent_chat_panel/render_items.rs:87, 291, 458, 581, 715, 857, 1188` 7 identical canvases. P: bounds.height; writes `display_item_heights[ix]`, notifies on change. Read by `render.rs:39` to size virtual list rows. Entry removed by expand toggles/streaming (`stream_event.rs`, `chat_storage.rs`), cleared on history switch: the P must re-run even when its bounds did NOT change, or the map stays empty and the list uses a fallback height. Dep: bounds.height AND presence of the map entry (or make it a layout-change subscription that also refires after removal). fin. Test: expand/collapse a tool card twice; stream into last item; switch chat and back.
- D12 `app/agent_chat_panel/render_regions.rs:99` canvas. P: `messages_scroll_handle` content size + offset, bounds.height; writes `show_jump_to_bottom`, notifies. Dep: **scroll offset** and content size (changes by transform only, no layout). fin. Test: scroll up >100px with wheel/compositor scroll; button appears and disappears.
- D13 `app/agent_chat_panel/render_regions.rs:498` canvas paperclip. Pt: bounds, color. mech. T-eq theme change.
- D14 `app/nav_sidebar/render.rs:703` `on_frame` hook (not canvas): writes pane body height into a `Cell` read by the pane list. Dep: own height. mech/fin (must fire on every size change). Test: resize sidebar pane. Reader of the cell not traced.

### Group D-C: ui_flamegraph
- D15 `src/view/mod.rs:1332` strip canvas. Pt: writes `strip_bounds` Cell (read by wheel/drag/hit at :1000,:1012,:1292,:1311); `strip::paint(&scene, b)`. Dep: scene (all strip fields), bounds, theme. fin. Test: T-move then click/drag strip.
- D16 `src/view/mod.rs:1433` timeline canvas. Pt: `graph.prepare(bounds)`, `graph.draw(&scene)` into a wgpu surface; writes `painted` (hit-test data read by mouse handlers); `request_animation_frame` when surface resize pending; `window.defer` to `view.request(missing)` (drives chunk loading). Dep: every `timeline::Scene` field (recording, layout Rc, time window, scroll_y, palette, stream, selection, selected, hover, edges, related, frame_work, filter, memory_marks), bounds, surface identity; incomplete/missing results mean "do not cache". fin. Test: pan/zoom/hover/filter; load a range that is not yet in memory; resize panel; T-move then hover.
- D17 `src/view/panels.rs:792` treemap canvas. Pt: items Arc, palette, bounds; text shaping. mech. T-eq.
- D18 `src/view/style.rs:192` triangle canvas. Pt: right, color, bounds. mech.

### Group D-D: ui_level_editor
- D19 `src/ui/viewport/build_mouse.rs:316` pointer_tracking_canvas. Pt: registers `window.on_mouse_event` (capture phase) capturing **bounds**, box_select, capture atomics, pointer queue, owner_view. Effects are the listener itself. Dep: bounds (window space) + handle identities; node must own the listener and see new bounds on move. fin. Test: drag selection box outside viewport after moving/resizing dock; T-idle.
- D20 `src/ui/viewport/build_mouse.rs:79` `on_frame` hook: writes `element_bounds` and camera_input viewport x/y/w/h (try_lock, can miss once). Read by all viewport mouse handlers and the renderer. The comment states it must run every frame, cached or not. Dep: window-space bounds, including moves by ancestors. fin. Test: T-move, then pick an object; try_lock contention then static UI.
- D21 `src/ui/viewport/game_viewport.rs:613` canvas. P: writes `self.bounds` Cell (read at :193 by surface sizing/input). Dep: window bounds. mech (but same move hazard). Test: T-move, game input coordinates. Also render() drives the surface and calls `request_animation_frame` while running (view-level, not element).
- (`helio_viewport/render_steps.rs:76`, `ui/panel/lifecycle.rs:22,112`, `frame_pump.rs`: `on_next_frame` from render/setup, not paint state.)

### Group D-E: small editor crates (one file each, independent)
- D22 `ui_git_manager/src/views/commit_list.rs:334` graph_cell canvas. Pt: row (through/incoming/outgoing/lane/colour), lanes, merge, background, bounds. mech. T-eq, list row reuse when scrolling.
- D23 `ui_plugin_manager/src/screen.rs:259` measure canvas (0 height). P: width; writes `narrow`, `detail_open`, notifies. Dep: width. mech. Test: resize across NARROW_BREAKPOINT both ways.
- D24 `ui_vr/src/controls.rs:156` canvas. Pt only registers mouse move/down/up/wheel listeners (`forward.rs:159+`) capturing the preview entity. No bounds. Dep: entity id. If the node is skipped and the node does not retain window listeners, VR mouse control dies. mech once listeners are node-owned; fin otherwise. Test: T-idle, then click a panel.
- D25 `ui_vram_map/src/components/map.rs:407` canvas. P: writes `scene.bounds`, relayouts treemap on size change (hit testing/tooltip/wheel read it). Pt: reads `Rc<RefCell<Scene>>` (placed, pan/zoom, hover, filters) + theme. Dep: a scene revision counter (does not exist today), bounds, theme. fin. Test: wheel zoom/pan/hover repaints; resize; T-move then hover.

### Group D-F: plugin terminal (plugins/vendor/terminal, own repo)
- D26 `src/terminal_element.rs:442` `impl Element TerminalElement`. Layout: interactivity, 100% x 100%. P: theme, terminal settings (global font/size), rem_size, text system, bounds; **writes** `session.set_size(dimensions)` and `session.sync()` (drains PTY events into `last_content`); reads cells/cursor/display_offset; shapes runs. Pt: registers interactivity mouse down/up (L/M/R) + scroll capturing **origin**, `window.on_mouse_event` move, `handle_input` (IME), `on_key_event`, cursor style (if focused), paints grid and cursor (`cursor.take()` consumes prepaint state, so paint cannot replay without prepaint). Dep: session content generation (none exposed today), active session id, focused, cursor_visible, settings, theme, window-space bounds, rem/scale. fin (hardest in scope). Test: output arrives while idle; type after unrelated re-render; IME; scroll; select after dock move; font setting change; resize reflows; two frames without prepaint must still paint the cursor.

### Group D-G: plugin code_editor
- D27 `src/script_editor/remote_carets.rs:18` canvas overlay. Pt: display prefs (global), `TextEditor.peer_cursors(path)`, **another view's layout** (`view.byte_window_rect`, scroll position, line layout) read at paint time, bounds. No effects. Dep: peer cursor revision, document revision, the editor view's scroll/wrap/zoom state, prefs, bounds. If only the WgpuiEditorView re-renders, the overlay is a sibling in the parent and will not repaint. fin. Test: two-peer session, scroll the editor with no peer movement; type above a remote caret.

### Group D-H: plugin input_plugin / splines / physics (separate repos, can split further)
- D28 `input_plugin/src/editor/action/preview.rs:102` canvas. Pt: seconds, grid colour, captured `paint` closure, bounds. mech. T-eq.
- D29 `splines/editor/src/level_editor/preview.rs:48` canvas. Pt: curve samples/points, settings (plane, show_*, line_width, selected_point), colours, bounds. mech. T-eq drag a point.
- D30 `physics_plugin/src/editors/layers/graph.rs:128` canvas. P returns bounds only. Pt: edges, self list, selected, n, colours. mech. T-eq select layer / focus toggle.
- D31, D32 `physics_plugin/src/editors/material/preview.rs:246, 374` canvases. Pt: a computed `plot` object + bounds. mech (dep = plot inputs: material, partner, slope). T-eq drag sliders. Whether the plot animates by time: not checked.
- D33 `physics_plugin/src/editors/rig.rs:524` canvas. Pt: skeleton, bodies, theme, bounds. mech. T-eq edit body radius.

### Group D-I: plugin matter_editor
- D34 `src/canvas/viewport.rs:526` cursor overlay canvas. Pt: `cursor_win` (window coords), brush radius (document lock: tool size * zoom), painting flag, theme; **writes** `element_origin` (mouse to canvas mapping, :173) and `element_size` (used by render at :643 for the wgpu frame), and `on_next_frame` notify when size changed. render() also renders the wgpu surface itself and requests frames. Dep: cursor, radius, painting, theme, window-space bounds. fin (stale size = wrong brush position). Test: resize then paint; T-move then click; brush size change with mouse still.

### Group D-J: plugin mocap
- D35 `editor/src/panels/scene.rs:283` canvas. Pt: `drawn` skeleton/pose, palette, bounds. mech. T-eq playback advances.
- D36 `editor/src/panels/timeline.rs:248` ruler canvas. P: writes `lane_bounds` (zoom/scrub maths :117,:137,:405). Pt: ticks, markers, playhead, colours. fin (width feeds render: frames_per_px). Test: resize then scrub; playhead moves.
- D37 `editor/src/panels/timeline.rs:323` per-row lane canvas (virtualised rows). Pt: take Arc, channel, range, first_frame, frames_per_px, playhead, colours. mech; test row reuse while scrolling + playhead.
- D38, D39 `editor/src/panels/viewport.rs:188, 190` skeleton and keypoint overlay canvases over the video surface. Pt: joints/bones, mirror, accent; tiles (index, count, video size, points), bounds. mech (data changes every frame while live). T-eq with synthetic source.

### Group D-K: plugin skm_editor
- D40 `editor/src/anim_editors/views/blend_space_view.rs:269` canvas. P: writes `plot_bounds` (read :152-196). Pt: asset, sample/preview state, theme, bounds. fin (bounds). Test: T-move then drag a sample.
- D41 `anim_editors/views/montage_view.rs:337` measure canvas: P writes `origin` (pointer to time, :172,:176); Pt no-op. Dep: window origin, **including horizontal/vertical scroll of the parent** (scroll = transform-only). fin. Test: scroll timeline, then click ruler; time must match.
- D42 `anim_editors/views/montage_view.rs:839` section link arrows. Pt: link geometry, bounds. mech.
- D43 `anim_editors/views/skeleton_canvas.rs:62` shared helper (5 call sites). P: writes caller's bounds Cell (click picking). Pt: projection, colours, overlays, rings, selected. fin (bounds). Test: T-move then pick a bone.
- D44 `rendering/timeline/panel.rs:1124` driver canvas. P: writes `canvas_origin/size`, creates/drops wgpu surface (device lost), notifies. Pt: reads panel + editor entity (rows, scene, scroll_x, palette), renders into the surface and swaps. Dep: editor revision, panel view state, size, surface/device identity; safest "always run when panel renders". Also `render` pushes scroll_y into the gutter entity (cached view). fin. Test: scrub/scroll/edit keys redraw; resize; idle then playback; device loss not testable.
- D45 `rendering/viewport/panel.rs:1117` driver canvas. P: writes `last_origin/last_size` (ray picking, label layout in render), surface create/drop. Pt: camera, geometry, gizmo, options into surface. Same dep/test as D44 with camera orbit and animation playback. fin.

### Group D-L: plugin sprite_editor
- D46 `editor/src/gpu/mod.rs:543` `surface_element` canvas, used 4-5 times (canvas.rs:339, palette.rs:95, timeline.rs:760,848). Pt: `view.prepare(bounds)` + caller's `paint` closure (GPU draw, reads document; callers' closures not audited), requests another frame until final. Effects: view records its placement (used for input; not traced). Dep: document revision + tool/selection/zoom state per caller, bounds, surface identity; "not final" = never cache. fin. Test: paint a pixel, pan/zoom, switch frame, playback, palette edit, resize.

### Group D-M: plugin meshes/plant (repo of plugin meshes)
- D47 `plant/editor/src/mockup.rs:455` measure canvas: P writes wipe bounds Cell (:436). mech. Test: drag wipe after resize.
- D48 `plant/editor/src/preview.rs:986` canvas: P writes `self.bounds` (aspect for camera, ray picking :608,:614). Pt: gizmo dots computed at render, bounds. fin (bounds). Test: T-move then click gizmo; orbit moves dots.

### Group D-N: plugin ui_editor
- D49 `src/editor/designer/mod.rs:339` canvas. P: writes `bounds` Cell (pointer mapping :132,:138; render_tests.rs:63). Pt: `overlay::paint_designer(bounds, &data, window, cx)`: data captured at render (selection, guides, frame; exact fields not audited). fin. Test: T-move then select; pan/zoom; drag-over guides.

### Counts (my scope)
- `impl Element for`: 2 (D1, D26).
- `canvas(` uses: 45 (editor 22, plugins 23). Plugin grep also hit `default_pipelines/src/lib.rs:115` and `sprite_editor/format/src/edit.rs:111`, which are text, not uses.
- State-writing `on_frame` hooks: 2 (D14, D20). No `on_prepaint` / `on_children_prepainted` / `on_boot` uses found in scope.
- Items: 49. Canvases/hooks that write state during prepaint/paint: D4-D12, D14-D16, D19-D21, D23, D25, D34, D36, D40, D41, D43-D49. Listener-registering paints: D1, D19, D24, D26.
- Not audited: callers' paint closures in D28/D46/D49, D31/D32 plot internals, crate-external `on_next_frame`/`request_animation_frame` view loops (mocap editor.rs:251, asset_viewer workspace.rs:95, sprite panel.rs:847, loading screen).

### Stale-content hazards, worst first
1. Window-space bounds captured in Cells/listeners (D19, D20, D21, D26, D34, D36, D40, D41, D43, D48, D49): a transform-only move or scroll that skips prepaint/paint leaves clicks and drags offset, with correct-looking pixels.
2. GPU surfaces drawn from paint (D16, D44, D45, D46): inputs live in entities/RefCells the node cannot see; a "props unchanged" skip freezes the picture.
3. Paint reads another object's state (D27 remote carets reading the editor view's scroll; D25 and D16 reading Rc<RefCell>; D26 reading the PTY session): no dependency signal exists today.
4. Measure-then-notify loops (D4-D12, D23): P must re-run when its *consumer* dropped the value (D5-D11 map removal) or when only scroll changed (D12).
5. Window listeners registered per paint (D1, D19, D24, D26): must be node-owned, with captured values refreshed.

