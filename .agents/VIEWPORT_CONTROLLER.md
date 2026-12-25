# Game controller input in the level viewport

Fly the camera, select at a crosshair and move the selection with a game
controller. Mouse and keyboard work as before and can be mixed with it.

## Controls

| Control | Nothing selected | With a movable selection |
|---|---|---|
| Left stick | fly the camera, level with the ground (high over it, where it looks) | move the selection over the ground, relative to the camera |
| Right trigger / left trigger | camera up / down | selection up / down |
| Right stick | turn the camera | turn the camera |
| Left bumper (hold) | | left stick and triggers fly the camera, keeping the selection |
| Right bumper (hold) | 3x speed | 3x speed |
| A (bottom face button) | select at the crosshair | the same; on empty space, clear |
| X (left face button) | add or remove at the crosshair | the same |
| B (right face button) | | revert the move in progress, else clear the selection |
| D-pad left / right | undo / redo | undo / redo |

The layout follows the usual console and editor schemes: twin sticks to fly
with the triggers for height, and, while holding objects, translation on the
ground plane relative to the view with the camera stick left free (as in
console level editors such as Halo's Forge). B backing out of a move is the
grab-and-cancel of Blender's modal transform.

- **Crosshair:** shown while the controller is the input in use. Any key press
  hides it and makes the controller inert until it is touched again: a button
  press, or a stick or trigger pushed past 35% (a stick already held, or one
  drifting, does not count). The button press that brings the crosshair up does
  nothing else. Mouse input does not change it.
- **A held stick never changes target.** Selecting while flying, deselecting or
  reverting while moving, and pressing or releasing the left bumper make the
  left stick and triggers wait until they are released.
- **Undo:** one move is one `Move` step. It ends when the left stick and
  triggers have rested for 0.15 s, or at once on A or X, a mouse click, a
  selection change, a key press, or the viewport no longer taking input. It is
  reported as a `CompletedDrag`, so it is recorded exactly as a gizmo drag is.
  The renderer queues these and the D-pad's undo and redo in one list
  (`ViewportEdit`), so the editor applies them in the order they happened.
- **Undo and redo** on the D-pad are the keyboard's, on the level's whole
  history, and work whatever tool mode is selected. Pressed during a move, the
  move ends first and is the step undone. A held stick must be released before
  it moves anything again.
- **Snapping:** the location snap applies as in a gizmo drag (the pivot lands
  on the grid), except that an axis asked for less than half a step stays put.
- **Speeds** are per second, scaled by the frame's duration. The camera uses
  the viewport's camera speed (and its altitude scaling); the selection moves
  at 0.6 m/s per metre from the camera, at least 1 m/s.
- **Dead zones:** sticks 15% radial, rescaled, full at 95%; triggers 8%.
- **Axis-aligned views:** the left stick pans (or moves the selection in the
  view plane), the triggers zoom (or move it toward and away from the viewer),
  and the right stick does nothing.
- The controller is ignored while the editor window is unfocused, the viewport
  is hidden, or a game is playing. With a tool mode other than Level Edit
  selected, it only drives the camera. Only the primary viewport takes it;
  split-off viewports do not.

Dead zones, speeds and bindings are constants; there are no settings for them.

## Code

| Where | What |
|---|---|
| `ui_level_editor/src/ui/viewport/controller/mapping.rs` | Pure: dead zones, curves, buttons, which input is in use |
| `.../controller/device.rs` | gilrs reports to `mapping` events. The editor uses gilrs itself: it cannot depend on the input plugin |
| `.../controller/mod.rs` | The service thread, the gate the UI renews each frame, the crosshair |
| `engine_backend/.../helio_renderer/pad_control.rs` | `PadInput` (in `CameraInput.pad`), `PadAction`, rates, camera-or-selection routing |
| `.../renderer/pad_move.rs` | Applied once a frame on the render thread |
| `.../interaction/nudge.rs` | A cursorless move of the gizmo drag's targets |

## Flying between planets

The same camera (`helio_renderer::fly_camera`) serves the keyboard, the
controller and the game's fly camera.

- **Near the ground** forward is level and the view turns with the local
  vertical. **High over it** (`camera_ground::flight_freedom`: from 500 m, whole
  at 5 km) forward goes where the eye looks, looking up goes on past the
  vertical, and what the eye looks at stays in place while the horizon rolls to
  the nearest planet's. Looking straight along the vertical (at the planet
  ahead) there is no level way round, so the horizon waits until there is.
  Speed grows with the height over the ground, as before.
- **Focus** (F, or a double-click in the viewport) flies to the selected object
  (`HelioEditorMailbox::fly_camera_to`, `camera_travel`): 0.4 s to a thing in the
  room, about 3 s to another planet, its speed even on a logarithmic scale at
  both ends. The path leaves along the vertical it starts at and comes down along
  the one it ends at, so it goes through neither planet. Any camera input on the
  way takes it over.
- A click on a planet's ground selects it from any distance
  (`INSTANCE_PICKING_PLAN.md`, P1).
