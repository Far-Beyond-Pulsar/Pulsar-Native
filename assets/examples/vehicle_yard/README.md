# Vehicle Yard

One car to drive, among shapes made from the engine's own primitives: a ramp with crates behind it straight ahead, sleepers and a kerb to
the right, grass, sand and ice to the left, a 25 % hill behind.

```
cargo run --release -p pulsar_engine -- --project-path assets/examples/vehicle_yard
```

Press Play.

| | Keyboard | Gamepad |
|---|---|---|
| Accelerate | W, Up | right trigger |
| Brake, and back up from standing | S, Down | left trigger |
| Steer | A and D, Left and Right | left stick |
| Handbrake | Space | bottom button |
| Shift by hand | E up, Q down | shoulders |
| Back on its wheels | R | top button |

The car's files are in `assets/vehicles`. Save one while the game runs and the car drives as it says from then on. Select
**Car** to see its readouts (speed, revs, gear) in the inspector. The engine, tyres, gear changes and hits use the
Vehicles plugin's sounds.

The car's body and its wheel are `hatchback.mesh` and `road_wheel.mesh`, made by `scripts/vehicle_yard_meshes.py`
from numbers alone, so they carry no licence. Change the script and run it again to reshape them.
