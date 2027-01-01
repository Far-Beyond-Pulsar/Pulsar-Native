# Asset attribution

This file lists where the media files of this repository and its plugins come from and under which terms they can be
redistributed. "The repository's licence" is the `LICENSE` file of the repository that holds the file. The Helio
submodule, the user interface submodules, the theme files and the documentation images are not covered.

Add a row here with every media file you add (CI refuses a media file that no name here covers). A file whose source and licence you cannot state does not go in:
use one you can, or draw it with a script and commit the script.

## Project artwork

| Files | Source and licence |
|---|---|
| `assets/images/logo.png`, `assets/images/logo_round.png` | Made by Tristan J. Poland (the files name the author "TJ Gaming"), in Canva; `logo_round.png` is the same picture cut round. Under the repository's licence |
| `assets/images/Splash.png` | The same author, in Canva. Under the repository's licence; a Canva stock element in it, if any, is under Canva's terms |
| The "P" app icon: `assets/images/logo_sqrkl.png`, `logo_sqrkl.ico`, `logo_sqrkl_mac.png`, `logo_sqrkl_mac.icns`, `logo_sqrkl_pure.icns` | Commissioned from Jessie, a paid artist. Tristan confirmed on 1 January 2027 that the project has Jessie's permission to use it |

## Third-party work

| Files | Source and licence | Recorded in |
|---|---|---|
| `plugins/vendor/audio/component/sounds/*.ogg` | Cut from Freesound recordings, CC0 1.0 | `sounds/SOURCES.md` there, with each author |
| `plugins/vendor/voxel/editor/assets/ground/` | Poly Haven, CC0 1.0 | `CREDITS.md` there, with each author |
| `plugins/vendor/meshes/examples/assets/castle_wall_varriation/`, `fine_grained_wood/`, `marble_01/`, `plaster_stone_wall_01/` | Poly Haven, CC0 | `README.md` in each folder |
| `plugins/vendor/sky/feature/assets/` moon texture | Solar System Scope, CC BY 4.0: **credit is required** | `MOON_TEXTURE_ATTRIBUTION.txt` there |
| `plugins/vendor/lights/component/spotlight.png` | "Light Bulb" by fabiovaleggia, openclipart.org/detail/110269, public domain | The file's own metadata |
| `assets/fonts/JetBrainsMono-Regular.ttf`, `plugins/vendor/ui_editor/text/fonts/JetBrainsMono-Regular.ttf` | The JetBrains Mono Project Authors, SIL Open Font License 1.1 | The font file's own name table |
| `plugins/vendor/ui_editor/fonts/`, `plugins/vendor/ui_editor/text/fonts/IBMPlexSans-*.ttf` | IBM Plex, IBM Corp., SIL Open Font License 1.1 | Each font file's own name table |
| `crates/editor/ui_core/src/app/agent_chat_panel/provider_logos/*.svg`, except `demo.svg` and `docker.svg` | LobeHub Icons (`@lobehub/icons-static-svg`), MIT License, copyright LobeHub. Each mark is its company's trademark | The paths match that package's files |

## Made for this repository

All of these are under the repository's licence.

| Files | How they were made |
|---|---|
| `assets/meshes/primitives/SM_*.fbx` | `scripts/make_primitives.py` (Blender's built-in shapes) |
| `assets/sound/*.mp3`, `assets/UV_Grid_Sm.jpg` and its copies in the meshes and voxel plugins | `scripts/make_media.py` (the grid's digits are JetBrains Mono) |
| `assets/meshes/cathedral/*.mesh`, `assets/default.level` | `crates/editor/ui_level_editor/src/core/scene_edit/default_level/` |
| `assets/examples/*/audio/coin.wav` | Computed (two short tones), see the samples' `README.md` |
| `plugins/installed/tests/fixtures/sounds/`, `door.gltf`, `arm.gltf` | Test fixtures written for the tests |
| `crates/core/pulsar_package/tests/fixtures/` | A test project written for the packaging tests |
| `assets/examples/dense_rocks/assets/*.mesh` | Generated from noise for the sample, see its `README.md` |
| `assets/examples/vehicle_yard/assets/vehicles/*.mesh` | `scripts/vehicle_yard_meshes.py` |
| `plugins/vendor/meshes/examples/assets/test.fbx`, `examples/assets/cloud-engine/*.png`, `examples/models/source/` | `plugins/vendor/meshes/examples/tools/make_example_assets.py` |
| `plugins/vendor/meshes/examples/assets/vg_stress/kit/` | Geometry authored for the demo, see `vg_stress/CREDITS.md` |
| `plugins/vendor/meshes/examples_assets/`, `plugins/vendor/asset_viewer/examples_assets/`, the test fixtures and regression pictures of the plugins | Written by hand or generated, or rendered by the engine |
| `plugins/vendor/sprites/examples/assets/` | `plugins/vendor/sprites/examples/tools/make_sprites.py` |
| `plugins/vendor/mocap/editor/assets/` | `plugins/vendor/mocap/editor/tools/` (`make_character.py`, `render_setups.py`) |
| `plugins/vendor/vehicles/examples_assets/examples/sounds/*.wav` | Computed for the examples, see `sounds/SOURCES.md` there |
| `plugins/vendor/matter_editor/brushes/*/mask.svg` | Written by hand as SVG |
| `provider_logos/demo.svg`, `provider_logos/docker.svg` | A few lines of SVG written in this repository |
| Plugin `icon.png` and `icon.svg` files, `plugins/vendor/audio/component/icons/` | Made with the plugin they belong to: most icons were rendered in Blender as one set, `neural_fluids` and `sprite_editor` have a script in `tools/`, and the rest were made in the plugin's own commits. The platform and publisher icons show their owners' trademarks |

## Downloaded on demand, not stored here

| Files | Source and licence | Recorded in |
|---|---|---|
| Deep-space sky panoramas | Toolbench, CC0 1.0 | `plugins/vendor/sky/editor/assets/deep-space/CREDITS.md` |
| Museum statues of the virtual geometry stress demo (`vg_stress`) | Stanford 3D Scanning Repository. Free for research with credit. **Not for commercial use or inclusion in a product for sale**, so keep them out of public demo material and released packages | `plugins/vendor/meshes/examples/assets/vg_stress/CREDITS.md` |
| Trees and marble of the same demo | Poly Haven, CC0 | The same file |
