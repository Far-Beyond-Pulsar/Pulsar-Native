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

Pulsar is a **Rust-first game engine** designed around scalable world simulation, modular subsystems, and an explicit, maintainable architecture.

### Key Features

- **Scalable world simulation:** Spatial partitioning and data-driven pipelines for complex scenes and worlds.
- **Explicit architecture:** Layered systems designed for clarity, extensibility, and long-term maintenance.
- **Integrated editor and runtime:** A unified workflow that keeps editing and runtime functionality closely connected.
- **Modular plugin model:** Extensible subsystems designed to integrate without rebuilding the engine core.
- **Helio renderer:** A modular, GPU-focused rendering pipeline.

For current development priorities, see the [project roadmap](https://github.com/orgs/Far-Beyond-Pulsar/projects/1).

## Getting Started

### Prebuilt Binaries

Check the [Releases page](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/releases) for available builds for your platform.

### Build from Source

**Prerequisite:** Install the [Rust toolchain](https://rustup.rs/) and the appropriate native development tools for your operating system.

1. **Clone the repository and initialize submodules:**

   ```bash
   git clone https://github.com/Far-Beyond-Pulsar/Pulsar-Native.git
   cd Pulsar-Native
   git submodule update --init --recursive
   ```

2. **Install Linux dependencies (Ubuntu/Debian):**

   ```bash
   sudo apt update && sudo apt install -y \
     gcc g++ clang libfontconfig-dev libwayland-dev \
     libwebkit2gtk-4.1-dev libxkbcommon-x11-dev libx11-xcb-dev \
     libssl-dev libzstd-dev vulkan-validationlayers libvulkan1
   ```

   Skip this step on Windows and macOS. The packages above are specific to Ubuntu/Debian-based distributions.

3. **Build the engine:**

   ```bash
   cargo build --release
   ```

### Run an Example

Launch the voxel planet example from the repository root:

```bash
cargo run --release -p pulsar_engine -- --project-path assets/examples/voxel_planet
```

Alternatively, with [`just`](https://github.com/casey/just) installed:

```bash
just example voxel_planet
```

Other included voxel examples:

- `voxel_moon`
- `voxel_desert`
- `voxel_blocks`
- `voxel_worlds`: Earth with a moon and a desert planet in its sky
- `voxel_asteroids`: five hundred rocks that turn and can be dug
- `voxel_falling`: posts, a bridge, a tree and balanced rocks that come down when they are dug while the game plays
- `voxel_sea`: a small planet with a round sea, a beach and a raft that sails to where you stand on it

To create terrain within the editor, open a level, select **Terrain** from the tool menu, then choose a **Create Voxel Terrain** preset. **Add a Planet** puts another one in its sky, with its own gravity and air.

## Ecosystem

### [Helio Renderer](https://github.com/Far-Beyond-Pulsar/Helio)

Helio is Pulsar's modular GPU rendering pipeline.

### [Horizon Game Server](https://github.com/Far-Beyond-Dev/Horizon)

Horizon is a related project focused on multiplayer game server infrastructure.

<p>
  <a href="https://github.com/Far-Beyond-Dev/Horizon">
    <img src="https://github.com/user-attachments/assets/54a8e1a6-32ce-42fb-853f-04e38a52ae00" alt="Horizon Game Server" width="360" />
  </a>
</p>

## Community & Contributions

Pulsar is an open-source project in active development. Contributions, testing, feedback, and discussion are welcome.

- **[Discord](https://discord.gg/5eAKDC53SX):** Connect with the community.
- **[GitHub Discussions](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/discussions):** Ask questions and share ideas.
- **[Roadmap](https://github.com/orgs/Far-Beyond-Pulsar/projects/1):** Follow milestones and development priorities.

You can also star, fork, or watch the repository to follow its progress.

## Legal & Credits

### Trademarks

Platform names and logos are used solely to identify supported build targets. All trademarks belong to their respective owners. No endorsement or affiliation is implied.

The Android robot is reproduced or modified from work created and shared by Google and used under the [Creative Commons Attribution 3.0 License](https://creativecommons.org/licenses/by/3.0/).

---

<p align="center">
  <sub>Developed by Tristan J. Poland and the Pulsar community.</sub>
</p>
