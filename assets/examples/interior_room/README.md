# Interior Room

One furnished room for judging materials, lighting, shadows and temporal quality.

```sh
cargo run --release -p pulsar_engine -- --project-path assets/examples/interior_room
```

The editor opens looking at the shelf. What to look at:

| What | Where |
|---|---|
| Metal and paint at four roughnesses (0.05, 0.25, 0.5, 0.8) | the balls on the shelf |
| Colour bounce from strong walls onto a white one | the red wall and the green window wall |
| Sun shadows of thin geometry | the slats across the window, and their stripes on the floor |
| Several lights at once: sun, floor lamp, ceiling panel | the whole room |
| Edges and fine detail that shimmer when temporal filtering is weak | chair and table legs, window slats, while the camera moves |
