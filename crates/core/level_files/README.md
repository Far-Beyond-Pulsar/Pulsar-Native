# level_files

A level as files on disk.

- Owns: the two forms of a level (one `.level` file, or a header and one file per object), turning one into the other, writing only what changed and never over what another program changed since (`Saved::conflicts`), finding and following what another program changed (`SplitLevel::outside`, `SplitLevel::follow`), the journal that finishes an interrupted save (or leaves it, when the files are others by now), and the index of what a level's objects are.
- Entry points: `read`, `SplitLevel::save`, `split_into_regions`, `convert_to_one_file`, `Index::open`.
- Layer: kernel.
- Must not depend on: the scene, reflection or any plugin. Component data is JSON here.
- See: `docs/public/docs/engine-dev/scene-data/level-files.md`.
