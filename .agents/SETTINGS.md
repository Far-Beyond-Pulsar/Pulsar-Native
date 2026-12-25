# Settings

A setting that something in the open scene takes the place of says so under its
row: whoever applies the override publishes it to `pulsar_settings::overrides`
(setting, object name, value in effect) and the Project Settings window reads it.

How settings are registered, stored, shown and read. Code: `crates/third-party/pulsar-config`
(the database), `crates/core/pulsar_settings` (registrations), `crates/core/engine_state`
(`settings`, `plugin_settings`: files), `crates/editor/ui_settings` (the windows),
`crates/editor/ui_common/src/appearance.rs` (appearance applied to the theme).

## Namespaces and who may register

Every setting lives in one `pulsar_config::ConfigManager` (`engine_state::settings::global_config()`),
under a namespace, an owner path and a key.

| Namespace | What | Registered by | Saved in | Edited in |
|---|---|---|---|---|
| `editor` | the editor's own settings, for every project | core (`pulsar_settings::editor`) and plugins (`pulsar_settings::plugin::PluginEditorSettings`) | the editor config dir (`GlobalSettings`) | **Editor Settings** |
| `project` | the open project's settings | core (`pulsar_settings::project`: `graphics`, `renderer_device`, `streaming`, Helio's `rendering`) and plugins (`ProjectSettingsRegistration`, `SettingsGroupRegistration`) | `<project>/.pulsar` (`ProjectSettings`) | **Project Settings** |
| `plugin` | a plugin's own groups | plugins: `pulsar_settings::plugin::PluginSettings`, and groups the host derives (`SettingsGroups`: every language server's) | `<project>/.pulsar/plugin/<owner>.toml`, only the keys the project overrides (`engine_state::plugin_settings`) | **Project Settings** |

A plugin's **editor** settings are a person's own preferences for its tools (the terminal's font, a
snap distance), the same in every project; what a project decides stays a `project` or `plugin`
setting, and a game never sees editor ones. Register them with `PluginEditorSettings` from the
plugin's root `build` and read them with `pulsar_settings::plugin::editor_handle(origin, id)`;
only a plugin's root package resolves to the plugin, so a sub-crate that reads them takes the
root's origin (`skeletal_animation_editor::settings::registration`). They register behind the
plugin gate under the owner `<plugin id>` and load their saved values as they register
(`GlobalSettings::sync_plugin_settings`: at startup, when a project activates, and when Editor
Settings opens), since a plugin can arrive or be enabled again after the startup load.

A renderer setting a plugin adds is a `helio_settings::Group` registered with
`SettingsGroupRegistration` (Helio owns every host setting's description, see the
`helio-architecture` skill); a plugin's other project settings use `ProjectSettingsRegistration`
(the materials' `texture_sampling`) or `PluginSettings`.

What a `helio_settings::Setting` can say besides its label, range and default (functions around the
setting: `advanced(display_pixels(number(...)))`), all generic, none naming a kind:

| Function | Meaning | In the window |
|---|---|---|
| `live`, `live_then_rebuild`, `after_restart` (none: rebuild) | when a change shows (`Applies`) | a setting that rebuilds the renderer, itself or through what follows it, ends its description with "Takes some seconds to apply"; while a renderer rebuilds, a line under the title bar says so (`rendering::rebuilding`) |
| `advanced` | few people need it | its section stands last on the page, in the tree under **Advanced**, behind a "Show Advanced Settings" button; a search shows it |
| `display_pixels`, `metres` | the unit | "In display pixels." |
| `only_when(key, "a|b", ..)` | does something only while a sibling has one of these values | shown as text meanwhile (`enabled_when`), with a line naming the sibling it waits for; `level_editor_set_session_setting` answers `in_effect: false` with the same `note` (`pulsar_settings::project::no_effect_note`) |
| `following(Follows { group, key, values }, ..)` | a choice (the driver, in any group) gives it a value per option | shows the value in effect and "Set by <choice>: <option>"; changing it turns the choice to Custom |
| `replaces(key, unit, ..)` | an older project stores it under `key`, in `unit` | - |

**Choices that lead other settings.** While the driver has an option the follower lists, the follower
has that option's value and its stored one waits; under `custom` (or with the driver's plugin disabled)
it has its own. Drivers chain. So: read a group with `project_settings::resolved` or one value with
`pulsar_settings::project::rendering::in_effect`, never `global_config().get`, and write with
`rendering::set` (`engine_state::settings::renderer_settings`), which turns the drivers above to Custom
and keeps every other follower at the value it had. A change made for a while (a preview) is put back
with `rendering::Held`. A follower's default must be what its driver's default gives
(`HostValues::faults`, tested over every plugin in `plugins/installed/tests/foliage_settings.rs`).

**Older files.** `ProjectSettings::load_all` reads the groups' files together and passes them through
`helio_settings::upgrade` once a load, logging each change: a replaced key is converted (render pixels
to display pixels at the scale the project's `rendering` file gives; Automatic counts as `render_scale`),
a value out of range is clamped (before, the validator dropped it without a word and the default
applied), and a stored value that a choice not in the file would cover turns that choice to Custom, so
it keeps its effect. The next save writes the new keys and removes the replaced ones. A choice at its
default is written when settings under it hold values of their own: that is how the file says which counts.

`pulsar_settings::project::owner_origin(owner)` names the plugin whose registration added a
project owner (`None` for the engine's own); the Project Settings window files the owner under
that plugin.

The editor loads the open project's `project` files in `publish_project_path`
(`ui_core::app::construction`), before the level editor and its renderer exist. A host that
opens a project must load them: unloaded, it runs on schema defaults. When saving from Project Settings, only values that differ from their registered defaults are written to disk; unchanged defaults are omitted so they can pick up future engine default changes (see issue #2222).

A setting is registered only when something reads it. Before adding one, add its reader; when
the reader goes, the setting goes.

For a local project, the file index watcher reloads each registered `plugin` group's TOML
after an external save, including replacement by rename. The project override wins over the
default. Removing a key or deleting the file restores defaults for the removed values. An
unsaved edit in the editor takes precedence for that group. The previous values survive
malformed TOML or a validation error such as invalid JSON in a language server's
`initialization_options`. Only changes to effective values notify the group's listeners.

A setting a plugin's runtime reads (physics, audio, input, screen UI, motion capture) is a
`project` one: `ProjectSettingsRegistration`, with the plugin's own module holding the schema,
the typed config and its `from_config`. Each such module tests that the schema's defaults are
the config's and that every key changes it. A reader that applies changes while running holds a
`pulsar_settings::project::Watch` on its owner: it reports a change once (and the first time it
is asked), so nothing reads the database every frame without one.

A renderer config built from a plain `project` owner, not a settings group (the materials'
`texture_sampling`), declares it with `rendering::RendererOwnerRegistration`: a change then
rebuilds the render graph, as a group's change does.

## Translating static text

Schemas and `helio_settings` groups hold plain English strings. A plugin with a `locales` folder can
key translations by that English text and register them from its root `build` with
`pulsar_plugins::translations!(p)`: the settings windows then show its labels, descriptions, pages,
dropdown options and placeholders in the current language (`ui_settings::utils::model::localize`),
and the Properties panel does the same for property category headings. The Blueprint Add menu's
category headings (`blueprint_editor`'s `canvas_profile::show_categories`) and the NPC behavior
cards' titles (`npcs/editor`'s `behavior::shown`) are looked up the same way, by English text; node
names are function names and stay as written. Keys and stored values stay English. A schema built
with `t!()` needs none of this, but keeps the language it was built in.

## The windows

`ui_settings` has two windows over one `SettingsScreen`:

- **Project Settings** (`ProjectSettingsWindow`, `"ProjectSettingsWindow"`; the Project menu,
  the app menu's Project Settings, the language server footer's "Settings..." which opens a
  plugin's page): the engine's project pages at the top level (Graphics, Renderer Device, Rendering,
  Streaming), then a **Plugins** folder with one page per enabled plugin that has settings
  (its project owners and its `plugin` groups together).
- **Editor Settings** (`EditorSettingsWindow`, `"EditorSettingsWindow"`; the app menu's Editor
  Settings, the command palette): one page per engine `editor` owner, then a **Plugins** folder with
  one page per plugin that has editor settings.

The navigation tree is at most four levels deep: the Plugins folder, a plugin's page, a setting
group (owner) of that page, the group's sections. A section is a schema `page` (the text after
the last ` / `; advanced settings of a page are a section of their own); a page with one section lists none under it. A group level appears on a page
with several owners, for an owner with two or more sections; an owner with one is a single row
(`<group>: <section>`). Clicking a group opens it at its first section. The tree is a `uniform_list` over the flattened visible rows
(`utils::model::tree_rows`). The page is a `gpui::list` with `measure_all`: each row (page
header, section heading, setting) is measured, so a long description makes its row taller
instead of overlapping the next, and a section jump scrolls to the heading's measured row (on
another page, after that page's first layout). Scrolling highlights the section in view.

Search filters both: a page or section whose title matches keeps all of it, otherwise only the
matching settings (label, key, description) stay, and every folder opens.

**Changed from default**, the checkbox under the search box, keeps only the settings that differ from their default,
over every page and with the advanced ones: what an old project still stores. The list is made when it is checked (or
the search changes), so a setting reset from it stays in view until then. **Reset all**, beside the
checkbox while a listed setting still differs, puts every setting in the list back to its default (with a search, only
what the search left). It asks first and names the settings (`handlers::reset_all`); like any other change it is
written by Save and undone by closing without saving.

Controls by `FieldType`: switch, dropdown (over string or integer values), slider (a range of 200
steps at most, written when the mouse button is released; a longer range is a number input), number input
(clamped, stepped; integers stay integers), text input (a list is comma separated), color
picker. A text, number or color control's editor state is held per setting (namespace, owner,
key), never per row index. A changed setting shows a dot and a reset button. Settings tagged
`TAG_REQUIRES_RESTART` say so. Save writes the window's files (the editor's, or the project's
and its plugin overrides).

**Appearance** (`editor.appearance`) applies live through
`ui_common::appearance`. Light and dark mode each keep a theme choice from the
shared theme library. Typography lists the families available to GPUI on the
current platform. Appearance also controls window materials, reduced motion,
hover tooltips, dock tabs, and main-window chrome. The pop-out light/dark
shortcuts use the same theme preferences. Open Editor Settings with `Ctrl+,`.

**Code Editor → Typography** uses the same font catalogue and applies its own
font family, size, and extra line spacing to open source and diff panes via the
shared `CodeFont` app global. The source renderer uses fixed-width columns,
so monospaced fonts give the most consistent caret and selection alignment.

**Code Editor → Background** uses the EngineFS picker for a machine-local
image. Blur and transparency apply to open source and diff panes when the
slider is released. Resetting Background Image removes the image. Save keeps
the settings for future sessions. The loader streams the image with a decoded
memory limit and prepares blur and alpha on a worker when the settings change.
The editor paints the result as an image behind the document. The setting
shows decode errors beside the image button.

## In a built game

The packager ships `<project>/.pulsar/project/*.toml` (`pulsar_content::ENGINE_SETTINGS_DIR`) and a
game loads them in `pulsar_game::standalone::prepare_engine`, so Project Settings apply to the game
as they do in the editor. `editor` and `plugin` namespace values are not shipped: a setting a game
reads is a `project` one.
The file a `project` setting names ships too when the setting's field is
`FieldType::PathSelector { directory: false }` (physics' `collision_layers`): cooked as a level's
assets are, with a warning when there is no such file (`pulsar_package`, `saved_settings`).

The pack step saves the project before it cooks (`ProjectSettings::save_changed`,
`ui_build::runner::pack`): settings edited in Project Settings but not saved yet still reach the
game, and a build that changed nothing writes nothing.

Two engine settings are deliberately mounted twice because they are two decisions, not one value
(`pulsar_settings::renderer_device`, one schema registered under two owners):

| Mount | Whose | Read by |
|---|---|---|
| `editor.renderer` | this machine's editor | the editor's device, created at startup before any project is open (`engine::startup`, `DevicePolicy::editor`) |
| `project.renderer_device` | the device a build runs | a game, after `prepare_engine` loaded the project (`DevicePolicy::project`) |

Both provide the graphics backend, GPU preference, hardware ray queries, static BLAS build,
Video Memory Blocks (`memory_blocks`: how much the device takes from the driver at a time, small by default) and
maximum frame latency. `engine_state::settings::DevicePolicy` reads one mount and the host passes it
to `render_runtimes::request_engine_device`: nothing inside the device factory reads a namespace, so
a game can never be created with (or default because of) the developer machine's editor settings.

When Hardware Ray Queries differs between the two mounts, the editor and a build do not look alike:
without it no ray meets a mesh, so sky light passes through walls and interiors come out brighter.
The Problems panel lists that (`ui_core/src/app/findings/device.rs`).

## Startup compatibility notice (`editor.compatibility`)

`dismissed_issues` (comma-separated issue ids, page Startup) is what the notice's "Don't show this
again" writes: an issue of `ui_loading_screen/data/known_issues.json` listed there no longer opens
the notice, any other still does. A scripted run skips the notice without saved settings with
`--skip-compatibility-notice` or `PULSAR_SKIP_COMPATIBILITY_NOTICE=1`; the matched issues are logged.

## The Game page (`Pulsar/project.json`)

The Project Settings window's first page, **Game**, edits two keys of the project file the game reads,
not the settings database: **Default Level** (`startup_level`; absent shows the level that would load,
marked "(default)"; None writes `""`, "no level"; reset removes the key) and **Game Instance**
(`game_instance`; a class folder; None or reset removes it). Both are asset pickers
(`ui_common::AssetPicker` in a popover, with a None button); the game instance picker offers only the
class folders that implement the Game Instance trait (`utils::game::game_instance_classes`, from the
project's trait index). Edits are staged like other settings (changed dot, reset, Save bar); Save
re-reads the file and writes only the keys edited, keeping every other key (`utils::game::GameSettings`,
`pulsar_content::edit_project_file`). What the keys mean: `GAMEPLAY.md`, "The game instance and level
switching".

## What makes a setting

A setting is registered only when it has all four: a control with a default, code that reads it and changes what it
names, a place where it is saved, and an answer for a missing or invalid value. No placeholders for later.

Still old: `EngineSettings` (`crates/core/engine/src/settings/engine_settings.rs`), the TOML file from before this
system, still holds `editor` and `project` fields.

## Reading a setting

- Core: `global_config().get(ns, owner, key)`, or the owner module's consts.
- A renderer group: `project_settings::resolved(&GROUP)` and the feature's `from_settings`.
- A `plugin` group: `pulsar_settings::plugin::handle(origin, id)` (`get_*`, `on_change`).
- Editors a plugin provides get the `editor.code_editor` values in the
  `EditorSettingsSnapshot` of their `EditorContext`.

## Texture Quality (`project.texture_quality`)

The project settings page of texture groups and presets (`helio_component::texture_groups`, which
registers it with the engine's origin, so it is a top-level page, not a plugin's). `preset` is
auto (by device tier), low, medium, high, ultra or custom; each registered group (`color`, `normal`,
`data`, and any a plugin registers with `TextureGroupRegistration`) has four keys, `<group>_max_size`,
`_min_resident_mip_size`, `_mip_bias`, `_coarse_size`, and a fifth, `<group>_normal_format` (`bc7`, the default, or `bc5`: the compressed format that group's normal maps are cooked in, `helio_component::cooked_texture::NormalFormat`), which applies under every preset (it is a format choice, not a quality level) and is not tagged Custom-only. It has an effect since phase D1b: `bc5` uploads the group's normal maps as two-channel BC5 (on a device with `TEXTURE_COMPRESSION_BC`, for sizes of whole 4 x 4 blocks; anything else stays as before), the shared texture read rebuilds the third channel, and the mean-normal length that drives specular anti-aliasing is the constant 1 (BC5 has no alpha: bumpy distant normal maps keep a little of the shimmer BC7's alpha removed). A texture keeps the format it was loaded with: changing the key marks its source stale and it is loaded again; a source two groups claim stays BC7 unless both choose `bc5`. It saves no memory against BC7 (both are 16 bytes per block). The four sizes are editable only while the preset is Custom: a
setting tagged `enabled_when:preset=custom` (`pulsar_settings::project::ENABLED_WHEN_PREFIX`) is shown as
text by the window otherwise (it shows the value the project wrote for Custom, not the active preset's:
the window cannot show a derived value; the preset's description lists each preset's numbers). `-1` in a
key is "from Streaming" (built-in groups; `streaming.max_texture_size` and `coarse_texture_size`) or "from
the Medium preset" (a plugin's group): a project with no `texture_quality` file behaves as before and
nothing is written over it. `streaming.max_texture_size` also caps `max_size` under every preset, `auto`
included: the effective size is the smaller of the preset's and the cap, a preset with no limit (`ultra`)
gets the cap, and `0` there disables the cap (so High's 4096 and Ultra's no limit become the cap, 2048 by
default, unless the project raises it or sets it to 0). Under Custom the cap is the `-1` fallback for the
built-in groups and an explicit group key wins over it. Per-texture overrides (rules by glob, entries by path) are
`<project>/.pulsar/texture_groups.json`, read by `texture_groups::overrides`; the full format and
resolution order are in that module's docs.

## Viewport frame policy (`editor.viewport`, live)

These settings of the Viewport page decide how often a visible viewport draws (the policy itself is
`engine_backend::services::render_runtimes::PacingPolicy`, see `.agents/RENDER_RUNTIMES.md`,
"Frame policy"); they apply within a quarter of a second, with no restart:

| Key | Default | What |
|---|---|---|
| `max_fps` | 0 | The most frames a second a viewport draws. 0: no limit, as fast as the GPU draws them; the window shows the newest one and never waits for the display. The display's rate or less saves power |
| `reduce_unfocused` | true | Whether a visible viewport of a window that is not focused draws at `unfocused_fps`. Off: it is paced like a focused window (watching a second editor in a shared session) |
| `unfocused_fps` | 8 | Frames a second a visible viewport draws while its window is not focused. 0 pauses it until the window is focused again. A minimized window and a hidden tab always draw nothing |
| `ambient_fps` | 15 | Frames a second a focused viewport draws when only content that moves on its own changes (wind, water, particles). 0: full rate. A camera move, an edit or streaming content always draws at full rate |

`snap_typed_values` (default false; the Location snap popover's "Snap typed positions") rounds a position
typed into the properties panel (on Enter or on leaving the field) and stepped by its buttons to
`location_snap`, the step a gizmo drag already snaps to.
| `hidden_release_seconds` | 0 | Seconds a hidden level tab may stay hidden before its renderer's video memory is freed (the scene stays; showing the tab builds the renderer again, seconds). While above 0, tabs that start hidden build only when shown. 0 keeps every tab's renderer built (the default) |

## Texture streaming settings

Every tuning number of the texture path is a setting. Nothing here is a limit the code imposes beyond
the range a key is validated to (and the reader clamps to, since a value written into a project file
by hand skips the validator). A project with none of the keys behaves exactly as before: each default
below is the constant the code used when it was written, and the tests assert the numbers.

**One typed policy, one cached reader.** `pulsar_settings::project::StreamingPolicy`
(`project/streaming.rs`: `keys`, `defaults`, `ranges`, `StreamingPolicy::from_config`) is the typed
value of the `project.streaming` owner; `helio_component::texture_policy::current()` holds an `Arc` of
it and reads the database again only after the owner changed (a `pulsar_settings::project::Watch`
listener sets one atomic). The per-frame idle check of `texture_assets::reconcile_detail` calls
`texture_policy::changed()` (one atomic load); a read that finds other values moves the detail
generation, so every store looks at its bound textures again and a setting applies within a frame to
textures already bound. `texture_policy::database_reads()` counts the reads (a test asserts 20 000
idle frames make none). A setting's switch greys its dependants with `enabled_when:<key>=true` (the
window shows the value as text meanwhile; search still finds them). A dependant of a dropdown lists the values that enable it joined by `|` (`enabled_when:texture_demand_prediction=mip_trend|camera_view`; `pulsar_settings::project::enabled_by_siblings`).

### `project.streaming` (engine-owned; pages Textures, Asset Loading, Caches, Texture Demand, Texture Eviction, Texture Slots, Texture Advanced)

| Key | Default | Range | Reader | Applies |
|---|---|---|---|---|
| `texture_vram_budget_mb` | 3072 | 0 to 65536 (0 = none) | `texture_detail::rebalance` (bias), `texture_report`, eviction pressure | live (`apply_budget_change`: within a frame, no publish needed) |
| `asset_bind_budget_ms`, `asset_bind_max_per_frame` | 2, 8 | 0 to 50, 0 to 1024 (0 = none) | `texture_assets::frame_budget` (reconcile), and `engine_backend::scene::frame_asset_budget` | live (reconcile); engine_backend reads the database itself, see "Not yet cached" below |
| `texture_upload_budget_kb`, `texture_upload_budget_ms` | 4096, 1 | 0 to 262144, 0 to 50 | reconcile's upload backlog limit, `engine_backend::scene::frame_upload_budget` | live |
| `texture_demand_enabled` | true | switch | `submit_demand`, `feedback_delivered`, `reconcile_detail_within` (clears demands and revives vacated textures when it turns off), `scan_demand` | live. Off = the budget's bias decides alone, phase 1 behaviour |
| `texture_demand_margin_levels` | 1 | 0 to 8 | `texture_assets::demand_want` | live (next measurement) |
| `texture_demand_prediction` | `off` | dropdown: `off`, `mip_trend`, `mip_trend_and_view`, `camera_view` | `texture_assets::trend_params` (`submit_entries`, `scan_demand`), `texture_demand::submit_predicted` | live. `off` = exactly the measured level (the saved project with no key). `mip_trend` extrapolates each texture's measured level; the two view modes also take an extrapolated feedback view's entries and act as `mip_trend` (one log line) until the renderer feeds the view |
| `texture_demand_predict_lead_ms` | 500 | 100 to 4000 | `Predict` -> `Trend::extra`; the lifetime of a prediction (at most the shrink delay) | live; greyed (`enabled_when:texture_demand_prediction=mip_trend\|mip_trend_and_view\|camera_view`) while the mode is `off` |
| `texture_demand_predict_max_levels` | 2 | 0 to 4 (0 = no prediction) | `Trend::extra` clamp | live; greyed with the mode `off` |
| `texture_demand_predict_hysteresis_pct` | 50 | 0 to 400 (hundredths of a level) | `Trend::extra`: the extrapolated drop that must be reached | live; greyed with the mode `off` |
| `texture_demand_shrink_delay_ms` | 4000 | 0 to 3 600 000 | `demand_timing` -> `Demand::expire` | live |
| `texture_demand_scan_interval_ms` | 500 | 10 to 60 000 | `demand_timing` -> `scan_demand` | live |
| `texture_feedback_max_step_ms` | 500 | 1 to 60 000 | `FeedbackClock::tick` | live |
| `texture_budget_restore_percent` | 85 | 1 to 100 | `texture_detail::BudgetRule` -> `next_bias` | live |
| `texture_budget_max_bias` | 6 | 0 to 15 | `texture_detail::BudgetRule` -> `bias_for_budget`, `set_detail_bias` clamp (15) | live |
| `texture_evict_unseen` | true | switch | `evict_unseen`, `scan_demand` | live |
| `texture_evict_budget_percent` | 75 | 0 to 1000 | `texture_assets::under_pressure` | live |
| `texture_evict_unseen_seconds` | 60 | 1 to 86 400 | `demand_timing` -> `scan_demand` | live. It was 15 shrink delays; it is its own number now, so a longer shrink delay no longer lengthens it |
| `texture_slots_warn_percent` | 90 | 1 to 100 | `texture_slots::level_of`, `findings_for` (Problems panel, log) | live (the findings worker, about once a second) |
| `texture_slots_listed` | 8 | 1 to 10 000 | `texture_slots::note_exhausted` | live for new refusals |
| `texture_overrides_max_kb` | 1024 | 1 to 1 048 576 | `texture_groups::overrides` / `read_overrides` (a read cap; nothing here writes the file) | live (a new limit reads the file again) |
| `texture_overrides_check_ms` | 1000 | 100 to 3 600 000 | `texture_groups::overrides` | live |
| `texture_load_retries` | 3 | 1 to 100 | `reconcile_detail_within` (`fail`) | live |
| `texture_read_ahead` | 8 | 1 to 1024 | `reconcile_detail_within` (cooked reads in flight when `asset_bind_max_per_frame` is 0) | live |
| `max_texture_size`, `coarse_texture_size` | 2048, 128 | existing | `texture_groups::Quality::read` (caps every preset's `max_size`; the `-1` "from Streaming" values of Custom) | live for floor and bias; a size applies when a texture next loads |
| `load_budget_mb` | 0 (a sixteenth of the machine's memory, 256 MB to 4 GB) | new | `engine_backend::scene::load_budget`, SceneDB's `set_load_budget` | live |
| `cpu_cache_mb`, `derived_cache_mb` | 1024, 32768 | existing | SceneDB's residency cache and `engine_backend::scene::helio_bridge::install_derived_cache` | on load |

Kept as constants, not settings: `PRUNE_EVERY` (1024 binds between registry sweeps: an amortisation
factor with no effect a person can see), the Memory Explorer's give-up time for a refresh task (a fail
safe), its row height (layout), and `BIAS_CEILING` of 15 (the length of a 16K chain, so no setting can
ask for more levels than a texture has). The GPU feedback pass's own settings are the materials plugin's
(`texture_feedback`, below); the host's `DEMAND_RING` is the default of one of them.

### `project.texture_feedback` (the materials plugin)

The settings of the GPU texture feedback pass (`plugins/vendor/materials`, `.agents/TEXTURE_STREAMING.md`,
"Measuring demand"). A `helio_settings::Group` (`helio_pass_materials::TEXTURE_FEEDBACK_SETTINGS`,
registered by the plugin root with `SettingsGroupRegistration`, so the Project Settings window lists it under
the plugin and a key marked rebuild rebuilds the graph while a live one does not), read as three typed values:
`FeedbackLayout` (what the graph is built with, `helio_mats::FeedbackLayout`, put in the renderer config by the
root's `configure_renderer` and read by every kind's feedback node with `BuildEnv::setting`),
`FeedbackConfig` (the live values, `helio_mats::FeedbackConfig`, handed to the table through
`TextureDemandPort::set_config` by the host part, which holds a `pulsar_settings::project::Watch` on the owner:
one atomic load a frame, a read of the database only after a change) and the host's ring depth. Each default is the
constant the pass was built with (`helio_mats::feedback::{DECIMATE, PERIOD, SHARE, DEPTH_EPSILON, DEPTH_SLOPE_SCALE}`,
`engine_backend::scene::texture_demand_feedback::DEMAND_RING`); tests assert the numbers, that every key changes
exactly the reader it names, and which keys rebuild.

| Key | Default | Range | Read by | Applies |
|---|---|---|---|---|
| `enabled` | true | switch | `texture_feedback_layout`: the kinds' nodes register no feedback pass, the table never runs one (no measurement, nothing submitted, every texture stays at the level the budget gives it) | rebuilds the graph |
| `resolution_divisor` | 4 | 1, 2, 4, 8, 16 | `texture_feedback_layout`: the pass's viewport, `TextureFeedbackParams::decimate`, the pipelines' `TEXTURE_DEMAND_FOOTPRINT = 1/divisor` | rebuilds the graph |
| `period_frames` | 1 | 1 to 64 | `FeedbackClock::advance` (the table counts its own renders; see "the clock" in `feedback.rs`) | live |
| `share` | 4 | 1 to 16 | `FeedbackClock::slice`: runs that together draw every visible mesh instance, each another part of them (`FeedbackSlice`; the meshes' `GBufferFeedbackDraws` thins the culled indirect draws) | live |
| `sample_pattern` | `bayer` | `bayer`, `raster` | `feedback::origin`: which texel of each block a run samples | live |
| `depth_epsilon` | 1e-5 | 1e-7 to 1e-3 | `TextureFeedbackParams`, read by `texture_feedback_visible`: relative tolerance of "the same surface" | live (a uniform) |
| `depth_slope_scale` | 0.5 | 0 to 4 | the same: the share of the visible surface's own depth change across a pixel the guard allows | live (a uniform) |
| `readback_ring_depth` | 3 | 1 to 16 | the host part: `TextureDemandFeedback::with_ring_depth` (a new ring when it changes; the copies in flight in the old one are dropped) | live |

A kind that has not adopted `FeedbackLayout` draws at the default divisor and logs an error once when the
settings ask for another (`feedback::note_drawn`): see `.agents/TEXTURE_STREAMING.md`, "Open".

### `project.texture_quality`

Besides the preset and the per-group keys (see above): `auto_tier` (`detect` default, `low`, `mid`,
`high`; shown as text unless the preset is Auto): the tier the Auto preset goes by instead of the
detected one (`texture_groups::Quality::read`). A tier detected after the settings were read (the first
device a scene binds a texture on) now also refreshes the cached `Quality`, so `auto` follows the device
and not a Mid assumed at startup.

A sixth key, `<group>_residency` (`whole`, the default, or `tiled`), is described under "Tiled residency" below.

### Texture anisotropy (`texture_sampling.anisotropy_method`, `texture_quality.<group>_anisotropy`; phase D2)

One shared sampler reads every texture of the table; its anisotropy is `texture_sampling.anisotropy` (default 8). A group may ask
for its own limit, and the method says how the shared read honours it:

| Key | Default | Range | Reader | Applies |
|---|---|---|---|---|
| `texture_sampling.anisotropy_method` | `global` | `global`, `gradient` (a third, `classes`, is built and tested in `helio_mats` but not offered: it is slower than the default on every device tried) | `helio_mats::sampling::SceneSampling::current` (the shared read's text and the table's sampler: `SamplerSettings::descriptor`) | rebuilds the graph, as the other keys of `texture_sampling`. `global` = the project's value for every texture and no code at all in the read; `gradient` = one 16x sampler, each texture's limit applied in the read (a few arithmetic operations and one texture query a sample; measured in section 19). Any filter but trilinear is `global` |
| `texture_quality.<group>_anisotropy` | -1 (inherit) | -1, or 1 to 16 (rounded down to 1, 2, 4, 8, 16) | `Quality::sampler_class` -> `texture_groups::resolve_full` -> `texture_assets::note_entry_sampler` (the texture's SceneDB entry, `set_sampler`) | live: within a frame of the change, no texture loads again. Written under every preset; read by the sampler only where the method is not `global` (the settings window cannot grey it by a key of another owner: its description says so) |

A texture two groups claim takes the larger limit unless either inherits (the project's value is not known to the group registry,
so inherit wins). A project with neither key reads, writes and renders exactly as before.

### Parallax occlusion (`texture_sampling.parallax_steps`)

| Key | Default | Range | Reader | Applies |
|---|---|---|---|---|
| `texture_sampling.parallax_steps` | `64` | `0` (off), `16`, `32`, `64`, `128` | `helio_mats::Parallax::current` (`RadiantTemplate::compose` writes it into the helper of a graph that calls a parallax node) | rebuilds the graph, as the other keys of `texture_sampling`. The cap on a pixel's march; the march takes half a step per pixel of shift, so the cap binds only up close at grazing views. `0` reads every texture at its plain UV. Materials without a parallax node are unaffected (plugin README, "Parallax occlusion") |

### Tiled residency (`texture_quality.<group>_residency`, `streaming.texture_tiled_*`; phase E1)

A group holds its textures whole (the default: one GPU texture each, trimmed and grown by demand) or tiled (128 by 128 texel
tiles in one shared page pool, `.agents/TEXTURE_STREAMING.md`, "Tiles"). On a device that cannot bind an array of
textures every texture that can be tiled is, whatever the key says.

| Key | Default | Range | Reader | Applies |
|---|---|---|---|---|
| `texture_quality.<group>_residency` | `whole` | `whole`, `tiled` | `Quality::residency` -> `texture_groups::resolve_full` (`Resolved::tiled`: all claiming groups must say `tiled`) -> `texture_assets::resident_slot_at` (`texture_tiles::takes_tiled_path`); `pulsar_settings::project::residency::any_group_tiled` decides whether the shared read is built with the tiled path | under every preset (a choice of how, not a quality level). The shared read is built when the renderer is: **a key changed while the editor runs holds from the next renderer build** (a tiled texture of a program built without the path reads white, never garbage); the texture itself is held tiled when it is next bound |
| `streaming.shared_memory_budget_percent` | 15 | 0 to 75 | `helio_component::device_memory` (Android only: textures 3/4 and `cpu_cache_mb` 1/4 of this share of `MemTotal`, each never above its own setting; a low-memory callback halves both) | textures live; the asset cache when the scene is made |
| `streaming.texture_tiled_pool_mb` | 64 | 1 to 4096 | `TileDevice::new` -> `TilePool::planned_pages` (clamped to what one atlas holds: 3 600 pages, 66 MB BC7, on a device with 8192 texel textures; 14 400 pages, 266 MB, on 16384) | when the device's pool is made (the first tiled texture) |
| `streaming.texture_tiled_hold_ms` | 4000 | 0 to 600 000 | `TilePool::set_hold_ms`, `TileDevice::advance` (a page nobody asked for is replaceable only after it) | live |
| `streaming.texture_tiled_min_size` | 256 | 8 to 16 384 | `texture_tiles::takes_tiled_path` (larger side; ignored on a device without binding arrays) | when a texture is next bound |

A project with none of the keys has no tiled texture, a shared read with no tiled code, no pool and no page table: it renders, loads
and costs what it did before.

### `editor.memory_explorer` (Editor Settings, page Textures View)

| Key | Default | Range | Reader | Applies |
|---|---|---|---|---|
| `textures_refresh_ms` | 1000 | 100 to 600 000 | `ui_log_viewer` refresh loop (`texture_view::refresh_period`, read once per tick) | live |
| `textures_report_rows` | 500 | 0 to 10 000 000 (0 = every texture) | `texture_view::report_rows` in `memory_report::render` | at each export |
| `textures_sort` | `resident` | resident, name, size, format, level, native, demanded, age | `texture_view::start_state` | when a Memory Explorer opens |
| `textures_filter_over_resident`, `textures_filter_uploading`, `textures_filter_vacated` | false | switches | `texture_view::start_state` | when a Memory Explorer opens |

### Plants and trees: `foliage`, `impostors`, `clade`, `virtual_geometry` (2026-12-21)

**Foliage** (the plugin's page) starts with six choices; everything else in the four groups is advanced.

| Setting (`foliage.`) | Choices | What it sets |
|---|---|---|
| `overall` Overall Quality | low, **medium**, high, ultra, custom | the five below |
| `near_detail` Near Tree Detail | low, **medium**, high, ultra, custom | `clade.level_error` 1.35 / 0.67 / 0.5 / 0.33, `clade.thin_leaves_under` 4 / 2.7 / 2 / 1.3, `clade.thin_twigs_under` 2 / 1.3 / 1 / 0.7 |
| `simplify_distance` Where Trees Simplify | near, **medium**, far, farthest, custom | `impostors.switch_size` 900 / 680 / 500 / 340 |
| `far_detail` Far Tree Detail | low, **medium**, high, ultra, custom | `foliage.far_point_size` 4 / 2.7 / 2 / 1.3, `foliage.thin_size` 8 / 0 / 0 / 0, `impostors.views_per_ray` 2 / 3 / 3 / 3 |
| `handover` Hand-Over | **instant**, short, smooth, long, custom | `impostors.dissolve_band` 0 / 0.1 / 0.25 / 0.5 |
| `quality` Grass and Flowers | low, **medium**, high, ultra | grass range, density and detail distances |

Overall low / medium / high / ultra choose: that level for Near Tree Detail, Far Tree Detail and Grass;
near / medium / far / farthest; instant / instant / short / smooth. The names the meshes' settings
follow are `helio_mesh_api::quality` (the consumer's contract): without the foliage plugin the meshes'
settings have their own values.

**Sizes on screen are display pixels**, so the upscaler's quality moves no hand-over. A setting's size is a
`helio_core::DisplayPixels`, and that is what the graph's settings and the passes hold (`ImpostorSwitch::size`,
`StoredLiveValues`, `VgCullDynamic::tau`). A pass converts it with its frame's scale where it uses it
(`size.at(ctx.render_scale())`), so a new render scale draws in the next frame, in the same graph. The Clade table is
not a pass's: the meshes' host part writes it for the scale the renderer last drew at (`CladeSettings::at_scale`).

| Was (render pixels) | Is (display pixels) | Default was | is | Render pixels at 100 % / 75 % (default) / 67 % / 50 % |
|---|---|---|---|---|
| `impostors.switch_pixels` | `switch_size` (64 to 4096) | 512 | 680 | 680 / 510 / 456 / 340 |
| `foliage.far_point_pixels` | `far_point_size` (0 to 16) | 2 | 2.7 | 2.7 / 2.0 / 1.8 / 1.35 |
| `foliage.stored_thin_pixels` | `thin_size` (0 to 16) | 0 | 0 | off |
| `impostors.flat_below_pixels`, `small_plant_pixels` | `flat_below_size`, `small_plant_size` | 0 | 0 | off |
| `clade.pixel_error` | `level_error` | 0.5 | 0.67 | 0.67 / 0.50 / 0.45 / 0.34 |
| `clade.min_part_px` | `thin_leaves_under` | 2 | 2.7 | 2.7 / 2.0 / 1.8 / 1.35 |
| `clade.min_twig_px` | `thin_twigs_under` | 1 | 1.3 | 1.3 / 0.98 / 0.87 / 0.65 |
| `clade.max_twig_len_px` | `thin_twigs_shorter` | 32 | 43 | 43 / 32 / 29 / 21.5 |
| `virtual_geometry.tau_pixels` | `shape_error` | 1 | 1.33 | 1.33 / 1.0 / 0.89 / 0.67 |

The defaults were chosen at the default render scale (0.75), where a project without keys costs what it did.
At 100 % it is cheaper (the hand-over is a quarter nearer), at 50 % dearer: trees stay full 1.5 times as far,
about 2.25 times as many of them (computed from the sizes, not measured).

**Ranges.** `dissolve_band` ends at 0.5 (it was 2): every mesh in the band is drawn twice.

**Removed.** `impostors.max_march_steps`, `refine_steps` and `small_plant_refine_steps` went with the march they
tuned. A stored value is ignored and its line stays in the project's file.

**What applies when.** At once: all of `clade`, all of `virtual_geometry` but `keep_thin_shapes`
(restart), `far_point_size`, `thin_size`, `clade_max_clusters`, `clade_placement_depth_cull` (`StoredLive`), and the
impostors' baking, memory and debug settings, `drawn_leaf_normals`, `cast_shadows`, `traced_shadow_block`. So
is Near Tree Detail. Everything else rebuilds, `switch_size`, `dissolve_band` and `views_per_ray` (Far Tree
Detail) among them: they are constants of the G-buffer programs.

**Switches.** `impostors.enabled` (stand-ins), `clade.enabled` (near trees leaf by leaf, for foliage layers with
Virtual Geometry on) and `virtual_geometry.mode` (other meshes; it does not turn Clade off). The Problems panel
says when one is off while something counts on it (`meshes_component::settings_findings`,
`foliage_component::settings_findings`).

Each setting's meaning and cost is its description in `impostors` (`feature/impostor/src/settings.rs`), `foliage`
(`feature/place/src/settings.rs`), `clade` (`component/src/clade_settings.rs`) and `virtual_geometry`
(`component/src/vg_settings.rs`); it is not repeated here. The bake options are part of an atlas's identity:
changing one bakes every atlas again. `near_pixel_error` and `plane_cards_double_sided` are not registered: nothing
implements them.

### Not yet cached

`engine_backend::scene::{frame_asset_budget, frame_upload_budget}` (`scene/mod.rs`) read their four
keys from the database with `global_config().get` on each frame that has asset work. They are correct
and live, but a read per frame; replacing them with `helio_component::texture_policy::current()` (an
`Arc`, no database read) is a four-line change in a file the settings work did not own.

### Tests

`pulsar_settings` (`project::streaming`, `editor::memory_explorer`): no keys resolve to the old
constants (the numbers are asserted); schema defaults equal the typed defaults; every key changes its
field and no other; every key of the owner has a case or a named reader elsewhere; validators and the
clamp share one range; dependants are greyed by their switch; labels, pages and descriptions exist.
`helio_component` (`texture_policy`, `texture_detail`, `texture_assets`, `texture_slots`,
`texture_groups`): the database is read once and once per change, never per call; the budget rule's
dead band and ceiling; the demand margin, timers, frame budget and eviction pressure follow their
settings; slot warning and list limits; overrides limit and check; `auto_tier`; and, on a GPU, a live
margin change, the master switch (textures held coarse come back with nothing measured), 20 000 idle
frames with no database read, and a budget or ceiling change moving the detail with nothing published.

## Viewport field of view (2026-12-10)

`rendering.camera_fov_y_degrees` (project setting, live, 20 to 120, default 45): the vertical field of view of the
editor's level viewport and of a game's free camera (a level with no camera of its own), so Play shows what the viewport
showed. It lives in `helio-settings` (`RENDERER` group) and is read each frame through `SceneRenderer::plain_lens`, with
the near and far planes both use; game cameras keep their own. The forest reference A/B sets it to 60.
A camera lens that drives the field of view overrides it (`.agents/LENS.md`): the viewport's performance overlay shows the
field of view drawn and what set it (`FOV 45.0° (project)`, `FOV 27.0° (lens)`), from `RendererDetails::field_of_view`.

**UI** (`editor.ui`): `compositor_thread` (on by default, needs a restart, Windows only) runs the
framework's compositor thread, which acquires, draws and presents every window so the UI thread never waits. `engine/src/compositor.rs` reads it before the GPUI application
is built and lists the thread in the Tasks window. `WGPUI_COMPOSITOR_THREAD=0` turns it off for
one run.
