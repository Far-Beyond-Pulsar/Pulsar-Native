# The render regression suite

A fixed set of rendering cases with stored references and numbers, run in every
rendering phase's gate (Helio `docs/architecture/rendering.md`, section 6), so a
rendering fault shows the day it is introduced. The tool is `tools/render_regress`;
the cases belong to the plugins.

## Where things are

- **The cases:** each plugin's `regression/cases.toml`, beside its `pulsar-plugin.toml`
  (today `plugins/vendor/gi`, `lights`, `meshes` and `voxel`). A case names an executable the
  workspace builds (a bin or an example of a package), its arguments and environment
  (`{out}` the run's folder, `{cache}` a persistent working folder, `{repo}`, `{plugin}`),
  folders copied fresh before it runs, the frames it writes and the metrics taken from
  them. The tool finds them by walking `plugins/`; it names and links no plugin.
- **The stored references:** `regression/refs/<case>/` in the same plugin: `expect.toml`
  (every value's reference, noise floor, tolerance and the bless runs' values) and each
  image metric's mean, box-reduced to at most 320 pixels wide, as a 16-bit PNG (about
  0.2-0.3 MB each; a plugin repository holds at most about 2 MB of them).
- **A run's output:** `<target>/render_regress/run-<time>/`: `report.md`, and a folder a
  case with its `log.txt`, `mean_<id>.png` (the frames' mean at full resolution) and
  `difference_<id>.png` (against the stored reference, reduced, times 16). The captured
  frames are deleted after measuring unless `--keep-frames`.

## Run it

Build first (the tool runs built executables, however the plugins are linked; it puts
`<target>/<profile>/deps`, `<target>/<profile>` and the toolchain's
`lib/rustlib/<host>/lib` on the cases' library path itself):

```
just render-regress-build [cases]
just render-regress run --lock <gpu lock script> --who <name>
```

`render-regress-build` is one cargo invocation for the tool, the cases' executables and the
implementation libraries they load at run time (`scenedb_impl`, `profiling_impl`: the
justfile's `impls`, `PLUGIN_SYSTEM.md`). The shared libraries are built once for a package
selection, so a program built by another invocation (a plain `cargo run -p render_regress`)
rebuilds them under the executables, which then do not start. The tool names the cases'
executables, so the recipe builds it first and then runs the build `render_regress exes
[cases]` prints: the cases' targets, the tool, the implementation libraries and the features
this selection gives them (`plugin_builder::implementation_arguments`, the list's owner).
`just render-regress <args>` runs the built tool.
A run without names runs the gate cases; a case marked `gate = false` (the cathedral's two:
their spread follows the machine's timing, rendering.md section 6) or `reference_only` (the
path tracer's image) runs only when named. Name cases to run some (`run voxel_craft` runs
every case starting with it). `--target-dir`
(default `CARGO_TARGET_DIR`, else `target`), `--exe-dir <folder>` runs kept executables
(a baseline), `--env KEY=VALUE` sets a switch on every case (an A/B, `HELIO_SHADER_FROM_DISK=1`
with an edited shader). Each case is one run of its executable; with `--lock` each run
takes the lock on its own (`<script> <who> timeout <limit> <exe> ...`, run by Git for
Windows' bash on Windows), so a full suite interleaves with other users of the GPU. On
this kind of machine (one GPU shared by several sessions) always pass the lock.

A gate or a bless also wants the machine's CPU to itself. The stored noise is a quiet
machine's, and a case that captures young histories moves with the machine's timing:
`gi_outdoor_default` (16 frames just after a look around) reads a lit `tile_max` of
0.008-0.010 beside a build or four busy cores, against 0.001 alone and a tolerance of 0.004
(GI's asynchronous read-backs land on other frames; rendering.md section 7, "On main's
head"). Where sessions share a build lock, run the tool holding it: `<build lock script>
<who> just render-regress run ...`. A failure of only that value on a busy machine is run
again on a quiet one before it is judged; it is never a reason to bless.

The exit code is 0 when every case passed, 1 when one failed, 2 when the tool itself
failed. A run whose burst shows event frames (over 5% of the image changed at once:
NVIDIA's lost G-buffer writes) is retaken once.

## Read the report

`report.md` is written to paste into a pull request. A table of cases, then for each case
what it guards and a row a value:

| column | meaning |
|---|---|
| measured | this run's value |
| reference | the stored value (for a distance to the stored image, the bless runs' mean distance) |
| noise | the largest leave-one-out deviation over the bless runs of one build |
| tolerance | `<= t` for a distance to the stored image, `± t` around the reference; `max m` a designed gate (the canopy's 20 speckle pixels) |
| verdict | pass, **FAIL**, or *report*: GPU times and the continuous temporal measures (deviation, mean change), reported only, never a failure |

A failure is a change: a fault, or an intended change that needs new references. Look at
`difference_<id>.png` and `mean_<id>.png` in the case's folder before deciding which.

## Refresh references after an intended change

```
just render-regress bless <cases> --lock <gpu lock script> --who <name>
```

Each case runs `runs` times (3; the noise floor needs at least 3). A run the others disagree
with (its smallest `tile_max` to another run over three times the others': a fault some runs
show) is set aside, written to `expect.toml`'s `set_aside`, and replaced; a bless whose runs keep
disagreeing fails, and that is a fault to fix, not a case to loosen. The stored image becomes
the runs' mean, each value's noise the largest deviation of one run from the others, and the
tolerance `max(3 x noise, the value's resolution)`. A reference case (`reference_only`, the
cathedral's path-traced image) runs once and only when named. Commit `regression/refs/` in
the plugin with the change; a reviewer reads the diff of `expect.toml` (every value that
moved, with its old and new noise) and looks at the reduced PNGs.

Never widen a tolerance by hand: if a case's spread is too wide to be useful, the case is not
deterministic enough and is fixed (a fixed step, a held clock, more frames) or left out with
the measured spread.

## Measure a burst by hand

`just render-regress measure <dir>`: the temporal measures (speckle pixels a frame,
temporal deviation, mean change, changing share, events) of the PNGs in a folder,
`shot_PP_*.png` grouped by pose (voxel_craft's `VOXEL_CRAFT_BURST`). This replaces
voxel_craft's `tools/flicker.py`.

## Add a case

Add a `[[case]]` to the plugin's `regression/cases.toml` (see the existing ones: `guards`
says which fault it would catch), make its executable deterministic (a fixed frame step,
the clock held or stepped by the frame, a fixed frame count), then bless it and check the
noise column: a case whose noise is a large share of what a fault moves is not useful.
A standalone example captures through Helio's `helio_capture::SurfaceCapture`
(`HELIO_CAPTURE`, `_FRAME`, `_FRAMES`, `_EVERY`, `_TIMINGS`) and takes the reference path
tracer's settings for a run through `helio_capture::reference_settings`
(`HELIO_REFERENCE_MAX_DEPTH=1`: a direct-light reference for a lighting model's view 22).

A `path_traced` metric can also measure parts of the image (`regions`): each region is a
mask another case stores (a reference-only case capturing a debug view of the same pose that
marks a kind of surface), the pixels above `above` in its largest channel or (`channel =
"r" | "g" | "b"`) in that channel's excess over the others, or (`outside = true`) the rest;
the values are `<id>.<region>.ratio` and `.mre`. `voxel_craft_pose0_direct` measures the
canopy and the ground that way.

`run <name>` runs every case whose name starts with it, references included: `run
voxel_craft_pose0` also runs `voxel_craft_pose0_reference`, `_surfaces` and `_direct`. Name
a family's variants so that one is not another's prefix where that matters
(`lights_many_1k` and `lights_many_10k`, with references `lights_many_path_traced_1k`).
