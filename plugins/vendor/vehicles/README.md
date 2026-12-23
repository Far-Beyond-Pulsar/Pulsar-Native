# Vehicles

`pulsar.vehicles`: cars, trucks and trailers on a physics body.

**State: interfaces only.** The types and the order of a step are there; the physics in it, the files and the component's
behaviour are not. A placed vehicle does nothing yet.

It is built on other plugins and requires them (`pulsar-plugin.toml`): physics moves the body and finds the ground, meshes
draws the body and wheels, audio plays the engine and the tires, input reads the player. With one of them disabled, so is
this one, and the Extensions window says which it needs.

| Crate | Path | What |
|---|---|---|
| `vehicles_sim` | `sim/` | Tires, suspension, driveline, assists, and a test bench. No engine crate |
| `vehicles_assets` | `assets/` | The `.vwheel`, `.vengine` and `.vehicle` files, and the vehicle they make together. No engine crate |
| `vehicles_component` | `component/` | The component, and the driver physics calls before each step (`physics_api::drive`) |
| `vehicles_plugin` | `.` | The root crate: every registration |

```bash
cargo test -p vehicles_sim -p vehicles_assets
cargo test -p vehicles_component -p vehicles_plugin
cargo test -p installed_plugins --test plugin_contracts vehicles
```
