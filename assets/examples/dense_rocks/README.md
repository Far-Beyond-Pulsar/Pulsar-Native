# Dense Rocks

A field of 480 rocks with about 39 million source triangles, for checking virtual geometry and streaming.

```sh
cargo run --release -p pulsar_engine -- --project-path assets/examples/dense_rocks
```

The three rock meshes in `assets` were generated from noise for this sample, so they can be shipped. Each has 81,920 triangles. Every rock has `virtual_geometry` on, so nearby rocks show full detail and far ones draw fewer triangles.

What to check:

- Fly forward through the field. Detail should arrive without visible holes or popping.
- In the project settings, set **Virtual Geometry**, **Mode** to **Off** and compare the frame time and the picture.
