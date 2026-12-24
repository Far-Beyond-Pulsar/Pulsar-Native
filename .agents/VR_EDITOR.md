# VR editor

Editing a level from inside it, with real editor panels in the scene.

**Built: the editor in a headset (OpenXR, Vulkan) with controllers, and a
desktop preview that needs no headset.**

## Decisions

- Quest-style controllers first, on PC.
- The line the dominant hand shows depends only on where it points, with no button
  to choose it: a panel gets the panel pointer (solid blue, cursor on the
  panel), a selectable object gets the selection line (dashed amber), and
  otherwise the controller is just a hand. Whatever the ray meets first wins.
  A hand that holds or touches something shows no line.
- Two modes, left handed and right handed. The dominant hand has the pointer
  and cursor; the other hand holds the windows and panels. The setting is
  `editor.vr.dominant_hand` (Editor Settings, VR page; also on the preview's
  card).
- The off hand carries a dock: small previews of its panels directly above the
  hand, and above them a main display showing one panel at working size. A
  shortcut on that hand switches the shown panel. Pointing at a preview with
  the dominant hand and pulling the trigger switches to it too.
- Panels attach to hands. A hand cannot point at the panel it holds.
- Panels are not windows of their own, and no second UI renderer draws them.
  A panel stays docked in its editor window and its pixels are copied into a
  texture.
- VR is a core concept of the engine and editor, not a plugin, so that every
  editor and plugin can build on it. It lives in crates of its own; existing
  core code gains only small connections to them.

## Editor Settings → VR

- **Interface** controls panel and hand-dock scale, the distance used when placing a floating panel, and the view-panel slide animation. Existing floating panels keep their world anchors until repositioned.
- **Controls** contains dominant hand and thumbstick panel scroll speed.
- **Movement** controls horizontal speed, vertical speed, and snap-turn angle. Each movement control can be disabled by setting it to zero.

Changes apply in a running session. The desktop VR preview uses the same panel placement and sizing settings. Panel scale changes the spatial size of the existing exported surface and its pointer target together.

## Panel textures

`gpui::TextureExport` (`crates/ui/wgpui/src/texture_export.rs`): the renderer
copies an element's rectangle out of the window's composed frame into a
texture on the same device, after each frame the window draws. It costs one
GPU copy per exported region per drawn frame and nothing while the window is
idle.

The layer cache's texture retention (`layer.rs`) was the first idea and does
not fit: it holds one layer's own primitives, refuses a layer with nested
layers (any real panel has them), and bakes only on frames that re-record it.

What follows from copying composed pixels:

- A panel must be on screen in the editor to be shown. One behind another tab
  is not.
- A menu opened over the panel appears in its copy; a part of a menu outside
  the panel's rectangle does not.
- Texture resolution is the panel's size on screen. A small docked panel is a
  small texture.
- Input is simple: a mouse event dispatched to the same window, at the same
  place, reaches the panel. Hover, drags, scrolling and typing work as with a
  mouse.

## Code

| Crate | What |
|---|---|
| `crates/core/pulsar_vr` | Poses, handedness, panels, the hand dock (`dock`), hit tests, the pointer rules, grabbing and attaching to a hand, the desktop camera math, a game's controllers as one pad (`gamepad`) and its place in the level (`seat`). Depends only on `glam`, plus OpenXR behind the `openxr` feature (`xr`: reading controllers and head); unit tested |
| `crates/core/pulsar_vr_overlay` | `OverlayFrame` (panels, lines, rings), published as the viewport payload `VR_OVERLAY`, and its pass in the frame's `Display` slot, over the final image, so panel text is not tone mapped or blurred by the temporal resolve. Editor only, and out of the graph while nothing is published |
| `crates/core/pulsar_vr_runtime` | The headset. `boot` makes the GPU through OpenXR, `watch` notices runtimes starting, `rig` places the room in the level, `session` runs the headset's frame loop (tracking, controllers, one renderer per eye, the overlay), `shared` is what it and the editor tell each other. No UI dependency |
| `crates/editor/ui_vr` | What editor UI needs: `panels` (any panel as a VR panel), `workspace` (which panels are where), `publish`, sending pointer events on to panels, the dominant hand setting, the desktop preview, `headset` (the editor while a session draws) and `toolbar` (VR in an editor's toolbar). Registers the overlay pass as the engine's own |

Beside these, the connections in existing code:

- Renderer: `HelioRenderer::set_eye_view` (draw from a headset eye),
  `RayAction` pointer events (select, add to selection, move, from a ray),
  `editor_surface_hit` / `editor_ray_hit`, and an off-centre
  `FrameProjection::Eye`.
- `render_runtimes`: `engine_device_descriptor` (the engine's device for a host
  that makes it another way) and a `SubmitGate` (the window's permission to
  submit, offered by `ui_helio_viewport::SurfaceTarget`).
- WGPUI: `TextureExport`, `WgpuOptions::gpu_factory` and
  `WgpuSurfaceHandle::submit_lock`.
- `helio-xr`: `create_wgpu_device_for`, and controller input with analogue
  trigger and grip, stick clicks and both aim poses.
- The level editor's frame pump moved to `ui_common::frame_pump`. It polls when something
  happened; the headset asks for every frame while it is in use (`keep_running`).

## A packaged game in a headset

`pulsar_game::headset` (Windows, Linux, Android) runs a game through OpenXR without the editor:
`HeadsetGpu` makes the device through the runtime, `HeadsetGame` paces the game loop on
`xrWaitFrame`, draws each eye with its own renderer and publishes the controllers as
`GamepadChanged`. It also gives the tick the player's head (`head_view`), so component systems, sounds
above all, see and hear from the head instead of the camera the player is seated at. Android reaches it through `pulsar_game::android::run_headset`; the Quest platform
plugin builds that entry (`.agents/PLATFORM_PLUGINS_PLAN.md`, section 6). No desktop entry calls it
yet. Nothing of it has run.

## Building on it

- **Offer a panel in VR** (any editor, including a plugin's): pass its content
  through `ui_vr::panels::exportable` with a `PanelKind` (an id prefixed by its
  owner, a title, where it starts). It appears in the preview's list once
  drawn. The list is a global of the UI framework's `App`, so a plugin
  library's panels reach the same list.
- **Show the preview in a viewport:** `ui_vr::preview_card(renderer, mailbox)`.
  The level editor lists it in its viewport's Overlays menu
  (`ui_level_editor/src/ui/vr.rs`).
- **Use the rules:** `pulsar_vr` has no GPU or UI dependency.
- **Draw in VR:** publish an `OverlayFrame`. A viewport has one such payload
  for now, so two publishers on one viewport would replace each other.
- **VR in another editor's toolbar:** `ui_vr::toolbar_button(renderer)`; the
  headset shows that renderer's level.
- **Read the headset:** `pulsar_vr_runtime::tracking()` (head, hands, held
  trigger and grip). `take_actions()` has one reader, the editor.

## What the overlay follows

Each overlay point says what it keeps its place against
(`pulsar_vr_overlay::Follows`), so nothing trails what it is attached to,
however slowly the UI publishes:

- `View`: stored in view space; the pass's vertex shader places it with the
  camera of the frame it draws. The desktop preview's hands and dock use it,
  and while only the camera moves nothing is republished.
- `Hand`: stored relative to a hand; the headset session places it each
  headset frame with that frame's tracked pose.
- `World`: floating panels and points on objects.

Helio draws all of it, in the `pulsar.vr_overlay` render feature Pulsar
registers; the UI framework only fills each panel's texture.

## Desktop preview

The viewport's **Overlays** menu, **VR Panel Preview**. The editor camera is
the head, the mouse is where the dominant hand's controller points, and both
hands are drawn as rings low in the view. Hierarchy, Properties and World
Settings start in the off hand's dock. The card chooses the dominant hand and
puts each panel in hand, floating, or off.

- With the mouse over the viewport, `]` and `[` show the next and previous
  panel (standing in for the off hand's shortcut). Clicking a preview, or
  scrolling over the row, switches too. The shown panel's preview is framed in
  blue, a pointed-at one in white.
- Over a panel: clicks, drags and scrolling go to the real panel.
- Over an object: the viewport's own click selects it.
- The pointer is solved along the mouse's ray from the eye, so what is under
  the cursor is what is pointed at; the drawn line starts at the dominant hand.
- Floating panels stand on the dominant hand's side, away from the dock.
  "Float" again brings one back in front of the camera.

Limits:

- Level editor panels that share a tab group are not on screen together. One
  behind another tab shows what it last showed (blank if never seen) and takes
  no input until its tab is in front in the editor. Bringing the tab forward
  when the dock switches to it is not done.
- Panels and lines draw over everything, with no occlusion by the scene.
- A panel's content changes alone repaint the viewport at most 10 times a
  second.
- Grabbing a panel is implemented and tested in `pulsar_vr` but the preview
  has no gesture for it; use the card.

## In the headset

**Starting.** OpenXR has to take part in making the GPU, so the choice is made
when the editor starts: if a VR runtime's server is running and has a headset,
the engine's one device is made through it (and the log says `GPU made through
OpenXR`). Otherwise, or on any error, the usual device is made. Set the
`PULSAR_NO_VR` environment variable to never try. The renderer backend has to
be Vulkan (Editor Settings, Renderer / Device, Graphics Backend: Vulkan or
Automatic).

**The toolbar** (level editor) shows nothing until a runtime runs, then:

| It shows | Meaning |
|---|---|
| **VR: switch to Vulkan** | Another graphics backend is chosen. Clicking chooses Vulkan; then restart |
| **Enter VR** | Ready. You appear at the viewport camera, facing its way, on the room's floor |
| **Exit VR** (put on headset) | A session is up; the part in brackets shows while the headset is not worn |
| **VR: restart** | The runtime started after the editor, or startup failed (the tooltip says why). Save, close and open the editor again |
| **VR options** | The dominant hand, and each panel in hand, floating or off |

**Controls** (Quest; roles, not sides, so left handed mode mirrors them):

| Control | Action |
|---|---|
| Dominant trigger | Use a panel; select what the pointer is on; over empty space, clear the selection |
| Dominant A / X, on release | Add or remove the pointed-at object |
| Dominant A / X + grip, held | The quick menu (below) |
| Dominant B / Y | Close the quick menu; else cancel the move; without one, clear the selection |
| Dominant grip | Move the selection, held where the pointer was: moving or turning the hand carries it. One undo step |
| Dominant stick | Up and down scrolls a panel (over the previews, steps through them); left and right snap-turns 30 degrees |
| Off hand stick | Fly where you look, 4 m/s |
| Off hand grip + stick | Fly up and down |
| Off hand stick click | Show the next panel in the dock |
| Off hand X / A | Undo |
| Off hand Y / B | Redo |

**The quick menu** (`pulsar_vr::radial`, `ui_vr::quick`). Holding the dominant
A / X and grip together, pressed in either order, opens a ring 55 cm along the
hand's ray, facing the head, where it stays. Point into a slice, or push the
dominant stick toward it, and let go of either button to do it. Let go with the
hand on the middle, or press B / Y, to do nothing. While it is held, and until
both buttons are up, the trigger, grip, stick and A / X do nothing else (a move
the grip had started ends as its own undo step). The level editor offers,
clockwise from the top: Duplicate, Turn right 45°, Bigger, Delete, Content
Drawer, Undo, Smaller, Turn left 45° (`ui_level_editor/src/ui/vr.rs`; Redo is
the off hand's B / Y); turns and sizes are
about each selected object's own origin, one undo step an object. Another
editor passes its own actions to `ui_vr::toolbar_button`. The picture is
painted once for each highlighted slice with the editor's font and shown as a
translucent overlay panel. It is placed and highlighted once a window frame,
like the panels.

**A panel in view** (`Placement::View`, `pulsar_vr::view`) is held low in the
middle of the view wherever the head turns, and slides up from below it when it
first shows. It is drawn with `Follows::Head`, which the session places with the
newest head pose each headset frame, once for both eyes; the pointer meets it
where the head was at the last window frame. The slide moves once a window
frame. One panel at a time can be there; any panel can ("In view" in VR options
and the preview card), and a quick menu entry can toggle one
(`QuickAction::toggle_in_view`).

**The content drawer** (`ui_vr::panels::CONTENT_DRAWER`) is not otherwise on
screen, so `ui_core` declares it, and while VR asks for it
(`ui_vr::panels::is_wanted`) the editor window draws it docked under the editor
area at 1100 × 440 logical pixels, wrapped with `exportable`. It is docked so
that nothing overlaps it or the other exported panels, it replaces the desktop
drawer (floating or docked) meanwhile, and the saved layout is not changed.
In the headset, two trigger pulls in one place within half a second are a
double-click. Dragging from the drawer into the scene is not built.

**How a frame goes.** The session thread ("VR headset" in the Tasks window) is
paced by the headset. It locates the eyes and controllers, moves the rig,
places the overlay's hand points, and draws each eye with its own engine
renderer of the level (so each has its own temporal history), into one layer
each of the runtime's image. Its renderer runtime is "Headset (both eyes)". The
UI thread reads the same tracking once per window frame (`ui_vr::headset`):
pointer, panels, selection and moves go to the viewport renderer's pointer
queue, so they are undoable exactly like the mouse's.

**Threads and the GPU queue** (`session/turns.rs`). Renderers of one level share
its GPU copy and are drawn one at a time, so the eyes take the same turn as the
viewports (`render_runtimes::drawing`). Begin, release and end also have the
window's submit lock to themselves, because OpenXR uses the Vulkan queue in
them; the UI renderer holds it while it submits and presents. Take the drawing
turn first, then the lock. A replaced window device brings a new lock, and
`render_runtimes` keeps the latest one offered (and the latest device).

**Coming back.** When the GPU is lost, the window system asks for another, and
it is made through OpenXR too. The old OpenXR instance is closed first and a
new one opened, retrying for a few seconds: after a real GPU crash Meta's
runtime refused the old instance, and the loader allows one at a time.
The editor then enters VR again by itself, where the user was, once the level's
viewport has been built on the new device and stayed ready a few seconds. A
session that fails for another reason is entered again the same way. Both are
limited, so a crash that repeats does not loop: three replacements in ten
minutes (then an ordinary device, and the toolbar says to restart), and three
re-entries unless a session lasted two minutes in between.

**The Vulkan instance must be 1.3**, as wgpu's own is
(`helio_xr::create_wgpu_instance`). wgpu uses what 1.3 made core without
enabling extensions, judging by the device. With a 1.2 instance it believed
image robustness was on and left shader texture reads unchecked: on 2026-11-30
every run on such a device lost it while a heavy pipeline was starting, in VR
or not.

**The desktop while in VR.** Only the eyes draw the level. The viewport VR was
entered from shows a half-size copy of the left eye at about 30 a second,
cropped to fill it (`session/mirror.rs`, `render_runtimes/headset.rs`,
`HelioRenderer::set_stand_in`), and still takes the editor's pointer events and
commands in those frames; every other runtime waits, keeping its last frame,
and builds nothing. When the headset stops drawing (taken off) for a second,
and when the session ends, they draw as before. Copying reads the headset's
image, so an empty pass then lays it out for drawing again before OpenXR takes
it back.

**Timing.** While the headset is worn, `engine.log` gets a `VR timing:` line
every two seconds: frames drawn against the headset's refresh rate, refreshes
missed, the headset thread's time waiting for the runtime, waiting for the
editor's GPU locks, in OpenXR calls and recording the eyes, and each eye's GPU
time with its costliest passes (`session/timing.rs`).

**Profiler scopes.** The headset thread records under the thread name
`VR headset`: `VR::frame` (one headset frame, from the pacing wait to its
submission) around `VR::wait for headset (xrWaitFrame)`, `VR::wait for GPU
locks`, `VR::xrBeginFrame`, `VR::locate eyes (xrLocateViews)`,
`VR::read controllers`, `VR::acquire headset image`, `VR::record eyes` (with
`VR::record left eye` and `VR::record right eye`), `VR::mirror`,
`VR::release headset image` and `VR::xrEndFrame`. The thread also declares
what each scope is, marks the "VR headset" frames and their budget, names each
eye's GPU lane and reports the runtime's display predictions
(`session/report.rs`; `.agents/PROFILER.md`, "Headset").

**Performance.** VR draws the level twice a frame at the headset's resolution
(1616 x 1648 per eye on a Quest 3S through Meta's runtime).
Helio's single-pass stereo (`render_xr`) is not used: it refuses graphs that
trace rays, and several passes have never run on a headset.

**Tests.** `pulsar_vr` and `pulsar_vr_overlay` hold the rules. In
`pulsar_vr_runtime`, a test draws both eyes into a two-layer image without a
headset, and `tests/headset.rs` (ignored; see its header) makes the GPU through
OpenXR and runs a real session.

**Not checked yet** (2026-11-30, Quest 3S: making the device, and starting and
ending a session, are checked; the headset was not worn): frames shown in the
headset, tracking, the controllers, panels and moving objects in VR, frame
rate, and the toolbar in the running editor.

**Not built:** grab gestures for panels (`pulsar_vr` has the rules), rotating
objects, grabbing the world, occlusion of panels by the scene, controller
models, text entry, file dialogs, menus larger than their panel, haptics, and
an interface for plugins to react to the controllers. A panel still has to be
on screen in the editor to update or take input. The UI side runs only while
the editor window draws, so do not minimize it.

Open question: with floors and walls selectable, the selection line is on
almost always. Decide in the headset whether to limit its range or let
objects opt out.
