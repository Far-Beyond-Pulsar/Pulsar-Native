# Architecture: how Pulsar fits together

Read this page first. It explains the parts of the engine and how they connect, for someone who has never
opened the code. Each section names the crates to open and links the document that owns the details. All
documents, by topic, are in [`docs/public/docs/engine-dev/index.md`](docs/public/docs/engine-dev/index.md).

- [The picture](#the-picture)
- [Repositories](#repositories)
- [Layers: who may know whom](#layers-who-may-know-whom)
- [Plugins](#plugins)
- [The scene: one world](#the-scene-one-world)
- [A rendered frame](#a-rendered-frame)
- [Game code and scripts](#game-code-and-scripts)
- [From the editor to a running game](#from-the-editor-to-a-running-game)
- [Two kinds of "multiplayer"](#two-kinds-of-multiplayer)
- [How the editor starts](#how-the-editor-starts)
- [Rules every part follows](#rules-every-part-follows)
- [One edit, followed through the code](#one-edit-followed-through-the-code)
- [Tests and gates](#tests-and-gates)

## The picture

```mermaid
flowchart TD
    subgraph editor[Editor process]
        ui[Editor UI: crates/editor on GPUI]
        world[(SceneDB World: the open level)]
        helio[Helio: the renderer]
    end
    plugins[Plugins: plugins/vendor]
    files[Project files, through engine_fs]
    game[The project's game: a Rust program made by pulsar_project]

    files -- load, save --> world
    ui -- typed edits --> world
    world -- changes --> ui
    world -- changed GPU rows --> helio
    helio -- frames --> ui
    plugins -- components, features, editors, assets --> editor
    plugins -- the enabled ones, linked in --> game
    files -- Play in Editor, Build & Run --> game
```

Four ideas explain most of the code:

1. **The scene is one SceneDB `World`.** The editor, the renderer, scripts and physics read and write the same
   typed components. JSON is only a file format.
2. **Everything that is a kind of thing is a plugin.** Meshes, lights, sky, terrain, physics, audio, NPCs and
   Blueprints are plugins. The engine and the renderer know none of them by name.
3. **A game is its own program.** The engine generates a Rust crate for the project and links only the plugins
   the project enables. The editor is not in it.
4. **Work costs what changed or what is visible,** never everything that exists.

## Repositories

Pulsar-Native is the workspace. Nearly everything else is a git submodule in it, and Cargo cannot load the
workspace without them: clone with `--recursive`, or run `just submodule-init`.

| Repository | Where it is mounted | What it is |
|---|---|---|
| Pulsar-Native | the root | the engine, the editor, the tools and the tests that need several plugins |
| [Helio](https://github.com/Far-Beyond-Pulsar/Helio) | `crates/renderer/helio` | the renderer: the frame, the render graph, GPU uploads, shaders |
| [SceneDB](https://github.com/Far-Beyond-Pulsar/SceneDB) | `crates/external/scenedb` | the world: an archetype ECS with change journals, a GPU mirror and asset residency |
| [Pulsar-Reflection](https://github.com/Far-Beyond-Pulsar/Pulsar-Reflection), [Pulsar-Profiling](https://github.com/Far-Beyond-Pulsar/Pulsar-Profiling) | `crates/external/` | runtime type information; profiling scopes |
| [WGPUI](https://github.com/Far-Beyond-Pulsar/WGPUI), [WGPUI-Component](https://github.com/Far-Beyond-Pulsar/WGPUI-Component) | `crates/ui/` | the UI framework (`gpui`) and its widgets (`ui`) |
| [Graphy](https://github.com/Far-Beyond-Pulsar/Graphy) and smaller ones | `crates/third-party/` | node graphs, configuration, helpers |
| `Plugin_*` | `plugins/vendor/<dir>` | one repository per plugin |

A change that spans repositories merges dependency first: the submodule's pull request, then the new pin here
([`docs/public/docs/engine-dev/foundations/crates.md`](docs/public/docs/engine-dev/foundations/crates.md), "Submodule pins"). What each crate does is in the same document.

## Layers: who may know whom

A crate's layer comes from its directory (`architecture/layers.toml`).

| Layer | Where | May use |
|---|---|---|
| foundation | `crates/ui`, `crates/third-party`, `crates/external`, `crates/renderer` | foundation |
| kernel | `crates/core`, `crates/editor`, `crates/subsystems`, the two `agent_chat_*` crates | kernel, foundation |
| tool | optional editor tools in `crates/editor` (git, profiler, log viewer, VRAM map, ...) | tool and below |
| plugin | `plugins/vendor/*` | plugin and below |
| host | the `pulsar_engine` binary, `plugins/installed`, `plugins/linked`, `pulsar_package`, `tools/` | everything |

**The kernel names no plugin, tool or kind of object**, in dependencies, identifiers or strings. It declares a
registration, and plugins fill it. `just arch` checks this. The exceptions left are in
`architecture/layer-violations.txt` and `architecture/kind-names.txt`, which may only shrink. A test that needs a
plugin therefore lives in a host: `plugins/installed/tests`.

Helio has its own layers and the same rule: it knows no kind of object either.

## Plugins

A plugin is a folder with a `pulsar-plugin.toml` (its id, what it provides and requires, its root crate) and
these crates, each only when it is needed:

| Crate | Holds |
|---|---|
| `api` | what other plugins may use of it: GPU row layouts, keys, shader snippets, traits |
| `component` | its SceneDB components, with the methods scripts and the editor call |
| `feature` | its Helio feature: the passes that draw it |
| `editor` | its panels, tools and property editors |
| the root, `<kind>_plugin` | `build(p)`, the only place where the plugin registers anything |

The registry types (`ClassSpec`, `RenderFeatureRegistration`, `Language`, `PlatformSupport` and so on) belong to
the kernel. A plugin that a project turns off in its `Pulsar.toml` is absent: every registry skips it.

How a plugin gets into a program:

| Program | Plugins |
|---|---|
| The editor, by default | each is its own library in `plugins/editor/`, built by `tools/plugin_builder` (`just plugins`) and loaded at startup, never unloaded. Only `render_bps` is linked in |
| The editor with `--features link-plugins` (`just run-linked`) | all linked in; no libraries |
| A game | the enabled ones, linked in, without their editor parts |
| Tests | all linked in, through `plugins/installed` |

A project can also bring plugins of its own in `extensions/`. Everything about plugins:
[`docs/public/docs/engine-dev/foundations/plugin-system.md`](docs/public/docs/engine-dev/foundations/plugin-system.md). To write one: the `/add-plugin` skill.

## The scene: one world

`engine_backend::scene::SharedScene` is an `Arc<RwLock<SceneDb>>` that every part shares. An object is an entity
with a name, a transform, a visibility and a parent (`pulsar_scene_model`). Each component on it is an entity of
its own that points at its owner, so an object can have two of a kind.

Data flows one way:

1. An edit, a script, physics or a loaded file writes a typed value into the `World`.
2. Fields marked `#[gpu]` mark their GPU row as changed in that same write.
3. Once a frame the renderer uploads the changed rows and draws from them. It never walks the scene.

Who wants to know about changes asks the `World`: views such as the properties panel subscribe to one object,
and incremental readers follow a change journal.

A component class is registered with a `ClassSpec`. It can have a lifecycle (`construct`, `begin_play`, `tick`,
`end_play`), which runs only while a game plays, except `construct`, which also runs in the editor.

Details: [`docs/public/docs/engine-dev/scene-data/scene-data.md`](docs/public/docs/engine-dev/scene-data/scene-data.md) (how Pulsar stores a scene),
[`docs/public/docs/engine-dev/scene-data/ecs.md`](docs/public/docs/engine-dev/scene-data/ecs.md) (the `World` and lifecycles),
[`docs/public/docs/engine-dev/scene-data/reflection.md`](docs/public/docs/engine-dev/scene-data/reflection.md) (how the editor and files see a type).

## A rendered frame

Helio owns the frame and the passes no kind owns. A **feature** (from a plugin) registers **nodes**, each at a
**slot** or **draw phase** of the frame. A level picks a **render pipeline**: a `.rendergraph` file that says which
nodes run. There is no hidden default. A level without a pipeline shows a status screen.

1. **Before the graph.** `SceneRenderer::upload` (`engine_backend`) starts nearby asset loads, runs pending
   `construct`s, uploads the changed rows and lets plugins publish what they derive from them.
2. **Prepare, shadows, visibility.** Each kind batches its objects, draws them into the shadow maps, and culls what
   the camera can't see, on the GPU.
3. **The G-buffer.** Every kind draws its surfaces into the same G-buffer.
4. **Lighting inputs and lighting.** Bounced light, reflections and sky light are gathered, then the frame is lit.
   Anything that traces rays asks the frame's ray streams, which every kind that can be hit answers.
5. **Fog and transparency,** then temporal upscaling, lens effects, tone mapping and overlays.

Kinds never call each other's passes. They meet through **contracts** (named, typed data one side publishes and
the other reads) in Helio's `helio-frame-api` and in the plugins' `api` crates. If the producer is absent, the
consumer gets a neutral stand-in.

The editor's viewports, a game and Play in Editor all build the renderer the same way
(`helio_renderer::SceneRenderer`). The engine owns every renderer it runs and decides when each draws.

Details: [Helio's README](https://github.com/Far-Beyond-Pulsar/Helio#readme) (slots, contracts, writing a pass),
[`docs/public/docs/engine-dev/rendering/render-graph.md`](docs/public/docs/engine-dev/rendering/render-graph.md) (pipelines),
[`docs/public/docs/engine-dev/rendering/render-runtimes.md`](docs/public/docs/engine-dev/rendering/render-runtimes.md) (who draws when). Any change to rendering must load the
`helio-architecture` skill first.

## Game code and scripts

A project's behaviour is written as **classes**. A class can be a Blueprint, a TypeScript file or Rust code.
They are listed, placed, spawned and called the same way.

- **Blueprints and TypeScript** compile to one bytecode (`pulsar_script_module`) and run in one virtual machine
  (`pulsar_script_vm`). A language is a plugin that registers a `Language`: its files, its compiler and its
  language server.
- **Rust** lives in the project's `src/` and compiles into the game.

Both reach the engine through the same doors: component methods, `pulsar_std` nodes and events. What a class *is*
in the game (the player, the game mode) comes from **traits**, and World Settings picks which class fills each role.

Details: [`docs/public/docs/engine-dev/gameplay/script-languages.md`](docs/public/docs/engine-dev/gameplay/script-languages.md),
[Writing a game in Rust](docs/public/docs/guides/rust-game-code.md), [`docs/public/docs/engine-dev/gameplay/traits.md`](docs/public/docs/engine-dev/gameplay/traits.md),
[`docs/public/docs/engine-dev/gameplay/gameplay.md`](docs/public/docs/engine-dev/gameplay/gameplay.md), and the `/blueprint-system` skill.

## From the editor to a running game

`pulsar_project::sync` writes everything the engine generates for a project: a copy of the engine sources it needs
in `.pulsar/sdk/`, and the generated crates in `.pulsar/build/`. The user's own files are `Pulsar.toml`, `src/`,
`scripts/` and the assets.

| | Play in Editor | Build & Run, packaging |
|---|---|---|
| What is built | the game as a library | the game as a program, by the target's platform plugin |
| Where it runs | **inside the editor process**, drawing into the viewport | its own process, on this machine or a device |
| Content | the project's files | cooked and packed (`pulsar_package`) |
| Afterwards | the level is put back as it was before Play | nothing to undo |
| Code | `ui_level_editor` (`pie.rs`), `engine_backend::services::pie_host` | `ui_build`, `pulsar_package`, `pulsar_platforms` |

Either way `pulsar_game::TickLoop` runs the game: input, animation, systems (physics among them), component
lifecycles, then scripts. The world is locked one phase at a time, so the renderer never waits for a whole tick.

Three ways to change code while something runs, which are easy to mix up:

| | Changes | Document |
|---|---|---|
| Play in Editor | the project's game: scripts are loaded again while it plays, Rust code with the next Play | [`GAME_BUILD.md`](docs/public/docs/engine-dev/building/game-build.md) |
| Hot reload | a built game's Rust code, while it runs | [`HOT_RELOAD.md`](docs/public/docs/engine-dev/building/hot-reload.md) |
| Live edit (`just live`) | the engine's own code, while the editor runs | [`LIVE_EDIT.md`](docs/public/docs/engine-dev/building/live-edit.md) |

## Two kinds of "multiplayer"

They share the network transport (`pulsar_net`) and nothing else:

- **A multiplayer game**: players connected to a server that has the last word (`pulsar_game::net`, `server`,
  `zones`). See [`docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`](docs/public/docs/engine-dev/multiplayer/multiplayer-game.md).
- **Editing together**: several people in one project in the editor (`project_session`, `engine_collaboration`).
  See [`docs/public/docs/engine-dev/multiplayer/project-sessions.md`](docs/public/docs/engine-dev/multiplayer/project-sessions.md).

## How the editor starts

`crates/core/engine/src/main.rs` runs a graph of init tasks (logging, settings, the async runtime, the backend, the
global `EngineContext`), checks the GPU, then starts the UI. The project named by `--project-path` (or a `pulsar://`
link) opens through the loading screen, which also loads the plugin libraries. With neither, the editor quits: the
Pulsar Hub is what offers a list of projects.

Services that live as long as the program are in `EngineContext`; there is no subsystem registry. Details:
[`docs/public/docs/engine-dev/foundations/engine-lifecycle.md`](docs/public/docs/engine-dev/foundations/engine-lifecycle.md).

## Rules every part follows

| Rule | Where it is explained |
|---|---|
| A thread that draws or takes input never reads a file, waits for an asset or compiles. That is an **editor task** | [`EDITOR_TASKS.md`](docs/public/docs/engine-dev/foundations/editor-tasks.md), [`LEVEL_LOADING.md`](docs/public/docs/engine-dev/scene-data/level-loading.md) |
| Files go through `engine_fs::virtual_fs`, not `std::fs`: a project may be on another machine. The files allowed to differ are listed in `architecture/std-fs-allowed.txt` | [`FILESYSTEM.md`](docs/public/docs/engine-dev/foundations/filesystem.md) |
| Everything written to disk has a size limit | [`DISK_USAGE.md`](docs/public/docs/engine-dev/foundations/disk-usage.md) |
| A setting is declared once; the settings windows are made from it | [`SETTINGS.md`](docs/public/docs/engine-dev/foundations/settings.md) |
| A problem the user can act on is a **finding** in the Problems panel, not only a log line | [`PROBLEMS.md`](docs/public/docs/engine-dev/foundations/problems.md) |
| Memory is held by what uses it and freed when nothing does | [`MEMORY.md`](docs/public/docs/engine-dev/memory/memory.md) |

## One edit, followed through the code

Someone types a new X position in the properties panel, then saves. Paths are in `crates/editor/ui_level_editor/src`
unless they say otherwise.

1. **The field.** `ui/properties/transform_section.rs` makes a `SceneCommand::SetTransform` with only the changed
   axis.
2. **The command.** `execute_command` (`core/commands/executor.rs`) remembers the object for undo, applies the
   command, and keeps the undo step only if something changed. In a shared session it also records the change for
   the others.
3. **The write.** `core/commands/object.rs` calls `scene_edit::objects::set_transform`, which writes only the
   named fields of the object's `Transform`. This is a shared write under the read lock, so typing never waits for
   the frame. The level is marked unsaved.
4. **The frame.** The next frame calls `SceneRenderer::upload`
   (`crates/core/engine_backend/src/subsystems/render/helio_renderer/scene_renderer.rs`), which sends the changed
   row to the GPU, and draws. The object has moved.
5. **The save.** The menu's `SaveScene` action reaches `ui::save::save_level`, which works on a background task: it
   takes a snapshot of the level under a read lock (`core/scene_edit/level_io.rs`), then writes the JSON with no
   lock held, in one step, through `engine_fs::virtual_fs`.
6. **The disk.** `virtual_fs` sends the write to whoever provides the project: this disk, a remote studio, or a
   peer.

## Tests and gates

| Command | Checks |
|---|---|
| `just check` | the editor compiles |
| `just clippy`, `just test` | this repository's crates, as CI does |
| `just clippy-all`, `just test-all` | the submodules' crates too |
| `just test-crate <name>` | one crate, with the libraries its tests load |
| `just arch` | layers, names of kinds, access to the disk, the look of editor panels, the layout of what shaders read |
| `cargo test -p one_owner` | no copied shader function or key: every concept has one owner |
| `cargo test -p installed_plugins` | the plugins together, and each one absent |
| `just render-regress` | rendered frames against stored pictures; needs a GPU ([`RENDER_REGRESSION.md`](docs/public/docs/engine-dev/rendering/render-regression.md)) |
| `just check-submodule-pins` | every submodule is pinned to a commit on its main |

What CI runs, and when: [`docs/public/docs/engine-dev/building/ci.md`](docs/public/docs/engine-dev/building/ci.md). Before you change linking, features or a CI build, read
[`docs/public/docs/engine-dev/building/build-lessons.md`](docs/public/docs/engine-dev/building/build-lessons.md).
