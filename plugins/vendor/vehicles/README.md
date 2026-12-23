# Vehicles

`pulsar.vehicles`: cars, trucks and trailers on a physics body.

## A car in a level

1. Give an object a `VehicleComponent`; the body, mesh, sound source and player input it is built from come with it.
2. Pick a `.vehicle` file as **Vehicle Asset**. Five are in `plugins/Vehicles/examples/`.
3. Add a child object for each wheel, named as the file says (`Wheel_FL`, ...), or with a `VehicleWheelComponent`. Its mesh
   turns about the car's left-right axis; give it no collider.
4. To drive it, pick `plugins/Vehicles/input/mappings/IMC_Vehicle.inputmap` as **Mapping** of its Player Input: W, S, A, D or
   the arrows, Space for the handbrake, E and Q to shift by hand, R to put it back on its wheels; on a gamepad the
   triggers, the left stick, the bottom button, the shoulders and the top button.

A script or an NPC drives with the same inputs (`set_drive`, `set_handbrake`, `shift_up`, ...), reads how it does and hears
`gear_changed`, `wheel_landed`, `skid_started` and the others. A file saved while the game runs is driven at once. What is
wrong with a vehicle is in the Problems panel, by the object's name. Vehicles make no sound yet.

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
