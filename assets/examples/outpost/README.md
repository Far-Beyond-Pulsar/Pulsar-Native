# Outpost

One small level with voxel ground, a guard that walks about on it, a crate that falls onto it, sounds and scripts: walk to the three beacons to light them. Walk with WASD, look with the mouse, and press F1 to look around as a spectator. It uses no Rust code, so **Play** runs it without building anything first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/outpost
```

The automated tests package this sample and play it to the end (`plugins/installed/tests/integration/outpost.rs`).
