# Clade editor

The tab a plant (`.plantsrc`, or a `.clade` with or without its source) opens in. It answers three questions: does the
Clade look like the original mesh, what does it cost from a distance, and which part is to blame. It changes nothing
but the plant's build. Code: `plugins/vendor/meshes/plant/editor` (`clade_editor`), registered by the meshes plugin's
root behind `editor`.

It replaced the first editor (2026-12-21): fifteen dock panels of levels, hashes, exponents and settings, which the
owner turned down as "UI for the sake of UI". What went with them is listed under "Not here any more".

## The window

```text
+ beech_B | Side by side  Wipe  Difference  Original  Clade | Highlight part | Only this part      Up to date   Rebuild +
| Parts            | Viewport | Atlas                                                    | Whole tree                 |
|  search, sort    |                                                                     |  Does it match?            |
|  a card a block  |   the original mesh        the Clade at 25 m                        |  Needs attention           |
|   its leaves     |   (one camera)                                                      |  Build details (folded)    |
|   its twigs      |                                                                     |  or the selected block,    |
|                  | At 25 m this Clade draws 2.1 times as many triangles as the original |  or the selected piece     |
|                  | [10 m] [25 m] [60 m] [150 m]                                        |                            |
```

- **One selection** (`look::Look`): the plant, a building block at a detail level, or a piece. Every list, the
  viewport and the inspector draw from it, so selecting in one place selects everywhere; the lists scroll to it.
- **Viewport**: two real renders, the original mesh and the Clade, with one camera. Drag turns the tree, the arrows
  turn it an eighth, the wheel comes closer; the right and middle buttons fly and pan as in the level editor; F
  frames it. Difference is a picture (`Picture::Difference`) of the nearest of eight sides.
- **Camera steps** go through `HelioEditorMailbox::move_camera`, which keeps the temporal history (reprojected);
  `queue_camera` is a cut to another view (the arrow keys, F) and starts it over.
- **Wipe**: the original left of a draggable divider (3% to 97% of the width), the Clade right of it, one camera. Each
  half draws only the strip it is seen in: its surface is that side of the view rounded up to an eighth, flush with
  its own edge, and the renderer draws that window of the whole picture (`HelioEditorMailbox::set_view_window`,
  `ViewWindow`: `Camera::with_pixel_crop` on the live view). At the opening divider the two cost one view. A divider
  moving inside its strip changes nothing in either renderer; a step past it resizes that half, whose temporal
  history starts over. A held divider only grows strips; letting go shrinks them. Screen-space effects and the sun's
  cascades are fitted to each strip, not to the whole view, so they can differ slightly near the divider.
- **Distance strip**: what the Clade draws from 10, 25, 60 and 150 m against the original. Picking one makes the
  Clade draw as it does from there while the camera stays close.
- **Atlas**: the whole tree at every distance, every block at every detail level, every piece. One virtual list.
- **Words** (`words.rs`): every sentence and number. No hash, exponent, dash or internal name reaches the screen; a
  number that is not known is left out, one being measured is a skeleton.
- **Settings** are the project's (Project Settings, Clade). Build details links there; the editor repeats none.
- **Remembered** (`saved.rs`): the columns' widths, the tab, the compare mode, the sort and the tile size, in
  `<appdata>/configs/clade_editor_view.json`, one file under 200 bytes for every Clade tab, rewritten in place.

## Where things are

| File | What |
|---|---|
| `document.rs`, `distance.rs` | the plant's files read; what it draws from a distance (also the MCP tools `clade_report`, `clade_why`) |
| `model.rs`, `drawn.rs`, `original.rs`, `pictures.rs` | what the editor shows as plain data, how the plant compares with its original, and the pictures |
| `composed.rs` | what the renderer draws, from the `.cladevg`: its clusters, cut by the cull's and the thinning's own CPU twins (`helio_pass_vg_cull::reference`, `helio_vg_format::composed`) |
| `look.rs`, `words.rs`, `saved.rs` | selection and list rows; sentences; what is remembered. No UI, tested without a window |
| `editor.rs`, `parts.rs`, `centre.rs`, `atlas.rs`, `inspector.rs`, `picture.rs` | the tab and its columns |
| `preview.rs`, `viewport_input.rs` | the two renders and the camera |

Every count, level and picture of a Clade is the renderer's own cut at full resolution (1440 pixels high, 60 degrees),
merged branches and the whole-tree mesh among them. Without a current `.cladevg` the pieces' own levels stand in, which
overstates a far tree.

Reading, measuring, pictures, making a renderer, rebuilding and saving are editor tasks. The lists lay their rows out
again only when what they are made from changes, and build only the rows on screen.

## How the Clade is shown differently here

`meshes_component::clade_view::CladeView` is a component of the view's private scene, read by the meshes' host each
frame. No other scene and no setting is touched, and a write wakes that scene's renderer like any other.

| Field | What it does |
|---|---|
| `only` | lays out one prototype's placements and no proxy (`owned_composed_host::lay_out`) |
| `highlight` | names a prototype in the part table's header (`ComposedHeader::highlight`). The debug mode `PLANT_HIGHLIGHT_MODE` darkens the albedo of every other virtual-geometry pixel; lighting stays on |
| `coarser` | multiplies the pixel sizes the levels and the thinning are decided by. A plant `c` metres away drawn with `d / c` is decided as it is from `d` metres (and by the pixels a metre covers in the view the numbers are for) |

The highlight needed a line of WGSL because nothing on the CPU can darken a part: a composed placement's rows carry a
material slot and no tint, and the selection mask is drawn from classic instances only. It uses the debug pass that
already runs after the shade pass, so it costs nothing while off.

## The build

The state in the toolbar is the preparer's own (`clade_job`), asked once a second while the tab is in front. Rebuild
is `clade_prepare::rebuild`: it cooks again even a current plant, and the stored files stay until the new ones replace
them. When a build ends the plant is read again and its Clade reloaded.

The cook keeps the triangles the plant draws at its hand-over in the `.cladevg`, so a scan need not count them
again. A stored plant without the count is counted once (needs its `.clade` to read) and written back. Over the
budget is a `clade-budget` warning in the Problems panel; the plant is drawn as cooked. Added 2026-12-25, not yet
verified by a run.

## The edit layer (`.plantedit`)

The editor no longer writes it. A layer beside a source is still read by the cook (`helio_clade_build::layer`): JSON,
at most 16 MiB, holding placement edits by key (the prototype's content hash and the transform on a 0.1 mm / 1e-4
grid), per-plant overrides and material overrides. An edit whose placement is gone is logged, never dropped silently.

The layer is part of the cook's key, and the composed plant stores that key and the `section` overrides, so a changed
layer composes the plant again and a packaged game draws the sections without the layer. A material override is a
`role` (cooked as bark or as foliage) or a `section` (the mesh section whose material draws it). The `alpha_cutoff`
and `two_sided` overrides are gone (Plugin_Meshes#74: a composed plant draws with the section's material, so they never
changed the picture); a file that has them still loads, and they are not written again.

Not applied: `level_bias` is read and kept, and nothing that draws uses it. A level viewport that already shows a plant
keeps the plant it loaded after a rebuild, until its holder is made again; the editor's own view loads the new one.

## Not here any more

| Went | Still possible |
|---|---|
| Moving, turning, scaling, adding, deleting and re-seeding placements, with undo and shared editing | no; existing layers still cook |
| Per-plant level bias, twig cap, thinning size, twig width, exponents; material overrides | only in the `.plantedit` file |
| Trying Clade settings for a session, writing them to the project | Project Settings, Clade |
| Forced level, thinning off | the project's `clade.force_level` |
| Debug views of pieces, levels, ranks and enlargement | the level viewport's debug views |
| "Why this level", what-if tuning, the live frame report | MCP `clade_why` and `clade_report`; the frame report is read by the MCP tool `clade_frame_report` (near tier only; added 2026-12-25, not yet verified by a run) |
| The plant tree, properties, materials, stats, cook log, species list | the Tasks and Problems windows for the cook; the Content drawer for plants |

## Known limits

- The Clade's own far forms (the proxy, the impostor) are not shown at a distance: the camera is close, so the plant
  is always drawn as its placements. The numbers count those too.
- `coarser` uses the pane's height in pixels. With upscaling on, the renderer draws fewer, so a level can switch a
  little late against the numbers.
- A half that was opened keeps its renderer while hidden (it draws nothing); closing the tab frees it.
