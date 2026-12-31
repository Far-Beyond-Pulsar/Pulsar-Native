# Two Zones

One world that two servers share. `zones.json` cuts the level at the yellow line: the server of the `north` zone has
what is on one side of it, and the server of the `south` zone what is on the other. A player joins at a gateway and
sees one world. The red drone floats north on its own and changes servers as it crosses, and so does your character
when you walk after it. An object changes servers 4 m beyond the line, not on it.

Build the server and the game. From the Pulsar-Native repository root:

```bash
cargo build --release -p pulsar_package -p scenedb_impl -p profiling_impl -p pulsar_workspace_hack --features scenedb_impl/gpu
cargo run --release -p pulsar_package -- package --project assets/examples/two_zones --out out/two-zones-server --server
cargo run --release -p pulsar_package -- package --project assets/examples/two_zones --out out/two-zones
```

Then start the gateway and both zone servers, each in a terminal of its own, with the same secret of at least 16
characters in `PULSAR_ZONE_SECRET`:

```bash
out/two-zones-server/two_zones-server --zones assets/examples/two_zones/zones.json --gateway 1 --port 7777
out/two-zones-server/two_zones-server --zones assets/examples/two_zones/zones.json --zone north --world north.world
out/two-zones-server/two_zones-server --zones assets/examples/two_zones/zones.json --zone south --world south.world
```

Start the game, `out/two-zones/two_zones_game`, with `--connect 127.0.0.1:7777`. Walk with WASD and look with the mouse.

Each zone keeps what it has in its world file. Delete `north.world` and `south.world` to begin again. How the
servers hand things over is on the
[Multiplayer](https://pulsarnative.com/docs/engine-dev/multiplayer/multiplayer-game) page.
