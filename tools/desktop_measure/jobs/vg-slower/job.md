# vg_stress: which one is slower (brief of 2026-12-27, from the thread "Explore and improve virtual geometry")
Checkout: free slot only. Push nothing. Pulsar-Native origin/claude/vg-later-phases (cd6e93f4a), all submodules. Only plugins/vendor/meshes and plugins/vendor/lights change.
Build: build.sh <who> cargo build --release -p meshes-examples --features vg-stress --bin vg_stress ; copy exe + DLLs to kept/vg-<name> before next.
main   meshes 53650e797 lights 884226a4f (if it does not build: Pulsar-Native origin/main, say so)
char0  meshes 1db65b1   lights 4fcadf3
char   meshes 1bd8756   lights 4fcadf3
full   meshes b8d3f6a   lights 4fcadf3
full16 as full, SMALLEST_GROUP=16 in vg/build/src/partition.rs, undo after
shad   meshes 21848c1d3 lights 4fcadf3
Cooks: main/char0/char share no. 22; full/shad share 23; full16 OWN folder (also writes 23). Cook once before timing; note time and .vgeo size. See examples/vg_stress_cook.rs.
Timing: timing.sh + gpu.sh, HELIO_VG_PROFILE=1, 1920x1080, vsync off, VG_STRESS_CAPTURE json. Views hero-lucy hero-thai hero-green-dragon-closeup hero-canopy hero-courtyard crowd-forest normal-overview.
1. rounds 1,3: main char0 char full full16 shad; round 2 backwards. 2. two rounds: full on own cook vs full on full16's cook.
Table per view: median+spread of TOTAL VgCullEarly VgCullLate VgRasterEarly VgRasterLate VgHiz VgShade, clusters tested/drawn, groups tested, triangles. One line each step: adds time? which pass? beyond spread? Send after round 1 and at end. Keep kept/.
Tests at shad (card, untimed): cargo test --release -p helio-pass-vg -p helio-pass-vg-cull -p helio-pass-vg-raster -p helio-pass-shadow -p helio-pass-mesh-rays + justfile `impls` packages in the same call. Failing names; rerun those at main.
Crowd at shad after timings: cargo test --release -p installed_plugins --test crowd_frames -- --ignored --nocapture ; once CROWD_FRAMES_RAYS=0, once unset; CROWD_FRAMES_COUNTS=1000,10000 CROWD_FRAMES_DRAWN=levels,clusters,levels,clusters,levels,clusters CROWD_FRAMES_DIR=<folder>. Send all output, say where pictures are.
Report: six builds ready; after round 1 (table); end.

# Second job (relay 2026-12-28 01:59Z), AFTER the timings above, same slot
Moving crowd before/after four drafts. Release `cargo test --release -p installed_plugins --test crowd_frames --no-run` (+ scenedb_impl, profiling_impl same selection); copy each test exe aside with its libraries.
A main: Pulsar-Native efcfe2ee5 own pins. B crowd: A with only plugins/vendor/meshes at 324ab96edaa78bea13c242b405373fbed7efd0dd (claude/crowd-scene-join). C crowd+watch: Pulsar-Native claude/crowd-scene-join 2731f6d7eb7bdfc1b5fdc9753a7f9777db2ef17f own pins (SceneDB 0c010d9, Helio 38653cff, Lights 1a537b5, Meshes 324ab96).
3x interleaved ABC via timing.sh: exe --ignored --nocapture, CROWD_FRAMES_COUNTS=0,1000,10000. Per count and view: frame ms, CPU tick + draw ms, passes LightJoin LightRecords LightTree LightCull/LightZBin shadow residency SceneJoin VG BVH, and any pass differing >0.03 ms A vs C. Then A and C once at 1000 with CROWD_FRAMES_DIR: do pictures match by eye (people posed, shadows, light)? Raw outputs as text in the report.
