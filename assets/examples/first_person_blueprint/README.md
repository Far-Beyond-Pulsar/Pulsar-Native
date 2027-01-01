# First Person Blueprint

The same game as the [First Person sample](../first_person/README.md), with its scripts made in the Blueprint editor: throw three switches to open the door, then walk out. Walk with WASD, look with the mouse and use a switch with E. **Play** runs it without building anything first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/first_person_blueprint
```

`just run-linked` builds the editor with every plugin linked into it, so it needs
[`just`](https://github.com/casey/just). A plain `cargo run` does not build the plugins.

Open a class in the `classes` folder to see its graph.

| Class | What it does |
|---|---|
| `Rules` | Counts the thrown switches, writes the HUD and restarts the level after a win |
| `Switch` | Drops the switch and stops it from being used again |
| `Door` | Counts the thrown switches and slides up when it has three |
| `Exit` | Wins the match when the player walks into it |

## The same game in Rust

`rust_reference/classes.rs` holds the same four classes written with the Rust API. A project that wants them puts them in its `src` folder in place of the Blueprint classes. It then needs the Gameplay and UI Editor plugins, which the file names.

| Blueprint node | Rust |
|---|---|
| On Begin Play | `Class::begin_play` |
| On Tick | `Class::tick` |
| On Interacted (any object) | `cx.listen_named("Interacted")` |
| On Interacted (this object) | The same, and compare the first field with `cx.entity.bits()` |
| On Match Ended | `cx.listen::<MatchEnded>()` |
| On Begin Overlap (this object) | `cx.listen_own::<BeginOverlap>()` |
| A variable, Get and Set | A field of the class |
| Delay | Count `delta_seconds` down in `tick` |
| Set Text of the widget | `WidgetComponent::set_parameter(.., ValueClass::Text, ..)` |
| Set Enabled of the interactable | `cx.edit::<InteractableComponent, _>(..)` |
| Translate, Set Position | `cx.world.get_mut::<Transform>(cx.entity)` |
| Is Mine | `cx.is_mine(entity)` |
| End Match | `cx.end_match(true)` |
| Restart Level | `cx.restart_level()` |

Two automated tests play the level to the end without a window: one with the Blueprint classes, one with the Rust classes in their place.
