# Test scripts for baked lighting

The scripts that tested "Bake lighting" in the editor (Pulsar-Native 3269) on a Windows PC with an RTX 4090 and Vulkan.
They are kept here so that the next round can use the same views and steps. They are not part of the engine's build.
The paths in them (`D:/pulsar-builds/...`) belong to that PC: change them for another one.

| File | What it does |
|---|---|
| `make_room.py <project> <checkout>` | writes the test room (`room.level` and its two meshes) |
| `build.sh editor\|rerun\|tests\|plugins` | builds from the current checkout and keeps the programs with their commit |
| `run.py <tag> <project> <level> <minutes>` | starts the kept editor off the desktop, does the steps in `steps/<tag>.txt` over MCP, closes it |
| `measure.py <folder> <picture>...` | median colour of fixed patches of the room's pictures |
| `tests.sh`, `run-tests.py` | run the kept test programs one at a time |
| `steps/` | the steps of every run: `b` and `e` before the fixes, `h` and `i` after the first, `l` and `m` after the second; `j1` to `j6` open a saved level again, `k` is Play |

The cathedral is the repository's own level, copied to a project of its own with its meshes. Debug view 62 is the
reference path tracer, 0 the normal picture.

## The second fix (`b8d53f525`)

    build.sh editor
    run.py l <room project> <room project>/room.level 8
    run.py m <cathedral project> <cathedral project>/cathedral.level 10
    measure.py results/l reference preview medium high

## The particle test on main

`particle_emitters_reach_the_frame_from_one_pool` allows fewer than 20 leftover pixels of a disabled emitter. On main
at `88c111b43` it failed 4 of 5 runs (18, 20, 20, 20, 20), so the fault is not from the baked lighting. The steps, in Bash:

    S="--release --locked -p installed_plugins $(just --evaluate impls) --features $(just --evaluate impl_features) --test render_acceptance"
    cargo build $S --lib && cargo test $S --no-run
    export WGPU_BACKEND=vulkan
    for i in 1 2 3 4 5; do cargo test $S -- --exact particle_emitters_reach_the_frame_from_one_pool --nocapture --test-threads=1; done
