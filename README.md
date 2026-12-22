<!-- =============================== -->
<!--         PULSAR ENGINE           -->
<!-- =============================== -->

<p align="center">
  <a href="https://github.com/Far-Beyond-Pulsar/Pulsar-Native">
    <img width="160" height="160" alt="Pulsar Logo" src="https://github.com/user-attachments/assets/e36bfc3b-f5e8-437e-a50a-967ee254a0eb" style="background-color: transparent !important; border: none !important;" />
  </a>
</p>

<div align="center">
  <h1><a href="https://pulsarnative.com/">Pulsar Engine</a></h1>
</div>

<p align="center">
  <strong>A next‑generation, experimental game engine focused on scalability, modularity, and modern systems design.</strong>
</p>

<p align="center">
  <img width="800" alt="Pulsar Screenshot" src="https://github.com/user-attachments/assets/abf89535-0b8e-42d7-a405-73500797a902" />
</p>

---

## Table of Contents

- [Why Pulsar?](#why-pulsar)
- [Project Status](#project-status)
- [Get Involved](#get-involved)
- [Installation](#installation)
  - [Pre‑built Binaries](#pre-built-binaries)
  - [Build from Source](#build-from-source)
- [Running the Engine](#running-the-engine)
- [Related Projects](#related-projects)
- [License & Credits](#license--credits)

---

## Why Pulsar?

Pulsar is built for developers who want a clean, **Rust‑first** foundation that scales:

- **Scalable World Simulation** – Advanced spatial partitioning and data‑driven pipelines.
- **Explicit Architecture** – Layered design that favors long‑term maintainability.
- **In‑Editor Stability** – The editor is the runtime; workspaces stay responsive.
- **Modular Plugin Model** – Drop‑in subsystems without recompiling the core.

---

## Project Status

> **⚠️ Early‑stage development** – The engine is experimental and subject to breaking changes. It is not yet ready for production games, but it is a fertile ground for contributions.

Current roadmap: [Projects & Milestones](https://github.com/orgs/Far-Beyond-Pulsar/projects/1)

---

## Get Involved

- **Discord:** <https://discord.gg/5eAKDC53SX>
- **GitHub Discussions:** <https://github.com/Far-Beyond-Pulsar/Pulsar-Native/discussions>
- **Star / Fork / Watch** the repo to help visibility.

---

## Installation

### Pre‑built Binaries

Download the latest release for your platform from the [Releases](https://github.com/Far-Beyond-Pulsar/Pulsar-Native/releases) page.

### Build from Source

1. **Clone the repository**
   ```bash
   git clone https://github.com/Far-Beyond-Pulsar/Pulsar-Native
   cd Pulsar-Native
   ```
2. **Initialize submodules**
   ```bash
   git submodule update --init --recursive
   ```
3. **Install system dependencies (Linux only)**
   ```bash
   sudo apt update && sudo apt install -y \
     gcc g++ clang libfontconfig-dev libwayland-dev \
     libwebkit2gtk-4.1-dev libxkbcommon-x11-dev libx11-xcb-dev \
     libssl-dev libzstd-dev vulkan-validationlayers libvulkan1
   ```
4. **Build**
   ```bash
   cargo build --release
   ```

---

## Running the Engine

```bash
cargo run --release -p pulsar_engine -- --project-path assets/examples/voxel_planet
```

Or, using `just` (requires [just](https://github.com/casey/just)):

```bash
just example voxel_planet
```

The engine ships with several voxel‑world examples (`voxel_planet`, `voxel_moon`, `voxel_desert`, `voxel_blocks`). Open any level, select **Terrain** in the tool menu, and use the **Create Voxel Terrain** presets to drop a ready‑made world into your scene.

---

## Related Projects

### Helio Renderer
Pulsar’s rendering pipeline is powered by **Helio**, a modular GPU renderer.

<a href="https://github.com/Far-Beyond-Pulsar/Helio">
  <img src="https://github.com/user-attachments/assets/e36bfc3b-f5e8-437e-a50a-967ee254a0eb" alt="Helio Renderer" width="64" />
</a>

### Horizon Game Server
For massive‑multiplayer back‑ends, see **Horizon**.

<a href="https://github.com/Far-Beyond-Dev/Horizon">
  <img src="https://github.com/user-attachments/assets/54a8e1a6-32ce-42fb-853f-04e38a52ae00" alt="Horizon Game Server" width="400" />
</a>

## Trademarks

Platform names and logos identify the targets Pulsar builds for. All trademarks belong to their
owners; no endorsement or affiliation is implied. The Android robot is reproduced or modified from
work created and shared by Google and used according to terms described in the Creative Commons 3.0
Attribution License.

---

<p align="center">
  <em>Pulsar Engine developed by Tristan J. Poland and the Pulsar community.</em>
</p>