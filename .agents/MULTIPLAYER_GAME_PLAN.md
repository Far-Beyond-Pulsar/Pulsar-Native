# Multiplayer in a game: plan

Status: design; M1 (transport for games) and M3 are built, see "As built" (section 13). Everything else
is not built unless "What exists" says so (surveyed 2026-12-17).

Two ways to run a networked game, one netcode:

- **Listen server ("peer to peer")**: one player's game also runs the server, in the same process. The others connect
  to it. There is no mesh of equal peers; the host is the authority.
- **Dedicated server**: a separate executable, built from the same project, with no window, renderer or local player.

Both are server authoritative. A listen server is a dedicated server with a local player and a renderer added, so
every rule is written once.

## 1. What exists

| Piece | Where | State |
|---|---|---|
| Delta replication: quantised lanes, acked baselines, no retransmit queue | `pulsar_state_sync` | built, tested on a simulated link |
| Interest management, per-peer byte budget, tick snapshots, prediction and reconciliation, reliable fields | `pulsar_state_sync` (`session`, `interest`, `predict`, `tick_interp`, `fields`) | built, **not wired into anything** |
| Seams for shared SceneDB access (capture, apply, parallel fan-out) | `pulsar_state_sync::shared` | built, adapters only in a test |
| Fixed-step tick loop, headless run of a game | `pulsar_game` (`tick.rs`, `standalone.rs --headless --frames N`) | built |
| Session kinds (`Editor`, `PlayInEditor`, `Standalone`, `Headless`), session roles | `pulsar_component_lifecycle`, `ScriptDriver::start_roles` | built, no network role |
| Play settings: Standalone / ListenServer / DedicatedServer / Client, players, tick rate, latency, loss | `engine_state::playback::MultiplayerSettings`, toolbar panel | UI and file only; **only the instance count is used** |
| Launching N copies of a game | `pulsar_platforms::local` (`PULSAR_INSTANCE_INDEX`, `PULSAR_INSTANCE_COUNT`) | built |
| Encrypted, authenticated TCP and UDP lanes | `ui_level_editor::core::collab::{secure, udp, tcp}` | built, in an **editor** crate, so a game cannot use it |
| Relay, NAT punch | `pulsar-relay` | built for editor sessions; game use unverified |
| `pulsar-multiplayer-core` (`Replicator` sends JSON state) | core | wrong shape for a game; do not build on it |

Not there at all: a network role in the game, entity identity across machines, a way to say what replicates, remote
calls, a connection handshake for games, a server executable, and a build of `pulsar_game` without the renderer
(`helio`, `wgpu` and `winit` are unconditional dependencies today).

## 2. Roles

A session resource, `NetRole`, next to `SessionKind`: `Standalone`, `ListenServer`, `DedicatedServer`, `Client`.
Code asks it two questions only: `has_authority()` (server or standalone) and `has_local_player()`.

| Session role (class) | Exists on | Replicated to |
|---|---|---|
| Game Mode | server only | nobody |
| Game State | server, clients | everyone |
| Player Controller | server, and its owner | owner only |
| Player Character and other world entities | server, clients | whoever interest says |

**Listen server world**: one world. The host's player is read and drawn straight from the authoritative state, with
no prediction and no loopback connection. This costs nothing extra, and its risk is bugs that only remote clients
see; the gate against that is that multi-process tests always include a remote client (section 9).

## 3. Saying what replicates

Off by default. A field, a component or a class variable opts in; nothing else costs a byte or a cycle.

```rust
#[replicated]                          // server to everyone relevant
health: f32,
#[replicated(to = owner, on_change = on_ammo)]
ammo: u32,
#[replicated(lossy, step = 0.01)]      // high rate, newest wins
aim_yaw: f32,
```

- The attribute is read by the class derive and registered through reflection, the same registry the editor's
  per-field collaboration policy uses. The vocabulary for conditions follows SceneDB's replication types.
- It maps onto `pulsar_state_sync`: numeric fields become lanes in a `GroupSpec` (schema, quantisation,
  `Reliable` or `Lossy`), everything else becomes a `fields` entry.
- `Transform` replicates for an entity marked replicated, with its own quantisation.
- **Remote calls**: `#[remote(server)]`, `#[remote(owner)]`, `#[remote(all)]` on a method, reliable or not. A
  call to the server is validated there (the caller must own the target; rate limited; arguments bounded).
- **Blueprints**: a variable gets a "Replicated" setting and a change event; custom events get "Runs on: server /
  owner / everyone"; a `Has Authority` node. Languages get the same through `ModuleBuilder`.
- **Spawn and despawn** are server only and reliable. A client spawning a replicated class is an error it is told
  about. Level-placed objects are matched by stable id; spawned ones get a server-assigned `u32` net id.

## 4. One server tick

1. Read datagrams; queue each player's inputs by tick.
2. Run the simulation (scripts, component ticks, physics) at the fixed rate.
3. Capture changes once, from a coalesced change cursor, into one snapshot shared by all peers.
4. Per peer, in parallel: interest, then budget, then build the datagram.
5. Send.

A client: send inputs (repeated until acknowledged), predict its own pawn, reconcile on the server state, and show
everyone else about two ticks in the past (`TickInterp`).

The net thread does no simulation and takes no world write lock. Applying remote state uses SceneDB shared writes;
`Transform` and physics still need the shared-read migration in `PHYSICS_SHARED_ACCESS_PLAN.md`.

### 4.1 Prediction modes

Chosen per replicated class, with a project default. A class pays only for the mode it uses.

| Mode | The client | Feels | Costs | Phase |
|---|---|---|---|---|
| Interpolate | shows the server’s state a little in the past | one round trip late | least | M3 |
| Predict owned (default) | simulates what its player controls and reconciles | own movement instant | replaying unacknowledged inputs | M5 |
| Predict on touch | also simulates bodies its pawn touches, then blends back to the server | pushing is instant | a small local physics island; visible corrections when two players push one body | M8 |
| Predict island | simulates every body of the class and resimulates from the server tick | everything instant | physics stepped again for each tick of latency; needs client and server physics to agree closely (unverified) | M8, after a determinism spike |

## 5. Interest: what each player is told about

`InterestMap` and `PeerInterest` already do radius with hysteresis, nearest-N, owner boost, distance priority and
always/never sets. To add:

- a viewer per player, taken from the camera the server knows about;
- per-class policy (always relevant, owner only, cull distance);
- a spatial grid: evaluation is O(entities) per peer today (measured in the crate at about 2.5 ms per peer for
  100,000 entities), so large worlds need it;
- the client keeps level objects it lost interest in, frozen; spawned ones are removed.

## 6. Transport and joining

- Move `secure` and `udp` out of the editor into a core crate (`pulsar_net`), used by both the editor session and
  games. One handshake, one framing.
- UDP only for games: unreliable for state and inputs, a small reliable ordered channel (spawns, remote calls,
  level change) on top of it, so a lost packet never stalls state.
- Join: direct `address:port`; then a join code through `pulsar-relay` (punch first, relay as fallback).
- The handshake carries protocol version, content hash and level. A mismatch is refused with a reason.
- Player identity and matchmaking are a plugin's job (`publisher_steam` is the natural first one), not the engine's.

## 7. Building the dedicated server

A second entry kind in `pulsar_platforms`, next to the game's: the same generated project modules (`engine_main`,
`plugins`, `classes`) compiled into `<project>-server`, whose `pmain.rs` calls
`pulsar_game::server::run(engine_main::setup)`. A build configuration chooses `client`, `server` or both.

What makes it a real server and not a game with the window closed:

| Change | Detail |
|---|---|
| `pulsar_game` gets a `client` feature (default) | `helio`, `winit`, `wgpu`, window, camera and pointer code move behind it |
| `engine_backend` is taken without `render` | it is already a feature; hydration code that assumes the GPU mirror has to stop assuming it |
| Plugins get a `client` feature | rendering passes and audio output behind it; components, scripts and physics stay. Every plugin repository changes, one at a time |
| Server content | the packer drops textures, shaders and audio; meshes keep only what collision needs |
| Command line | `--port`, `--level`, `--max-players`, `--tick-rate`, `--password-file`; logs to stdout through a capped log |
| Gate | a test fails if the server binary's dependency tree contains `helio`, `wgpu` or `winit` |

The server is its own feature selection, so it is a second copy of the shared crates on disk (see
`BUILD_LESSONS.md` section 2). It gets one stable target directory, never one per run.

Linux is the normal server target. `platform_linux` exists; building a server from Windows for Linux is unverified.

## 8. In the editor

The play panel's settings start meaning something:

- **Listen server**: instance 0 hosts, the rest connect to `127.0.0.1`.
- **Dedicated server**: the server is built and started first, then every player as a client.
- **Latency and loss** are applied in `pulsar_net`, both directions.
- Server and each client log to the build task, prefixed, as instances already do.

Play-in-Editor on the editor's own world stays single player at first. Multiplayer play runs separate processes,
which is also what ships.

## 9. Phases

Each ends with a gate that runs without a person.

| Phase | Work | Gate |
|---|---|---|
| M1 | `pulsar_net`: move transport out of the editor, reliable channel, handshake | editor collaboration tests still pass; two processes connect on loopback under simulated loss |
| M2 | Server build: `client` feature split, server entry, packer option | a server binary of a template project runs 1,000 ticks; the dependency gate passes |
| M3 | `NetRole`, net ids, spawn/despawn, transforms, interest | two headless clients see the server move 100 objects, within the quantisation step |
| M4 | Replicated fields and remote calls, Rust then Blueprint | a probe game (like `role_game`) counts changes and calls on server and both clients |
| M5 | Possession, inputs, prediction, reconciliation | at 100 ms and 5% loss the predicted pawn's error converges to zero; a forged input cannot move another player's pawn |
| M6 | Listen server, play panel, latency simulation | Build & Run with 1 host and 3 clients, windows |
| M7 | Join codes and NAT through the relay | two machines on different networks |
| M8 | Scale: interest grid, budget tuning, bot benchmark, lag compensation, predict on touch and island | stated tick time and bytes per player at 16, 64 and 128 bots |

M2 can run beside M1. It is the largest and riskiest piece, because it touches every plugin.

| M9 | Host migration: successor choice, authority handover, state the clients must keep | kill the host of 4 headless players; the others carry on with the same scores and objects |

Out of scope until asked: rollback netcode, replays, server meshing.

## 10. Project settings

A **Multiplayer** page tree in Project Settings, registered as in `SETTINGS.md`. Each setting is read through one
typed `NetSettings` value; a setting that changes the wire format is part of the handshake hash. The server's values
win, and clients are told them on joining. A setting appears in the window only once its phase has built what it
controls. Defaults are proposals. Command-line options override them on a dedicated server, and most can be changed
from script while a session runs.

Per class (not project wide): prediction mode, relevance (always, owner only, radius), send priority, send rate.

### Session

| Setting | Default | Phase |
|---|---|---|
| Max players | 16 | M3 |
| Min players to start | 1 | M6 |
| Join in progress | on | M6 |
| Spectators allowed, max | off, 4 | M8 |
| Password required | off | M1 |
| Reconnect grace (s); keep the character meanwhile | 30; on | M6 |
| Idle kick (s), 0 never | 0 | M6 |
| Default level for a server; level rotation | startup level; none | M2 |

### Host leaving

| Setting | Default | Phase |
|---|---|---|
| When the host leaves: end, wait, migrate | end | M6/M7/M9 |
| Wait for the host (s) | 60 | M7 |
| Successor: lowest latency, longest connected, chosen by script | lowest latency | M9 |
| Pause the game while migrating | on | M9 |

### Simulation and send rates

| Setting | Default | Phase |
|---|---|---|
| Server tick rate (Hz) | 30 | M3 |
| Snapshot send rate (Hz) | tick rate | M3 |
| Client input send rate (Hz) | tick rate | M5 |
| Inputs repeated per datagram | 3 | M5 |
| Server tick when nobody is connected (Hz) | 5 | M2 |

### Bandwidth

| Setting | Default | Phase |
|---|---|---|
| Per player downstream budget (kB/s), burst (kB) | 64, 16 | M3 |
| Per player upstream budget (kB/s) | 16 | M3 |
| Server total upstream cap (kB/s), 0 none | 0 | M8 |
| Datagram size (bytes) | 1200 | M1 |

### Interest

| Setting | Default | Phase |
|---|---|---|
| Relevance radius (m), exit margin (m) | 150, 20 | M3 |
| Most entities per player, 0 none | 0 | M3 |
| Interest update rate (Hz) | 10 | M3 |
| Distance priority falloff; owner boost | on; 2x | M3 |
| Spatial grid cell (m) | 32 | M8 |

### Smoothing and prediction

| Setting | Default | Phase |
|---|---|---|
| Default prediction mode | predict owned | M5 |
| Interpolation delay (ticks) | 2 | M3 |
| Longest extrapolation (ticks) | 4 | M3 |
| Correction half life (ms) | 100 | M5 |
| Snap distance (m), ignore below (m) | 3, 0.01 | M5 |
| Lag compensation, longest rewind (ms) | off, 250 | M8 |

### Quantisation

| Setting | Default | Phase |
|---|---|---|
| Position step (mm) | 2 | M3 |
| Rotation step (degrees) | 0.1 | M3 |
| Scale step | 0.001 | M3 |
| World bound (km) | 16 | M3 |

### Connection

| Setting | Default | Phase |
|---|---|---|
| Port | 7777 | M1 |
| Timeout (s) | 10 | M1 |
| Encryption | on | M1 |
| Protocol and content mismatch: refuse, or allow content | refuse | M1 |
| Direct connect, relay, or both | both | M7 |
| Relay address | none | M7 |

### Abuse limits

| Setting | Default | Phase |
|---|---|---|
| Remote calls per second per player | 60 | M4 |
| Largest remote call (bytes) | 4096 | M4 |
| Connection attempts per second per address | 5 | M1 |
| Longest accepted movement (times the class limit) | 1.2 | M5 |

### Server build

| Setting | Default | Phase |
|---|---|---|
| Build targets: client, server, both | client | M2 |
| Server name suffix | -server | M2 |
| Server log limit (MB) | 50 | M2 |

### Play in the editor

| Setting | Default | Phase |
|---|---|---|
| Mode, players, tick rate, latency, loss, separate windows | as the play panel has them | M6 |
| Jitter (ms), duplication (%) | 0, 0 | M6 |
| Show net statistics overlay; draw interest radius; draw server ghosts | off | M6 |

## 11. Decisions to confirm

All confirmed.

| # | Decision | Recommended | The cost | Phase |
|---|---|---|---|---|
| 1 | Listen server: one world, or a server world and a client world | **decided 2026-12-17: one world** | host-only code paths can hide client bugs | M3 |
| 2 | Physics prediction | **decided 2026-12-17: several options**, per class with a project default (section 4.1); default predicts the owned character | each extra mode is more code to test | M5 |
| 3 | Host leaves a listen server | **decided 2026-12-17: all three, a project setting** (end the session, wait for the host, migrate); default end | migration needs every client able to take over | M6 end, M7 wait, M9 migrate |
| 4 | Default tick rate | **decided 2026-12-17: 30 Hz**, project setting | slower response and coarser motion than 60 Hz, at about half the server CPU and bytes | M3 |
| 5 | Encryption for game traffic | **decided 2026-12-17: on by default**, project setting | a handshake and a little CPU per datagram | M1 |

## 12. Unverified

- `pulsar_state_sync`'s game layer has only met a simulated link with independent loss.
- How much of `engine_backend` and the plugins really builds without the renderer. Start M2 with a spike.
- Client and server physics matching closely enough for prediction.
- Android and Quest as clients.

## 13. As built (2026-12-19)

**M1, the part games need**: `pulsar_net::reliable` (ordered messages over lossy datagrams) and
`pulsar_net::game` (`Host`, `Client`: the `secure` handshake over UDP, then sealed datagrams carrying a
reliable and a state channel). The editor session still uses `stream`; it was not moved onto this.

**M3**: `pulsar_game::net`.

- `TickLoop::host` / `connect`, or `--listen [PORT]`, `--connect HOST:PORT`, `--password TEXT`
  (`PULSAR_NET_PASSWORD`) on a built game. Without a password traffic is sealed but anyone may join.
- `NetRole` (`has_authority()`); a client spawns no game mode.
- `TickLoop::replicate(entity)` marks an object. Spawn, despawn and the stored transform replicate;
  level objects are matched by stable id. Interest is by distance from the camera the client reports.
- A client writes the server's transform over its own every tick. No prediction or interpolation yet.
- Settings: `project.multiplayer` (port, timeout, players, send rate, budget, burst, radius, margin,
  most objects, position step). Rotation and scale steps are fixed.
- Gate: `pulsar_game/tests/multiplayer.rs` (100 objects, two clients and a late joiner, in one process
  over loopback; packet loss is covered by the `pulsar_net` tests).

**How much it takes**: `tools/net_bots` measures it ([MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md)). 30 Hz
holds to about 50 players with 1,000 moving objects; past that, copying every changed object into every
player's session is 84 to 94% of the tick.

**Limits, for later phases**

- Marking is Rust only: no editor, Blueprint or script surface (M4).
- Scripts still run on clients, including `world::spawn`, which makes a local-only object (M4: authority
  node).
- A replicated child sends its parent-relative transform; one spawned at run time under a parent arrives
  unparented, and interest measures the local position.
- The client's camera position is trusted (M5: possession).
- Components and variables do not replicate, so a plain object spawned from nothing has no mesh on the
  client: only class instances and level objects look right (M4).
- `--listen` has no listen-and-dedicated distinction and the play panel does not use it (M2, M6).
