Status: phases 1 to 5 built (2026-12-25); see "As built".
Written against `6d595dd61`; the import code is unchanged on `main` at
`db5a7e31c`, except where section 3 says otherwise. Findings come from reading the code, not from running it.

# A clearer import window (issue #2660)

Covers [#2660](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/issues/2660) and the two issues split off from it:
[#2661](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/issues/2661) (plugin samples are offered) and the "hide them"
part of [#2662](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/issues/2662) (options without effect). The mock-ups
are in #2660.

## 1. Goal

Someone who adds model files to a project can see which files will be imported, leave some out, understand every
setting, know what happens to the source files, and see what came out of it.

**Not in this spec:** making Up axis, Import animations or Max texture size work (the rest of #2662), settings per
file (they stay per format), changing the settings of a file that is already linked, and cloud projects.

## 2. What the user sees

1. **Opening a project** shows a message, not a window: "6 new files can be imported. 4 FBX and 2 OBJ, in assets/meshes
   and assets/props", with **Import…**. It stays until closed. Closing it means Later.
2. **Dropping files in, Assets > Import, or right-click > Import…** opens the window directly.
3. **One window for all formats.** Files are on the left with checkboxes, the settings of the selected format on the
   right, and below them what happens to the sources. One main button says what it will do.
4. **The same window then shows results,** failures first.

## 3. What the code does today

| Finding | Where |
|---|---|
| One window per extension, queued through the thread-locals `PENDING` and `OPEN` | `ui_file_manager/src/configurator.rs` |
| The scan walks the virtual file system, so it finds plugins' embedded samples | `asset_import/src/scan.rs`, `collect` |
| **A drop can be offered twice.** `offer_import` does not tell `OfferedOnce`. The watcher rescans 500 ms after the copy, still finds the file unlinked, and offers it again | `utils/drag_drop.rs`, `utils/import_scan.rs` |
| **Choices do not round-trip.** The default is a name (`"opengl"`), but the editor works with a `u64` index. The name does not decode, so every render logs an error and the editor falls back to index 0. A default that is not the first choice would show wrongly | `render_field`; `enum_dropdown.rs` in `pulsar_reflection` |
| The files of one import share a lock on the options, held for the whole conversion, so they convert one at a time | `asset_import/src/service.rs`, `convert` |
| Cancel is only noticed before conversion starts | same |
| Convert in place keeps no record, so nothing can say afterwards which files it wrote | same |
| Two sources with the same name in one folder (`crate.fbx`, `crate.obj`) both write `crate.mesh`; the last one wins, silently | `native_mesh_path` in the meshes plugin |

On `main`, the meshes plugin also imports `.bvh`, and Content browser deletes go to the same `.pulsar/trash`.

### Options that work, by format

Loaders get their settings through `LoadOptions`. The FBX loader ignores it, and OBJ, glTF and USD read only the base
folder. What works is what the conversion (`LoadConfig::from_option_values`) and the engine's own `Settings` read.

| Format | Shown today | Without effect | Left |
|---|---|---|---|
| FBX | 17 | 9: Generate normals, Triangulate, Merge vertices, Merge meshes, Max texture size, Up axis, Import animations, Worker threads, Parallel decode | 8 |
| glTF, GLB | 17 | 9: as FBX, with Import cameras in place of Up axis | 8 |
| OBJ | 15 | 8: the five shared ones, Import materials, Worker threads, Parallel decode | 7 |
| USD | 17 | 9: as OBJ, plus Up axis | 8 |
| BVH (`main` only) | 14 | 7: the five shared ones, Worker threads, Parallel decode | 7, all about meshes or textures, which a motion file has none of |

OBJ offers no scale, although the conversion honours `import_scale` for every format.

## 4. Design

### 4.1 Which files are offered

- Move `is_plugin_examples_path` from `pulsar_class/src/registry.rs` to `engine_fs` and use it in the class search,
  `scan::collect` and `scan::affects_scan`. `collect` needs the project root for this.
- Add `OfferedOnce::mark(sources)`. `offer_import` calls it before it opens the window, which removes the double offer.

### 4.2 The option schema (`asset_import::options`)

Replace `type_info` and `default: Box<dyn Any>` with a closed description. The schema only ever holds these five kinds.

```rust
pub struct ImportField {
    pub key: String,
    pub label: String,
    pub doc: String,
    /// Heading it stands under. Groups appear in order of first use.
    pub group: String,
    pub kind: FieldKind,
    pub default: serde_json::Value,
}

pub enum FieldKind {
    Bool,
    Int { min: Option<i64>, max: Option<i64>, step: Option<i64> },
    Float { min: Option<f64>, max: Option<f64>, step: Option<f64> },
    Choice(Vec<Choice>),
    Text,
}

pub struct Choice { pub value: String, pub label: String }

impl ImportField {
    /// The value in its stored form (a choice by name, also when given by index), or why it is not allowed.
    pub fn check(&self, value: &Value) -> Result<Value, String>;
}
```

- Choices are stored by name. Old records that hold an index still read (`settings::choice` accepts both).
- The window and the MCP tool both use `check`, so neither accepts a scale of 0.
- Old records may hold keys that are no longer shown. They are kept and ignored.
- The window draws its own controls from `ui` (check box, number input, dropdown, text input). The reflected property
  editors print `true`/`false`, have no range and use the low-contrast label colour. Changing them would affect every
  properties panel.

### 4.3 What the meshes plugin offers

`mesh_cache::options_schema` lists the loader keys it passes on, instead of passing on all of them. A new loader option
then stays hidden until someone wires it up and adds it here. BVH gets no fields.

| Group | Option (key) | Choices shown |
|---|---|---|
| Size | Scale (`unit_scale` for FBX, `import_scale` for glTF and, new, OBJ) | |
| Meshes | Combine meshes (`combine_meshes`); Keep instances (`keep_instances`, USD only) | |
| Materials and textures | Normal maps (`normal_map_convention`) | Green is up (OpenGL); Green is down (DirectX) |
| | Specular texture (`specular_texture`) | Not used; Occlusion, roughness, metalness |
| | Glow strength (`emissive_strength`); Flip textures vertically (`flip_uv_v`); Repair stretched textures (`repair_stretched_uvs`) | |
| Animation | Node animations (`rig_node_animations`) | |

Keys do not change, so existing records and scripts keep working. The exception is a script that passes a hidden key to
`asset_import_source`: it gets the existing "no import option" error. Merge meshes does not come back.

### 4.4 The service (`asset_import::service`)

```rust
pub struct ImportRequest {
    pub project_root: PathBuf,
    pub sources: Vec<PathBuf>,
    pub mode: ImportMode,
    /// Option values by key; missing ones take their default.
    pub options: serde_json::Value,
    pub companions: Vec<String>,
}

pub struct ImportOutcome {
    pub source: PathBuf,
    /// The files written, project-relative, the main asset first.
    pub result: Result<Vec<String>, String>,
}

/// One task per source, in the order of `sources`. `done` runs on the task's thread.
pub fn submit(request: ImportRequest, done: Arc<dyn Fn(ImportOutcome) + Send + Sync>) -> Vec<TaskId>;
```

- Each task decodes its options with `Importer::stored_options`, as the MCP tool already does.
- Files still convert one at a time, now through a lock per request, taken before "Reading source" with the stage
  "Waiting". Running them in parallel is a separate change that needs its memory use measured.
- The files written include `Imported::parts`, for sources that become several meshes.
- Cancellation is checked before and after waiting, and before converting. It is not checked after converting: the
  assets are already on disk, so the import finishes and counts as imported.
- `submit_import_with_companions` goes once its callers have moved over (the window, the MCP tool, the meshes tests).

### 4.5 The message

- `scan_for_imports` adds unlinked files to a pending set per project and shows one notification with a fixed id
  (`Notification::id`), so a later scan updates it instead of adding another.
- **Import…** dismisses it and opens the window with the pending set, minus files that are gone, linked or ignored by
  then.
- The existing "linked source files changed" message stays as it is.

### 4.6 The window

**Frame.** `TitleBar`, a window name through `set_window_title`, 1040 x 760, resizable. One window per project: files
that arrive while it is open are added to its list. Files that arrive during the results view wait in the message.

**Files (left).**
- Grouped by format, with "3 of 4" beside each heading. Each row shows name, folder and size. All start checked.
- The heading's checkbox checks all, or clears all when all are checked.
- The list is virtual, since a project can hold thousands of sources.
- A row says "Replaces crate.mesh" when the asset exists. When two checked files would write the same asset, both rows
  say so and the main button is disabled until one is unchecked.
- Sizes, existing assets and companions are read in the existing "Look for import extras" task, not on the UI thread.

**Settings (right).**
- Group headings, then a row per setting: label, help text below it, control.
- Changed settings are marked and can be undone through `ui_common::decorate_property_override`. Its `tooltip` becomes
  a `SharedString`, so that it can be translated. **Reset** restores the whole format.
- An out-of-range number is marked with the allowed range and goes back to the last valid value on blur.
- Companions such as Generate materials come last, under "Extras", as they carry no group.
- A format without options shows "This format has no settings".

**Sources (below).** Two radio cards, Link selected each time the window opens:

| Choice | Text |
|---|---|
| Keep the source files (`Link`) | "They stay where they are. When one changes, you can reimport it with these settings." |
| Convert once (`ConvertInPlace`) | "Moves them to .pulsar/trash. Later changes to them are not picked up." |

**Buttons.**

| Button | Does | Key |
|---|---|---|
| Import 6 files / Convert 6 files | Imports the checked files. Unchecked ones count as Later. Disabled at 0 | Enter |
| Later | Closes. The files are offered again next session (tooltip) | Escape, title bar close |
| Don't offer again | Ignores the checked files and drops them from the list; closes when none are left. The tooltip names the way back: right-click the file, then Import… | |

Enter in a text or number field only commits that field. Escape closes an open dropdown first. Both keys are actions in
an `ImportWindow` key context, bound in `ui_file_manager::init`, so they appear in Keyboard Shortcuts.

### 4.7 Results

The window switches to this view after Import.

- Order: failed, running, waiting, imported. The heading counts them.
- Status, stage and progress come from the task queue, read again only when `TaskQueue::revision` changes. The window
  keeps each final state itself, since the queue lists only the last 500 finished tasks. File names come from `ImportOutcome`.
- **Imported:** "crate.mesh and 2 more files, in assets/props", with **Show**. Show dispatches `RevealAsset`, which
  selects the asset and brings the editor window forward.
- **Failed:** the importer's message, **Try again** (same settings) and **Open log** (the task in the Tasks window,
  opened as `ui_core/src/app/language_server_footer.rs` does with `request_reveal`).
- **Waiting:** **Cancel**. While converting, the button is disabled with the tooltip "Cannot be stopped while
  converting".
- "Closing this window does not stop the import." If the window was closed and a file fails, the editor window shows an
  error message.

The mock-up's advice ("Export it again from your modelling program") needs errors that say what kind of failure they
are. Importers return plain text today, so the first version shows that text. Advice can follow format by format.

### 4.8 Text, contrast and translation

- All window texts move to `ui_file_manager/locales/en.yml` under `FileManager.Import.*`. Other languages fall back to
  English. Option texts move to a new `locales/en.yml` in the meshes plugin.
- The window says "files", not "models": importers come from plugins, and the editor names no asset kind.
- Labels use `foreground`. Help text uses `foreground` at reduced opacity rather than `muted_foreground`, which measures
  4.4 to 1. All text reaches at least 4.5 to 1 in the default theme.

### 4.9 MCP

`asset_import_options` also returns `group`, `kind`, the range and the choices with their labels. `asset_import_source`
checks values with `ImportField::check` and names the allowed range or choices in its error. Update `.agents/MCP.md`.

## 5. Phases

Each phase can ship by itself. Phase 1 needs no design decisions.

| Phase | Content | Repositories |
|---|---|---|
| 1. Quick fixes | 4.1. In today's window: list the files, show `doc`, explain the buttons, title bar, name, Escape, and send "Importing…" to the editor window. Hide the dead options by filtering keys | Pulsar-Native, Plugin_Meshes |
| 2. One window | 4.2, 4.3, 4.4, 4.6, 4.8, 4.9 | Pulsar-Native, Plugin_Meshes |
| 3. Results | 4.7 | Pulsar-Native |
| 4. Message | 4.5 | Pulsar-Native |
| 5. Presets | Below | Pulsar-Native |

Phase 2 changes `ImportField`, which the meshes plugin builds, so the two pull requests belong together: merge
Plugin_Meshes, pin it, then merge Pulsar-Native. Until phase 3, the window closes after Import and the editor window
shows the message, as in phase 1.

**Phase 5** adds named presets per format, "Import with last settings" in the message, and "Use these settings for new
files without asking". They are stored in `.pulsar/import_presets.json`, declared in `disk_budget/locations.rs`. Importing
without asking always links and never converts, because converting moves the user's files. It reports what it imported.

### As built

Phases 2 to 4 follow section 4, except:

- The marker and undo button of a changed setting are drawn by the window itself. `decorate_property_override` keeps its
  `&'static str` tooltip, so the properties panels are untouched.
- `submit_import` and `submit_import_with_companions` stay as thin wrappers of `submit`: the mocap plugin and the meshes
  tests call them.
- Texts of the options stay in the meshes plugin's code, in English. The window's own texts are translated; the
  translations were machine-made and not checked by native speakers.
- Enter imports only while no control has the focus, so that it never presses more than the focused button.
- An import whose window is closed ends with one message in the editor window, for success as well as for failure.

Phase 5 (`asset_import::presets`, `configurator/presets.rs`, `utils/auto_import.rs`):

- A preset holds every option and the companions that are on. A value the importer no longer allows falls back to its
  default. The choice between keeping and converting the source files is not part of a preset.
- Without asking, files are imported only when that is harmless: the source is kept, and a file whose asset exists, or
  that another new file would write too, is asked about. Dropped files count as new files.
- "Import with last settings" opens the import window and starts there, so results and problems show as usual. When an
  asset would be replaced it only fills in the settings, for the user to decide. It is
  offered only when every format in the message has last settings.
- `.pulsar/import_presets.json` is not shared in an editing session (`engine_fs::sync::rules`): the last settings are one
  person's, and two editors must not both import the same new file.
- The MCP tools do not know presets.
- A cancelled import is listed as such, and can be tried again.

Phase 1, on the way there:


- 4.1 as described. `OfferedOnce` keys its entries by project and relative path.
- The window got a list of its files, the options' help texts, a line per button, a title bar, a name and Escape. Choices
  showed their default. All of that is now part of the new window.
- The meshes plugin offers only options that have an effect. BVH gets none.

## 6. The issue's points

| # | Problem | Solved by | Phase |
|---|---|---|---|
| 1 | Files not named, none can be left out | 4.6 Files | 1 (named), 2 (left out) |
| 2 | Plugin samples offered | 4.1 | 1 |
| 3 | Help text not shown | 4.6 Settings | 1 |
| 4, 5 | Options without effect; Merge and Combine meshes | 4.3 | 1 |
| 6 | No groups | 4.2, 4.3 | 2 |
| 7 | Ranges not used | `ImportField::check` | 2 |
| 8 | Values shown as code | `Choice::label`, own controls | 2 |
| 9, 10, 11 | Convert, Later, Don't import and Link unclear | 4.6 Sources, Buttons | 1 (text), 2 |
| 12 | Opens by itself, once per format | 4.6, 4.5 | 2, 4 |
| 13 | No title bar, name or keys | 4.6 Frame, Buttons | 1 (Enter: 2) |
| 14 | "Importing" message never seen | Editor window, then 4.7 | 1, 3 |
| 15 | Contrast | 4.8 | 2 |
| 16 | Texts not translatable | 4.8 | 1 (new texts), 2 (all) |

## 7. Tests

**`asset_import`**
- The scan and `affects_scan` skip `plugins/x/examples/a.fbx` and keep `models/examples/a.fbx`.
- A source passed to `mark` is not offered by the next scan.
- `check`: a scale of 0 is refused; a choice given by index comes back as its name; an unknown choice is refused.
- `submit`: one outcome per source; one failing file does not stop the others; the outcome of a conversion lists its
  files; a task cancelled while waiting writes nothing.

**Meshes plugin**
- The exact option keys per extension, so a new loader option cannot appear unnoticed.
- For each option shown, importing a small fixture with two values gives different output. This is the test that would
  have caught #2662.
- A record with hidden keys and an indexed choice still reimports.

**`ui_file_manager`** (GPUI tests, as in `utils/import_state.rs`)
- FBX and OBJ files open one window. Unchecking a file leaves it out of the request.
- Escape writes nothing. Enter imports, but not from a number field. Don't offer again ignores only checked files.
- Two files that write the same asset disable the button.
- A project scan opens no window and shows one message; a second scan updates it.
- Label and help colours reach 4.5 to 1 in the default theme.

**By hand:** the two steps in #2660, then a drop of FBX, OBJ and glTF files together, one of them cut short. Check the
window's name in the taskbar, dragging and closing it, and Show with the Content browser closed.

`just arch` and the disk budget gate must pass. Afterwards update "Asset import" in `.agents/CRATES.md`.

## 8. Decisions to confirm

| Decision | Recommended | Otherwise |
|---|---|---|
| "Files" instead of "models" in the texts | Files | Models, as in the mock-ups; wrong once a plugin imports something else |
| Don't offer again | Only the checked files | All files in the window |
| Scale for OBJ | Add it; the conversion already supports it | Leave OBJ without a scale |
| Convert once as a remembered choice | No, Link every time | Remember the last choice |
| Two files that write the same asset | Block until one is unchecked | Give the second one another name, which changes asset paths |

## 9. Not verified

- The double offer after a drop and the error logged for choices were read from the code, not reproduced. Reproduce both
  first, so that the fixes can be shown to work.
- The option table was not confirmed by importing files. The two-value test in section 7 does that.
- Whether translated texts of a plugin loaded as a DLL follow the editor's language. Check before moving the option
  texts; until then they can stay in the code.
