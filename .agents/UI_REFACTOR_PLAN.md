# UI framework refactor: a frame costs only what changed

Status (2026-12-25): **P0 done; P1's compositor thread is built and off by default**
(`editor.ui.compositor_thread`, Windows, `UI_COMPOSITOR_DESIGN.md`). Written 2026-12-19. D1 (compositor
thread) and D4 (convert every custom element) approved 2026-12-19. See "The
unattended run" below for the others. Continues
`crates/ui/wgpui/docs/retained-layers.md` ("the retained design"), most of
whose phases have shipped. The decisions in section 7 are confirmed one at a
time; "The unattended run" lists the approved ones.

## 1. Goal

A normal frame does essentially no CPU work in the UI framework, including
while things are updating:

- Nothing changed in the UI (only the 3D viewport): the UI thread does
  **nothing**.
- A value changed (a counter, a hover, a progress bar): work proportional to
  that value, not to the window.
- The UI thread being busy never delays the viewport.

## 2. Where the time goes now

Recording `flamegraph_2026-12-19_17-28-40.pprec` (voxel-reference-project,
16.1 s), **before** the 2026-12-19 fixes (shared overlay tick, carried replay
records, skipped re-upload). Main thread, per presented frame:

| Kind of frame | Count | Mean | p50 | p95 |
|---|---|---|---|---|
| Re-present an unchanged UI | 997 | 4.4 ms | 2.7 ms | 11.8 ms |
| Full UI draw | 342 | 16.1 ms | 14.1 ms | 32.8 ms |

Mean self time inside a full draw:

| Work | ms |
|---|---|
| Recording layers (mostly element paint) | 3.96 |
| Layout (view rebuild and frame) | 2.27 |
| Draw bookkeeping (`wgpui: draw` self) | 1.73 |
| Prepaint | 1.82 |
| GPU submit, present, upload, renderer | 2.70 |
| **The editor's own `render()` functions** | **0.96** |
| Arena clear, paint, composite, sort, text, other | about 2.6 |

About 94% of a full draw is the framework, not editor code.

Viewport: 7.5 ms CPU (render thread), 6.7 ms GPU, 72 fps average, 11.2 ms
between frames with no UI rebuild in the gap and 22.1 ms with one.

## 3. Why it costs this much

What is already retained: layers, element instances (inside layers), GPU
slabs, isolated views. (Taffy nodes were kept too, but nothing ever reused one;
WGPUI #304 made them per frame again.) What still defeats them:

1. **The frame is the unit of ownership.** Hitboxes, listeners, dispatch nodes
   and text travel as ranges in per-frame arrays (the retained design's #97,
   never done). Every reuse has to copy or re-locate them.
2. **A change climbs the tree.** `cx.notify()` dirties every ancestor view
   unless a view opted into isolation, which is display-only (no buttons).
3. **Descriptions are always rebuilt.** A dirty view reruns `render` and
   `request_layout` for its whole subtree; reconciliation only skips prepaint
   and paint.
4. **Retention is opt-in.** A `div` without a layer gets little of it.
5. **One thread does everything.** The same thread builds UI, encodes, submits,
   presents and hands the viewport its frame.
6. **Two GPU paths.** Slabs exist beside the flat per-frame arrays, and a
   re-present still re-records the whole scene into the framebuffer.

## 4. Target design

### 4.1 A retained node tree

Every element has a node that lives as long as the element. The node owns its
style, layout node, primitives (in its own coordinates), hitboxes, listeners
and focus handles. A frame is not rebuilt and then partly reused; the tree
is edited. There are no frame-wide ranges, so `window/replay_records.rs`,
`invalid_reuse_range`, `reuse_prepaint`/`reuse_paint` and `Scene::replay` are
deleted rather than maintained.

`Render` and `div()` stay as they are. A dirty view's `render` produces a
description that is diffed into its nodes.

### 4.2 Changes stay where they happen

- A notify dirties one view. Ancestors are not visited.
- Layout is re-solved from the changed node up to the nearest **layout
  boundary** (a node whose size cannot depend on its children: fixed size,
  flex-basis panels, dock areas, scroll containers). Only a real size change
  goes further.
- A child view whose entity and inputs are unchanged is not re-rendered when
  its parent is.
- Invalidation is typed: transform (move, scroll), paint (colour, hover),
  text, layout, structure. Each does only its own steps.

### 4.3 Bindings for values that change often

An addition to the API, for the few places that need it: a text or style
property bound to a value updates its node directly, with no `render` at all.
Overlay numbers, progress bars, the status bar, the profiler counters.

### 4.4 One GPU path

Each node's primitives live in slabs. A change writes only its own range;
a move writes one transform. The flat per-frame arrays, their sort and their
upload go away.

### 4.5 A compositor thread

A thread that owns the swapchain and the retained GPU scene. The UI thread
sends it changes; it never waits on the GPU or on vsync. It composites the
viewport, scrolls and simple animations on its own, so a slow UI update leaves
the viewport and scrolling smooth.

To investigate in phase 0, not assumed: presenting the viewport as its own OS
composition surface (DirectComposition and the equivalents), which would take
the UI renderer out of viewport frames entirely.

## 5. Estimated frame times

**Estimates, not measurements.** Release build, this machine and scene. "UI
thread" is what a user's input and notifications wait behind; "compositor" is
the new thread's encode, submit and present.

| Frame | Now: UI thread | Target: UI thread | Target: compositor |
|---|---|---|---|
| Only the viewport changed | 4.4 ms | **0 ms** | 0.2 to 0.5 ms |
| A number or hover changed | 14 ms | **0.05 to 0.3 ms** | 0.3 to 0.6 ms |
| All overlays tick at once (10 Hz) | 14 ms | 0.3 to 1 ms | 0.4 to 0.8 ms |
| Scrolling a list | 14 ms or more | 0 to 0.5 ms (new rows only) | 0.2 to 0.5 ms |
| Dragging a dock splitter | 16 ms or more | 2 to 4 ms | 0.5 to 1 ms |
| Opening a large panel | 30 ms or more | 4 to 10 ms, once | 1 ms |

The "now" figures for single interactions are the full-draw figure; the
recording does not separate them.

Viewport pacing: with the UI out of the way, frames are bounded by the 3D
renderer (7.5 ms CPU, 6.7 ms GPU), about **7.5 to 8 ms, 125 to 130 fps** on a
display that fast, against 72 fps with uneven spacing now. Going below that is
renderer work, outside this plan.

What cannot reach zero: a change in structure or size has to be laid out.

## 6. Phases

Each phase ships behind an environment switch, keeps the old path until the
last phase, and passes its gate before the next starts.

| Phase | Work | Gate |
|---|---|---|
| P0 Safety net (**done**, `window/oracle.rs`; `dll_boundary` still aborts) | Make the framework's tests run as checked in (they do not: a stale `helio-default-passes` dev-dependency, features needed to compile, two failing tests, one that interferes with others). Frame-equivalence oracle, random stress, cost counters, screenshot baselines. New baseline recording with the 2026-12-19 fixes. | Suite green. The oracle catches the replay-range bug when it is put back. |
| P1 Compositor thread | Section 4.5 over today's scene. | With the UI thread stalled 50 ms on purpose, viewport spacing does not change. |
| P2 Node tree | Section 4.1. `Div`, text, svg, image, lists first; unmigrated elements are rebuilt as today. | Oracle clean. Re-running an unchanged view visits no descendant in prepaint or paint. |
| P3 Local change | Section 4.2. | Updating one card renders one view and lays out nothing outside its boundary. |
| P4 One GPU path | Section 4.4. | A hover uploads under 1 KB. |
| P5 Bindings and compositor motion | Section 4.3; scroll and animation on the compositor. | The overlays and status bar update with zero `render` calls. |
| P6 Delete the old path | Remove replay, flat arrays, switches, isolated views. | Budgets in section 8 hold in CI. |

P1 comes first because it removes what the user sees (the stuttering viewport)
without waiting for the rest.

### Scope: one pass (the user, 2026-12-19)

All of P0 to P6 is done in this effort; no phase and no item below is left for
a later refactor. Non-blocking problems found on the way are added to this list
and closed before the work is called finished.

- [ ] Ordinary (non-isolated) views update without their parent's `render`.
- [x] A composited layer's listeners keep the old hitbox ids, so a click before
      the next mouse move may be ignored (confirmed by
      `a_composited_layer_takes_a_click_before_the_pointer_moves`; fixed by
      `Window::adopt_layer_prepaint`).
- [x] A retained layer's texture bake dropped before drawing leaves stale
      pixels (`UI_COMPOSITOR_DESIGN.md`; the surface carries its content token,
      `a_dropped_texture_bake_is_baked_again`).
- [ ] Agents section reads the OS keyring inside `NavSidebar` render.
- [ ] `PluginManagerWindow::new_embedded` loads its catalog inside render.
- [ ] Framework tests run as checked in (part of P0).
- [ ] The viewport as its own OS surface: decided with a measurement, not left
      open.
- [x] Replaying a subtree does hash-map work for every nested owner; view keys
      hash a whole element id path. Key by `u64` (`replay_records.rs`).
- [x] An isolated view re-rendered in place rebuilds its nested cached views and
      instances instead of compositing them (`replay_records.rs`).
- [x] `instance_ranges` is looked up twice per reused child (`elements/div.rs`).
- [ ] `wgpui-base` resize handle: the active highlight appears never to
      persist (seen by reading; not reproduced).
- [ ] WGPUI-Motion: an element removed mid-animation seems to stay registered
      with the ticker (seen by reading; not reproduced).
- [x] Framework DLL tests (`dll_boundary`, stress) all abort. Not a framework
      bug: with `-C prefer-dynamic` `std.dll` allocates without the tests'
      `#[global_allocator]` (a 15-line program aborts the same way). With static
      `std` all 11 `dll_boundary` tests pass on the working tree; both targets
      are now compiled out under dynamic `std` (`gpui_dynamic_std`, `build.rs`).
- [ ] `gif_viewer`, `svg`, `image_loading` examples look for assets in the old
      folder; `paths_bench` is a black window (`UI_TEST_BASELINE.md`).
- [x] Stale hover: content moving under a still pointer keeps its old hover
      style until the pointer moves (`window/oracle.rs`; the harness no longer
      re-sends the pointer).
- [x] Stress shell (`D:/GitHub/ui-baseline-work/stress-shell`, seed 1): an
      isolated view's button stays highlighted after the pointer leaves, until
      `window.refresh()` (steps 33-34, 54-59; first after step 32, a press on it
      with no move). The in-place re-render now reuses the walk's hitbox ids and
      puts its listeners back (`window/isolated.rs`;
      `an_isolated_views_hover_follows_the_pointer_after_a_press`).
- [x] Stress shell, seed 1 step 21: a tooltip target under a resting pointer is
      not highlighted after a modal closes (headless and real window). A draw
      that changes what a still pointer hovers delivers one move after it
      (`Window::move_pointer_if_hover_moved`;
      `closing_a_modal_hovers_what_the_pointer_rests_on`). Real window not re-run.
- [x] Stress shell, seed 1 step 21: the modal's `ok` click registers in the
      reference pass and a real window but not in the headless replays. Real:
      the composited-layer lost click above; it comes back with
      `adopt_layer_prepaint` turned off.
- [x] A `.layer_keyed` layer replayed while its view rebuilds loses key
      listeners and can keep a stale focus style
      (`a_composited_keyed_layer_keeps_its_key_listeners`).

## The unattended run (the user, 2026-12-19, going AFK)

- Do all of it: every phase, every checklist item, every custom element.
- Test thoroughly: build testing apps, use the existing ones, then the
  component framework (WGPUI-Component) and the motion framework
  (`D:/GitHub/WGPUI-Motion`, pins its own wgpui rev: test it with a
  `--config` patch, not by editing it). Only then build the engine and
  measure.
- Open trade-offs (D2, D3, D5 and the compositor list): coordinator picks
  the default with no visible change or added cost, makes it switchable and
  lists it in the final report for the user to overturn.
- Sonnet for light work, Opus only for finicky work. One agent edits the
  framework at a time. No commits, no pushes.
- Snapshots of uncommitted work: `D:/ui-refactor-snapshots/`.

## 7. Decisions to confirm (one at a time)

| # | Decision | Cost |
|---|---|---|
| D1 | Add the compositor thread | The largest single piece of complexity; thread-safety work in the renderer; input can be one frame ahead of what is shown |
| D2 | Keep the UI in retained textures around the viewport | About 15 MB per window-sized texture at 1440p; backdrop blur over the viewport needs a fallback |
| D3 | Add bindings (4.3) | A second way to show a value; editor code must opt in |
| D4 | Custom elements must describe what they depend on to be reused | 71 `Element` impls and 149 `canvas` calls to convert (43 and 84 production outside `wgpui`): `UI_ELEMENT_INVENTORY.md` |
| D5 | Stop blocking on vsync (mailbox present) | **Confirmed 2026-12-25 and built** (`UI_COMPOSITOR_DESIGN.md`, "As built: presentation without waiting"). More GPU work and power; `viewport.max_fps` limits it |

## 8. How it is kept from breaking

No plan can guarantee nothing breaks. These make a break show up in a test:

- **Equivalence oracle:** after every step, the edited tree must match one
  built from scratch: primitives, clip, order, hitboxes, listeners, focus
  order, accessibility tree.
- **Random stress:** seeded sequences of notify, resize, scroll, hover, open
  and close, checked by the oracle. Failures replay from the seed.
- **Budgets as tests:** counts, not timings (views rendered, nodes visited,
  layout nodes solved, bytes uploaded), so CI is stable.
- **Screenshot comparisons** of the editor's main screens through the headless
  renderer.
- **Kill switch** per phase until P6.

Not covered by the above, needing hands-on checks: IME, drag and drop between
windows, platform differences (only Windows is testable here), GPU drivers,
device loss.

## 9. Unverified

- Every target in section 5.
- Whether the OS composition route works with our wgpu fork and backends.
- How much the profiler's own recording and window add to these numbers; P0
  records with and without the profiler window.
- The 2026-12-19 fixes' real effect: no recording yet.
