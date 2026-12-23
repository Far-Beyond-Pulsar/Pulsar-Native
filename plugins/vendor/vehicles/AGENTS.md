# Vehicles (`pulsar.vehicles`)

Read `README.md`, then Pulsar-Native's `AGENTS.md` and `.agents/PLUGIN_SYSTEM.md`.

- **Let the other plugins do their work.** Bodies, colliders, rays, surfaces and joints are physics', meshes the meshes
  plugin's, every sound audio's, actions and mappings input's. When one of them cannot do something a vehicle needs,
  change that plugin; do not copy it here, and do not work around its absence.
- `vehicles_sim` depends on no engine crate. A step allocates nothing, reads no clock, draws no random numbers and
  iterates no hash map; everything it carries over is in `VehicleState`.
- `sim/src/{spec,state,step,coupling}.rs` are what the other modules are written against. The rest of `sim/src` is behind
  the functions `step.rs` calls.
- SI units; a field in another unit says so. +Y up, a vehicle looks along -Z, +X is its right.
- A property that names a file ends in `_asset`: packaging follows properties by that name.
