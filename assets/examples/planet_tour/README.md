# Planet Tour

A walk over the voxel planet of `voxel_planet`, past changes that are saved in the level. The seed, the camera and the edits are fixed, so every run shows the same ground.

```sh
cargo run --release -p pulsar_engine -- --project-path assets/examples/planet_tour
```

The level holds 39 brush edits: a crater, a trench, a stone tower with a sandstone cap and a sandstone gate over the path.

## Fly the path

`flights/tour.json` moves the camera 160 m at 20 m/s, through the gate, with the same keys on every run. To fly it and record frame times, give the tool a copy of the project, because the editor writes into what it opens:

```sh
cp -r assets/examples/planet_tour /tmp/planet_tour
just editor-flight --project /tmp/planet_tour --out /tmp/tour-results --flight assets/examples/planet_tour/flights/tour.json
```
