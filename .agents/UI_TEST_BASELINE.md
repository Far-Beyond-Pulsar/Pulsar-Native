# UI test baseline (before the retained-rendering refactor)

Recorded 2026-12-19 for `.agents/UI_REFACTOR_PLAN.md`. Later runs compare with this. Pass/fail and window smoke only: **no frame timings or counters were recorded here**.

## What was tested

| Thing | Revision |
|---|---|
| Framework (wgpui) | `2420c1d848` (committed HEAD), worktree `D:/GitHub/wgpui-baseline` |
| Component framework (the engine's submodule) | `8553e76`, copy in `D:/GitHub/ui-baseline-work/wgpui-component`, plus `crates/ui/wgpui-base` from Pulsar HEAD |
| Motion (`D:/GitHub/WGPUI-Motion`) | `b0f3d51`, copy in `D:/GitHub/ui-baseline-work/WGPUI-Motion` |

Toolchain 1.99.1 MSVC, Windows 11, debug profile. All builds: `CARGO_TARGET_DIR=D:/cargo-target/pulsar-1`, `nice -n 10`. The framework's `.cargo/config.toml` (`-C prefer-dynamic`, `+crt-static`) was in effect for all three (copied to `ui-baseline-work/.cargo`). Logs, screenshots and scripts: `D:/GitHub/ui-baseline-work/{logs,shots,scripts}`.

## The framework does not build as checked in

| Problem at HEAD | Workaround used (baseline worktree only) |
|---|---|
| Dev-dependency `helio-default-passes` no longer exists at the pinned Helio rev: `cargo test` fails at resolve | Renamed to `helio-default-graphs` in `Cargo.toml` |
| Library does not compile without `flamegraph` (`set_texture_exports` is cfg-gated, its callers are not) | `--features inspector,flamegraph` |
| Lib test `virtual_list_keeps_a_wheel_burst...` lacks an `InteractiveElement` import | Added it (`src/elements/list.rs`) |
| Example `wgpu_surface` imports `helio_default_passes` | Import renamed, only to see it run |
| DLL fixture cannot compile (no `flamegraph`) | Features added in `tests/dll_fixture/Cargo.toml` |

The patch is saved as `ui-baseline-work/baseline-harness.patch` (lock files left out).

## 1. Framework tests

```sh
cd D:/GitHub/wgpui-baseline
export CARGO_TARGET_DIR=D:/cargo-target/pulsar-1
F="--features inspector,flamegraph,test-support"
nice -n 10 cargo test --no-fail-fast $F --lib --tests
GPUI_STRESS_SECONDS=15 nice -n 10 cargo test $F --test dll_ui_stress -- --ignored --nocapture
```

| Target | Result |
|---|---|
| lib (`src/gpui.rs`) | **414 passed, 2 failed, 1 ignored** (85 s) |
| `action_macros` | 1 passed |
| `dll_boundary` | **all 11 fail** |
| `dll_ui_stress` | ignored by default; with `--ignored` it **fails** |

Failures:

- `elements::list::test::virtual_list_keeps_a_wheel_burst_then_releases_at_its_edge` (`list.rs:1510`, `outer.offset().y < px(0.)`). Fails alone too.
- `window::test::a_trackpad_flick_coasts_until_it_stops_or_is_pressed` (`window.rs:10249`, content moved 0 px). Fails alone too.
- `dll_boundary`, each run separately with `--exact`: `building_without_an_active_scope_is_rejected_rather_than_leaked`, `each_thread_routes_plugin_allocations_to_its_own_arena`, `hundreds_of_load_unload_cycles_leave_nothing_behind`, `plugin_attaches_to_the_host_runtime_and_detaches_on_unload`, `plugin_destructor_panics_are_contained_and_reported_by_the_host`, `plugin_elements_land_in_the_host_arena_without_a_plugin_scope`, `plugin_owned_arenas_nest_inside_the_host_scope`, `randomized_frames_with_reloads_and_chunk_growth`, `thousands_of_frames_leave_every_heap_exactly_where_it_started`, `two_plugin_copies_and_the_host_share_one_runtime`, `unloading_a_plugin_with_live_elements_orphans_them_instead_of_crashing`.
- `dll_boundary` and `dll_ui_stress` abort with `0xc0000409`, "tagged allocator: freed a block no tagged allocator produced". Likely cause, **not verified**: `-C prefer-dynamic` shares `std.dll`, which the tests' tagging global allocator does not expect. So these tests currently say nothing either way.

The DLL tests build their fixture into `wgpui-baseline/target/dll-fixture`, not the shared target.

## 2. Component framework

`ui-baseline-work/Cargo.toml` is a generated workspace (the component's workspace dependencies, `gpui-ce` pointed at `../wgpui-baseline`, lock file seeded from Pulsar's). To test a changed framework, edit that path and the one in `wgpui-base/Cargo.toml`.

```sh
cd D:/GitHub/ui-baseline-work
export CARGO_TARGET_DIR=D:/cargo-target/pulsar-1
F="--features ui/inspector,ui/flamegraph,ui/tree-sitter-languages,ui/chat-components,ui/collab"   # the engine's set
nice -n 10 cargo test --no-fail-fast -p ui -p wgpui-base -p ui-macros -p collab -p collab-derive $F --lib --tests
nice -n 10 cargo build -p ui $F --examples --keep-going
D:/cargo-target/pulsar-1/debug/examples/collab_demo.exe --selftest   # needs the toolchain bin and target/debug{,/deps} on PATH
```

**Tests: 1323 passed, 0 failed, 3 ignored** (ui lib 305, wgpui-base lib 333; `cached_scrollable_panels` takes 45 s). `collab_demo --selftest` passes. All 3 examples compile, open and stay up:

| Example | Exercises |
|---|---|
| `panel_canvas_gallery` | Panel Canvas slots, drag and resize handles, nested canvases, a viewport HUD layout (fake scene) |
| `collab_demo` | Text inputs, buttons, presence markers, timers, three panels |
| `button_custom_hover_active` | Button hover/active styles; opened with the inspector element tree showing |

There is **no widget gallery** for the component library.

**Sibling `D:/GitHub/WGPUI-Component`** (`a5808e7`): an ancestor of the submodule, 136 commits behind. It pins framework `277ecec` (the submodule pins `1516723`), has only `ui` and `ui-macros` (no `collab`, `collab-derive`, `ui_dylib`), no `panel_canvas`, and one example. It was not built; do not use it as the reference.

## 3. Motion framework

Against the baseline (in the copy):

```sh
cd D:/GitHub/ui-baseline-work/WGPUI-Motion
export CARGO_TARGET_DIR=D:/cargo-target/pulsar-1
P='patch."https://github.com/Far-Beyond-Pulsar/WGPUI".gpui-ce.path="D:/GitHub/wgpui-baseline"'
nice -n 10 cargo test --no-fail-fast --config "$P" --features wgpui/flamegraph,wgpui/inspector
nice -n 10 cargo build --examples --keep-going --config "$P" --features wgpui/flamegraph,wgpui/inspector
```

- **Against the baseline: 105 tests and 8 doc tests pass, 0 fail** (14 doc tests ignored). Without the `flamegraph` feature it does not compile (framework problem above).
- **On its own pin `5ab60ab` (`cargo test --no-fail-fast`, lock file from HEAD): the same, all pass**, no features needed.
- All 16 examples compile, open and stay up: `buttons cards charts dashboard gallery inputs lists loaders modals navigation physics_lab shell theme_switch timelines toasts story`. They exercise implicit transitions, springs, timelines, enter/exit presence, hover/press, an animated list, div-based modals and toasts. `story` is one app with a sidebar and a page per topic (the best single smoke app).

## 4. Framework examples

```sh
cd D:/GitHub/wgpui-baseline
nice -n 10 cargo build --examples --keep-going --features inspector,flamegraph
```

**40 of 41 declared examples compile as checked in**; `wgpu_surface` does not. `karaoke_multiline.rs` and `prelude.rs` are not declared (`autoexamples = false`). All 41 (with the `wgpu_surface` import fixed) were still running with a window after 7 to 20 s (`karaoke_*`, `text_gradients`, `interactive_elements`, `async_tasks` need more than 7 s to show one). Nothing was clicked or typed: "opens" is not "works".

Broken or suspect at baseline, so not regressions later:

| Example | Seen |
|---|---|
| `wgpu_surface` | Panics: Helio's `VoxelMesh Extract` shader fails in FXC (`render_context.rs:557`); window stays white |
| `gif_viewer`, `svg`, `image_loading` | Black, blank, "?" placeholders. Assets moved to `examples/legacy/...`, the examples still look under `examples/...` |
| `paths_bench` | Black window in the capture at 7 s and 20 s; cause not looked into (may be a capture limit) |

What they cover:

| Area | Examples |
|---|---|
| Layout, style, text | `layout styling text text_gradients karaoke_text karaoke_app emoji_display gradient pattern shadow opacity` |
| Lists | `uniform_list smooth_scrolling` (`uniform_list`), `virtual_list` (`vlist`), `data_table` (`uniform_list`, 10k rows) |
| Scrolling | `plain_scroll_10k` (10k rows, not virtualised), `scrollable` (nested, both axes), `data_table` |
| Animation | `animation karaoke_app gif_viewer paths_bench` |
| Input, focus | `input` (the only `EntityInputHandler`), `tab_stop focus_visible` |
| Events, drag and drop | `interactive_elements mouse_events` |
| Async updates | `async_tasks` |
| External surface | `wgpu_surface_basic` (one), `_quad` (four), `_stress` (many; the best stress app), `wgpu_surface` (Helio, broken) |
| Windows | `window window_positioning window_shadow on_window_close_quit` |
| Other | `hello_world creating_components custom_drawing blur_showcase image_loading svg tree` (`tree` is deeply nested divs, not a tree widget) |

## Window smoke

```sh
pwsh -File D:/GitHub/ui-baseline-work/scripts/smoke.ps1 -ExeDir D:/cargo-target/pulsar-1/debug/examples -Names "a,b" -Cwd <project dir> -Shots <out dir> -Seconds 20
pwsh -File D:/GitHub/ui-baseline-work/scripts/sheet.ps1 -Dir <out dir> -Out <sheet.png>
```

It starts each program, reports alive/window count/panic, captures each window, and closes only the processes it started. The target's `examples` folder is shared by every build into it, so rebuild before a run. Baseline sheets: `shots/{framework,component,motion}-sheet.png`. Animated examples will differ between captures; they are for looking at, not pixel comparison.

## Other apps that could exercise it

The editor itself (the real workload: docks, hierarchy, properties, code editor, viewport surface). Outside this repo, these depend on the framework at their own pins and were **not built**: `D:/GitHub/Mockaco` (native view), `D:/GitHub/Pulsar-Installer`, `D:/GitHub/planetary-gear-simulator` (framework and component library), `D:/GitHub/pulsar_reflection` (`prims-gpui`), `D:/GitHub/graphy-anim-p4`.

## Coverage gaps: what a new test app needs

No example in any of the three uses `.cached(...)` views, `deferred` or `anchored`, which are central to what the refactor changes.

| Area | Now | Missing, to build |
|---|---|---|
| Retention | Lib tests only | Cached and isolated views, nested; a notify on a leaf; per-view render counters on screen; click right after a move without moving the mouse |
| Lists | `uniform_list`, `vlist`; variable-height `list()` has no example | `list()` with rows that change height, insert and remove at both ends, stick to bottom; component `list`, `virtual_list`, `table`, `tree` |
| Scrolling | Rows of plain text | Nested scroll containers with hover and clickable rows while scrolling, sticky header, scrollbar drag, trackpad momentum, scroll inside a dock |
| Docks | Headless tests only (`dock_load`, `tab_*`) | A `DockArea` app: split, drag tabs, resize splitters, zoom, hide tabs, restore a layout, pop out a window |
| Overlays | Panel Canvas gallery | Stacked overlays over a moving surface with clipping, opacity and backdrop blur; overlays updating at 10 Hz |
| Popups | `window` has a popup window button; Motion modals are plain divs | Component popover, menu, context menu, submenu, tooltip, hover card, select, combobox, dialog, sheet, notification: open, close, anchor near edges, focus return |
| Animation | `with_animation`, Motion | Animation inside cached views, lists and docks; interrupted animations; idle window draws nothing after they end |
| Text input | `input`, `collab_demo` fields | IME composition, selection drag, clipboard, multiline wrap, component code editor with a large file, caret blink without a full redraw |
| Drag and drop | Within one window | Reorder in a list and between docks, drag preview, scroll while dragging, files dropped from the OS, between windows |
| Live external surface | `wgpu_surface_*` (full frames, little UI) | A surface under docks, popups and overlays, resized and moved, while the UI thread is stalled on purpose (P1's gate), with frame pacing recorded |
| Measurement | None | Cost counters and frame timings printed or saved, scripted input for repeatable runs, headless screenshot comparison |

One "stress shell" app covering docks, lists, popups, inputs and a live surface, driven by a seeded script, would close most of these.
