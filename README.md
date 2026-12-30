<p align="center">
  <a href="https://pulsarnative.com/">
    <img src="https://github.com/user-attachments/assets/e36bfc3b-f5e8-437e-a50a-967ee254a0eb" alt="Pulsar Engine logo" width="140" />
  </a>
</p>

<h1 align="center">Pulsar Engine</h1>

<p align="center">
  <strong>A next-generation, experimental game engine built with Rust.</strong>
  <br />
  Focused on scalability, modularity, and modern systems design.
</p>

<p align="center">
  <a href="https://pulsarnative.com/">Website</a> ·
  <a href="https://github.com/Far-Beyond-Pulsar/Pulsar-Native/releases">Releases</a> ·
  <a href="https://github.com/orgs/Far-Beyond-Pulsar/projects/1">Roadmap</a> ·
  <a href="https://discord.gg/5eAKDC53SX">Discord</a> ·
  <a href="https://github.com/Far-Beyond-Pulsar/Pulsar-Native/discussions">Discussions</a>
</p>

<p align="center">
  <img src="https://github.com/user-attachments/assets/504173ee-3c98-438e-ba78-0ff2bbfc203e" alt="Pulsar Engine showcase" width="100%" />
</p>

<p align="center">
  <img src="https://github.com/user-attachments/assets/abf89535-0b8e-42d7-a405-73500797a902" alt="Pulsar Engine editor screenshot" width="100%" />
</p>

> [!WARNING]
> **Pulsar is in early development.** The engine is experimental, interfaces may change, and it is not yet recommended for production games.

## Overview

Pulsar is a **Rust-first game engine**. The editor is the program that runs the game while you make it, and a finished game is its own program with only the parts it uses.

### Key Features

- **One world for everything:** The editor, the renderer, scripts and physics read and write the same typed components.
- **Everything is a plugin:** Meshes, lights, sky, terrain, physics, audio, NPCs and more. A project turns on the ones it needs.
- **Three ways to write a game:** Blueprints, TypeScript and Rust, side by side in one project.
- **Voxel worlds:** Whole planets, moons and asteroid fields that you can dig and build on.
- **Multiplayer:** Games with a server that decides, and several people editing one project together.
- **[Helio](https://github.com/Far-Beyond-Pulsar/Helio) renderer:** A GPU-driven renderer that costs what changed or what is visible, not everything that exists.

New to the code? [`ARCHITECTURE.md`](docs/public/docs/engine-dev/architecture.md) explains on one page how the engine, the renderer and the plugins fit together.

For current development priorities, see the [project roadmap](https://github.com/orgs/Far-Beyond-Pulsar/projects/1).

## Getting Started

### Platform support

A game can be built for the platforms below. The build configuration editor shows the same level beside each one.

| Level | Platforms | What it means |
|---|---|---|
| Supported | Windows x64 | The platform of the beta: games are built and run on it. |
| Preview | Linux x64, macOS (Apple Silicon), Android ARM64 | The build support is written, but has not been verified from end to end. |
| Experimental | iOS, Meta Quest, Web and every other target | It has never run, or cannot build a game yet. Web builds are refused. |

Consoles are listed in the editor but cannot be built. [Platform support status](docs/public/docs/engine-dev/building/platform-support.md) records what has been tried on each platform.

### Prebuilt Binaries

Check the [Releases page](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/releases) for available builds for your platform.

### Build from Source

Building uses [`just`](https://github.com/casey/just); run `just --list` to see every recipe. The first build is long and the `target` directory takes tens of gigabytes.

#### 1. Install the tools

- [Git](https://git-scm.com/) and [rustup](https://rustup.rs/). The Rust version is pinned in `rust-toolchain.toml`, and rustup installs it on first use.
- **Windows:** the C++ build tools from Visual Studio, plus `just` and PowerShell 7 (`pwsh`), which every recipe runs in:

  ```powershell
  winget install Casey.Just Microsoft.PowerShell
  ```

- **Linux (written for Ubuntu 24.04):** install [`just`](https://github.com/casey/just#installation). After cloning (step 2), install the system packages:

  ```bash
  bash scripts/install-linux-deps
  sudo apt install -y pkg-config libasound2-dev libudev-dev libclang-dev cmake
  ```

- **macOS:** the Xcode command line tools, then:

  ```bash
  brew install just cmake pkg-config
  ```

#### 2. Clone with submodules

Plugins, the Helio renderer and several dependencies are git submodules, and Cargo cannot load the workspace without them.

```bash
git clone --recursive https://github.com/Far-Beyond-Pulsar/Pulsar-Native.git
cd Pulsar-Native
```

In a clone made without `--recursive`, or after pulling changes that move a submodule:

```bash
just submodule-init
```

#### 3. Build and run the editor

There are two ways to build the editor. Run all commands from the repository root.

| | Path A: linked plugins | Path B: plugin DLLs |
|---|---|---|
| Plugins | Every plugin is built into the editor executable | Each plugin is its own library in `plugins/editor/` (`render_bps` stays in the executable) |
| Use it when | You want to run the editor | You want the editor to load plugins as separate libraries, as the default build does |

##### Path A: every plugin built into the editor (linked mode)

Build and run in one step, with the project to open:

```bash
just run-linked --project-path assets/examples/voxel_planet
```

To build without running:

```bash
just build-linked
```

##### Path B: plugins as separate DLLs

Build the editor and every plugin together, and install the plugin libraries into `plugins/editor/`:

```bash
just plugins
```

Then start the built editor from the repository root:

```powershell
.\target\release\pulsar_engine.exe --project-path assets/examples/voxel_planet
```

`--project-path` is needed: without a project the editor closes (Pulsar Hub opens it with one). If you set `CARGO_TARGET_DIR`, the executable is in that directory's `release` folder instead.

Start the executable itself. `just run`, `just example` and `cargo run` rebuild the editor with a different package selection, which the installed plugin libraries may not match. After changing code, run `just plugins` again.

On Linux and macOS the executable is `target/release/pulsar_engine`.

### Example Projects

The examples are in [`assets/examples`](assets/examples):

| Project | What it shows |
|---|---|
| `voxel_planet` | Earth: woods, meadow, seas, clouds and haze. Start here |
| `voxel_worlds` | Earth with a moon and a desert planet in its sky |
| `voxel_moon` | A cratered moon |
| `voxel_desert`, `voxel_red_desert` | A desert planet, and a cold, dusty one |
| `voxel_ice`, `voxel_volcanic` | A frozen planet, and one of basalt and lava |
| `voxel_islands` | A small planet of green islands in a sea |
| `voxel_sea` | A small planet with a round sea, a beach and a raft that sails to where you stand on it |
| `voxel_blocks` | Endless flat grassland to build on |
| `voxel_building` | A house with a roof of stairs, posts, panels and paths of slabs |
| `voxel_falling` | A bridge, a tree and balanced rocks that come down when you dig them while the game plays |
| `voxel_asteroids` | Five hundred rocks that turn and can be dug |
| [`coin_run`](assets/examples/coin_run/README.md) | A small complete game: collect coins, keep off the lava |
| [`first_person`](assets/examples/first_person/README.md) | A first person game: throw switches to open a door |
| [`platformer_2d`](assets/examples/platformer_2d/README.md) | A 2D platformer: gems, a moving platform and a flag |
| [`physics_playground`](assets/examples/physics_playground/README.md) | Rigid bodies, colliders, a trigger, force fields and joints |
| [`vehicle_yard`](assets/examples/vehicle_yard/README.md) | One car to drive, with ramps, a hill and several surfaces |

Open one by passing its folder as `--project-path`, using either path above.

To create terrain within the editor, open a level, select **Terrain** from the tool menu, then choose a **Create Voxel Terrain** preset. **Add a Planet** puts another one in its sky, with its own gravity and air.

## Ecosystem

### [Helio Renderer](https://github.com/Far-Beyond-Pulsar/Helio)

Helio is the renderer: it owns the frame and knows no kind of object. Meshes, lights, sky and the rest reach it as plugins.

### [Horizon Game Server](https://github.com/Far-Beyond-Dev/Horizon)

Horizon is a related project focused on multiplayer game server infrastructure.

<p>
  <a href="https://github.com/Far-Beyond-Dev/Horizon">
    <img src="https://github.com/user-attachments/assets/54a8e1a6-32ce-42fb-853f-04e38a52ae00" alt="Horizon Game Server" width="360" />
  </a>
</p>

## Documentation

| Read | For |
|---|---|
| [`ARCHITECTURE.md`](docs/public/docs/engine-dev/architecture.md) | How the parts fit together, on one page |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | How to build, test and send changes |
| [`docs/public/docs/engine-dev/index.md`](docs/public/docs/engine-dev/index.md) | Every document, by topic |

## Community & Contributions

Pulsar is an open-source project in active development. Contributions, testing, feedback, and discussion are welcome.

- **[Discord](https://discord.gg/5eAKDC53SX):** Connect with the community.
- **[GitHub Discussions](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/discussions):** Ask questions and share ideas.
- **[Roadmap](https://github.com/orgs/Far-Beyond-Pulsar/projects/1):** Follow milestones and development priorities.

You can also star, fork, or watch the repository to follow its progress.

## Legal & Credits

### License

Pulsar is licensed under the [Mozilla Public License 2.0](LICENSE.md). Helio and other submodules carry their own license files.

### Trademarks

Platform names and logos are used solely to identify supported build targets. All trademarks belong to their respective owners. No endorsement or affiliation is implied.

The Android robot is reproduced or modified from work created and shared by Google and used under the [Creative Commons Attribution 3.0 License](https://creativecommons.org/licenses/by/3.0/).

---

<p align="center">
  <sub>Developed by Tristan J. Poland and the Pulsar community.</sub>
</p>
