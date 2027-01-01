# Interior Room

One furnished room for judging materials, lighting, shadows and temporal quality.

```sh
just run-linked --project-path assets/examples/interior_room
```

`just run-linked` builds the editor with every plugin linked into it, so it needs
[`just`](https://github.com/casey/just). A plain `cargo run` does not build the plugins.

The editor opens looking at the shelf. What to look at:

| What | Where |
|---|---|
| Metal and paint at four roughnesses (0.05, 0.25, 0.5, 0.8) | the balls on the shelf |
| Colour bounce from strong walls onto a white one | the red wall and the green window wall |
| Sun shadows of thin geometry | the slats across the window, and their stripes on the floor |
| Several lights at once: sun, floor lamp, ceiling panel | the whole room |
| Edges and fine detail that shimmer when temporal filtering is weak | chair and table legs, window slats, while the camera moves |
