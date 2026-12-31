# Long Road

Three levels that follow each other without a loading screen: a valley, a canyon and an ice field. Follow the road
through the tunnels to the green pad. Walk with WASD and look with the mouse. The sample uses no Rust code, so
**Play** runs it without building anything first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/long_road
```

## How it is put together

| File | What it does |
|---|---|
| `scene/valley.level`, `scene/canyon.level`, `scene/ice.level` | The three levels. Each one streams: only what is near the player is in the world, a tree or a rock from about 96 m, and the larger ground from further away |
| `src/classes/Gate/class.ts` | Loads the level in its `next` variable when the player reaches it |
| `src/classes/Rules/class.ts` | Shows the name of the place and starts again after a win |
| `src/classes/Exit/class.ts` | Wins the match when the player reaches the pad |
| `Pulsar/project.json` | Names the levels to package, and turns the loading screen off with `loading_screen` |

The tunnel at the end of a level looks the same as the tunnel at the start of the next one. The gate is in the middle
of the first, and the player starts in the middle of the second. Walls that stand across both tunnels hide what is
outside. The first level plays on while the next one is read, so the player may be a few steps past the gate when the
levels change, and is then put back to the middle.

The automated tests package this sample and play it to the end (`plugins/installed/tests/integration/long_road.rs`).

## Things to try

- Add a fourth level: copy `scene/canyon.level`, set `next` on its gate, and add its name to `levels` in
  `Pulsar/project.json`.
- Set `loading_screen` to `true` and see the difference at a gate.
