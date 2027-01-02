# Asset attribution

This file lists where the media files of this repository and its plugins come from and under which terms they can be
redistributed. "The repository's licence" is the `LICENSE` file of the repository that holds the file. Where a row
says that something is not recorded or was not checked, treat the file as not cleared until someone records the answer.

Add a row here with every media file you add (CI refuses a media file that no name here covers). A file whose source and licence you cannot state does not go in:
use one you can, or draw it with a script and commit the script.

## Project artwork

| Files | Source and licence |
|---|---|
| `assets/images/logo.png`, `assets/images/logo_round.png` | Made by Tristan J. Poland (the files name the author "TJ Gaming"), in Canva; `logo_round.png` is the same picture cut round. `logo.png` names the Canva template "White and Black Simple Planet Logo", so Canva's terms for template content apply to what came from it. The rest is under the repository's licence |
| `assets/images/Splash.png` | Put together by the same author in Canva (the file names no template). Where the galaxy picture behind the title comes from is not recorded. If it is a Canva stock element, Canva's terms apply to it |
| The "P" app icon: `assets/images/logo_sqrkl.png`, `logo_sqrkl.ico`, `logo_sqrkl_mac.png`, `logo_sqrkl_mac.icns`, `logo_sqrkl_pure.icns` | Commissioned from Jessie, a paid artist. Tristan confirmed on 1 January 2027 that the project has Jessie's permission to use it. Terms beyond that, such as redistribution in released builds, are not recorded |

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

## Helio and the user interface library

These are the submodules `crates/renderer/helio`, `crates/ui/wgpui` and `crates/ui/wgpui-component`, and the theme files
that came with the user interface library. The icons of `wgpui-component` were compared with the packages that their
publishers release on npm. "Same shapes" means that the drawing data is identical.

`wgpui-component` holds no licence file. Its crates declare Apache-2.0. The MIT and ISC licences below ask for their
copyright notice and text to travel with copies, and the repository does not carry them yet.

### Icons (`wgpui-component/crates/ui/assets/icons/`)

| Files | Source and licence |
|---|---|
| 1360 icons with the same shapes as Iconoir 7.12.2 | Iconoir, MIT, copyright Luca Burgio |
| 71 icons with the `lucide` class, and `sleeping-leaf.svg` (the shapes of `leaf` in Lucide 0.400.0) | Lucide, ISC, copyright Lucide Icons and Contributors. Lucide's licence file also names the icons that come from Feather (MIT) |
| 33 icons that carry a JetBrains copyright comment | JetBrains s.r.o. and contributors, Apache-2.0, as each file says |
| `github.svg` | The shapes of Simple Icons' `github` (CC0 1.0). The mark is GitHub's trademark |
| `window-close.svg`, `window-maximize.svg`, `window-minimize.svg`, `window-restore.svg`, `resize-corner.svg` | Came with the GPUI Component library that this crate grew from (Apache-2.0). No earlier source is recorded |
| `rust-lang.svg` | Added by this project in place of its earlier Rust file icons. Under the repository's licence |
| `css.svg`, `css_dark.svg`, `makefile.svg`, `makefile_dark.svg` | Added by this project with other file type icons. No source is recorded |

Brand icons in the set, whichever package drew them, show their owners' trademarks.

### Fonts and pictures

| Files | Source and licence |
|---|---|
| `wgpui-component/crates/ui/assets/fonts/JetBrainsMono-Regular.ttf` | The same file as `assets/fonts/JetBrainsMono-Regular.ttf`, SIL Open Font License 1.1 |
| `wgpui/assets/fonts/ibm-plex-sans/`, `wgpui/assets/fonts/lilex/` | IBM Plex (IBM Corp.) and Lilex (The Lilex Project Authors), SIL Open Font License 1.1, with the licence text in each folder |
| `wgpui/examples/legacy/` pictures | Came with the history of Zed's GPUI, which is under Apache-2.0. Where Zed took them from is not recorded |
| `wgpui/logo.png` | Uploaded to the repository by Tristan J. Poland. How it was made is not recorded |
| `helio/branding/Helio.svg` | Added by Tristan J. Poland with Helio's README. How it was made is not recorded |
| `helio/probe.png` | Added by Tristan J. Poland. The file was exported with Inkscape and no source is recorded |
| `helio/crates/helio-spine/assets/*.bin` | Generated by `helio/crates/helio-sampling-gen` |

### Theme files (`themes/`)

Each theme file names its author and a web address. The licence below is what that address or its publisher's package
stated on 1 January 2027. The files that came with the GPUI Component library are also covered by its Apache-2.0 licence
as that library distributed them, which does not replace the terms of a palette's author.

| Files | Palette author and stated licence |
|---|---|
| `catppuccin.json`, `everforest.json`, `flexoki.json`, `macos-classic.json`, `matrix.json`, `mellifluous.json`, `night-owl.json`, `solarized.json`, `spaceduck.json` | The author named in the file, MIT |
| `gruvbox.json` | Pavel Pertsev, "MIT/X11" in the README |
| `tokyonight.json` | Folke Lemaitre, Apache-2.0 |
| `default.json` | shadcn, MIT |
| `github.json` | Made for this project from GitHub's Primer colours (Primer, MIT) |
| `pastel.json`, `glassy-blur-test.json` | Made for this project, under the repository's licence |
| `alduin.json`, `hybrid.json`, `jellybeans.json`, `molokai.json` | The page of the address in the file states no licence |
| `adventure.json`, `fahrenheit.json`, `harper.json`, `kibble.json`, `ayu.json`, `mandarin-square.json`, `twilight.json` | Not checked: the licence of the source was not read |

## Documentation images

The images are in the `docs` submodule, whose `LICENSE` is the Mozilla Public License 2.0.

| Files | Source and licence |
|---|---|
| `docs/public/assets/<page>/*.png` | Added by this project with the pages that show them, as pictures of the editor and of games made with it. Under that repository's licence. Other people's work that a picture shows keeps its own terms |
| `docs/public/assets/pulsar.png`, `docs/src/app/favicon.ico` | `pulsar.png` is the "P" app icon, see above. The source of `favicon.ico` is not recorded |

## Downloaded on demand, not stored here

| Files | Source and licence | Recorded in |
|---|---|---|
| Deep-space sky panoramas | Toolbench, CC0 1.0 | `plugins/vendor/sky/editor/assets/deep-space/CREDITS.md` |
| Museum statues of the virtual geometry stress demo (`vg_stress`) | Stanford 3D Scanning Repository. Free for research with credit. **Not for commercial use or inclusion in a product for sale**, so keep them out of public demo material and released packages | `plugins/vendor/meshes/examples/assets/vg_stress/CREDITS.md` |
| Trees and marble of the same demo | Poly Haven, CC0 | The same file |
