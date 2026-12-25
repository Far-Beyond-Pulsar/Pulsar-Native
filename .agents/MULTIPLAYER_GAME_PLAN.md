# Multiplayer in a game: plan

Status: design; M1 (transport for games), M2 (the server build), M3 and the replication for many players are
built, and so are M4, M5 and the transport for many players: see "As built" (sections 13 to 22). Everything else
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
| Replication to many players: segments per grid cell, byte diffs made once, acked baselines, interest, byte budgets | `pulsar_scenedb::cells` | built, used by the game (section 14) |
| Interpolation by tick | `pulsar_state_sync::TickInterp` | built, used by the game's client |
| Prediction and reconciliation | `pulsar_state_sync::Predictor` | built, **not wired into anything** |
| Fixed-step tick loop, headless run of a game | `pulsar_game` (`tick.rs`, `standalone.rs --headless --frames N`) | built |
| Session kinds (`Editor`, `PlayInEditor`, `Standalone`, `Headless`), session roles | `pulsar_component_lifecycle`, `ScriptDriver::start_roles` | built, no network role |
| Play settings: Standalone / ListenServer / DedicatedServer / Client, players, tick rate, latency, loss | `engine_state::playback::MultiplayerSettings`, toolbar panel | UI and file only; **only the instance count is used** |
| Launching N copies of a game | `pulsar_platforms::local` (`PULSAR_INSTANCE_INDEX`, `PULSAR_INSTANCE_COUNT`) | built |
| Encrypted, authenticated TCP and UDP lanes | `ui_level_editor::core::collab::{secure, udp, tcp}` | built, in an **editor** crate, so a game cannot use it |
| Relay, NAT punch | `pulsar-relay` | built for editor sessions; game use unverified |
| `pulsar-multiplayer-core` (`Replicator` sends JSON state) | core | wrong shape for a game; do not build on it |

Not there at all when this was surveyed: a network role in the game, entity identity across machines, a way to say
what replicates, remote calls, a connection handshake for games, a server executable, and a build of `pulsar_game`
without the renderer. "As built" says which of them are there now.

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
- It maps onto `pulsar_scenedb::cells`: numeric fields become numbers of a layout (quantised);
  everything else goes as reliable messages, encoded once per object.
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

Built: a player gets whole cells of the grid around its camera (enter radius, exit margin, most objects), near
ones more often than far ones, the most overdue first within a byte budget (section 14). To add:

- a viewer per player, taken from the camera the server knows about;
- per-class policy (always relevant, owner only, cull distance);
- the client keeps level objects it lost interest in, frozen; spawned ones are removed.

## 6. Transport and joining

- Move `secure` and `udp` out of the editor into a core crate (`pulsar_net`), used by both the editor session and
  games. One handshake, one framing.
- UDP only for games: unreliable for state and inputs, a small reliable ordered channel (spawns, remote calls,
  level change) on top of it, so a lost packet never stalls state.
- Join: direct `address:port`; then a join code through `pulsar-relay` (punch first, relay as fallback).
- The handshake carries protocol version, content hash and level. A mismatch is refused with a reason.
- Who a player is lasts from one session to the next without an account (section 19). Accounts and matchmaking are a plugin's job (`publisher_steam` is the natural first one), not the engine's.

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
| M8 | Scale: ~~interest grid, bot benchmark~~ (built), lag compensation, predict on touch and island | stated tick time and bytes per player: `MULTIPLAYER_LOAD_TEST.md` |

M2 can run beside M1. It is the largest and riskiest piece, because it touches every plugin.

| M9 | Host migration: successor choice, authority handover, state the clients must keep | kill the host of 4 headless players; the others carry on with the same scores and objects |

Out of scope until asked: rollback netcode and replays. One world on several servers is sections 22 and 24, players in a
browser section 25.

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
| Cell size (m) | 50 | built |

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
| Connection attempts per second per address | 5 (fixed) | M1 |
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

- `pulsar_scenedb::cells` has only met simulated and loopback links with independent loss, not a real network.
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
- A client writes the server's transform over its own every tick, about 3 sends in the past (`net::shown`). No
  prediction yet.
- Settings: `project.multiplayer` (port, timeout, players, send rate, budget, burst, radius, margin,
  most objects, cell size, position step). Rotation and scale steps are fixed.
- Gate: `pulsar_game/tests/multiplayer.rs` (100 objects, two clients and a late joiner, in one process
  over loopback; packet loss is covered by the `pulsar_net` tests).

**How much it takes**: `tools/net_bots` measures it ([MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md)).

**Limits, for later phases**

- Scripts still run on clients, including `world::spawn`, which makes a local-only object (section 16:
  `game::has_authority`).
- A replicated child sends its parent-relative transform; one spawned at run time under a parent arrives
  unparented, and interest measures the local position.
- The client's camera position is trusted (M5: possession).
- A plain object spawned from nothing has no mesh on the client: only class instances and level objects look
  right.
- The play panel does not use `--listen` or the dedicated server (M6).

## 14. Replication for many players, as built (2026-12-24)

Built for servers with hundreds of players: no shared copy of the world, segments per grid cell that no two threads
share, and a cost per player that depends on what is near it. The core is SceneDB's: `pulsar_scenedb::cells`, which
knows no socket or clock; `pulsar_game::net` connects it. (`pulsar_scenedb::cells::world` does the same for the
`#[replicate]` fields of any `World`; the game has its own rules about who replicates what, and uses the core.)

```
game thread                         frame                      network thread, and its helpers
read what changed        ->   the blocks of bytes         ->   keeps 32 versions of each segment
write it into blocks          that changed, moved              per player: what is in range and due
send orders (channel)                                          per segment: one diff for each baseline in use
                                                               per player: copy its diffs, seal, send
```

- **Segments.** The objects of a cell (50 m) are in segments of a few slots, each a block of bytes: a record of fixed
  size per object. An object that crosses into another cell
  changes segment, a little past the edge so that one standing on it does not go back and forth. Positions are whole
  steps from the cell's corner, so they are as exact 100 km away as at the origin.
- **Publishing takes no lock.** The game hands over a `Frame`: the blocks that changed, and it is the network
  thread's from then on. Four may wait; after that the changes stay with the publisher until there is room, so a slow
  network thread costs a bounded amount and gets the newest state. A segment in which nothing changed is not in it.
- **The game never waits for the network.** `net::server` runs in the tick: it reads the transforms and publishes.
  `net::delivery` is a thread of its own. When it is slower than the game, it leaves out the ticks it was overtaken by.
- **Diffed once.** What is sent is which bytes of a segment's block differ from a version the client has, as offsets
  and the new bytes. Players who have the same version get the same diff, so in a crowd the cost of encoding does not
  grow with the number of players.
- **Rates by distance.** A segment in the nearest third of the radius is due in every send, then in every second, then
  in every fourth. Within a player's byte budget the most overdue go first, so nothing starves.
- **Lost datagrams are not repeated.** A client acknowledges which datagrams came; the next block builds on what it
  has. Something that has come to rest is sent again once its datagram must be lost.
- **Reliable messages** say which objects exist (`Spawn`, encoded once per object), which left and which objects of
  the level were destroyed. An object is made on the client when both its introduction and its state are there.
- **What a client reads cannot reach outside a block.** Every diff in a datagram is checked against the block's size
  before a byte of it is written, in safe code, into the client's own copy and never into a `World`. Both sides
  compare the fingerprint of the layout when a client joins (`Welcome`). The server reads no diffs from players.
- **Bounds.** 2^17 segments, 32 versions of each, 64 datagrams in flight per player, 4,096 players, 4,096 destroyed
  level objects remembered for those who join later.

**Not built**: velocity in the blocks (a steadily moving object still changes every send), many datagrams per system
call. Variables and properties are section 16, the transport section 18, several servers for one world section 22.

## 15. The dedicated server, as built (2026-12-23)

`pulsar package --project DIR --out DIR --server` makes `<project>-server`, the libraries it loads and its content.

```text
<project>-server [--port N] [--level LEVEL] [--max-players N] [--tick-rate HZ]
                 [--password-file FILE] [--world WHERE] [--content DIR] [--log FILE] [--ticks N]
                 [--browsers | --certificate FILE --certificate-key FILE]
                 [--zones FILE (--zone NAME | --gateway N | --host ADDRESS | --director)
                  [--zone-secret-file FILE] [--zone-listen ADDRESS] [--metrics ADDRESS]]
```

- **The program** is `pulsar_game::server`: the game's tick loop at a fixed rate (`project.multiplayer`
  `tick_rate_hz`, 30), no window, no renderer. It stops cleanly on Ctrl+C or a terminate signal. When it falls more
  than 250 ms behind it drops that time instead of running ticks in a burst, and says so in its status line, once a
  minute. `--log` writes a file that never takes more than `server_log_limit_mb`.
- **`NetRole::DedicatedServer`**, from `TickLoop::serve`. Nobody plays on the server: the game mode and game state
  run, no player controller or character is spawned, and `on_player_joined` is not sent. Nothing sends it for the
  players who connect either (M5: possession).
- **How it is built**: `pulsar_platforms::entry::prepare_server` makes a package over the generated game crate
  without its feature `client`. That feature is what turns on `pulsar_game/client` (the renderer and the window), the
  plugins' `gpu` and the `client_only` plugins (`PLUGIN_SYSTEM.md`, "What a dedicated server leaves out").
- **What is left of the renderer in it**: 16 small `helio-*` crates that hold only the values components take their
  defaults from (`helio-mats`, `helio-settings`, the row types of some passes). They link no GPU code.
- **Content**: textures, materials, sounds, render pipelines and the files of `client_only` plugins are left out
  (`pulsar_package::client_only`), and nothing is prepared for drawing. Meshes ship whole, because physics makes
  colliders from them.
- **Gate**: `plugins/installed/tests/server_build.rs`. The ignored test builds a project's server and runs 1,000
  ticks.

**Not built**: a server in the editor's build configurations and play panel (M6), a server for another platform than
the one that builds it, meshes reduced to what collision needs, and a slower tick when nobody is connected.

## 16. Replicated variables and properties, as built (2026-12-23)

What an object says of itself besides where it is. The core is `pulsar_scenedb::cells` too (`Value`); the game's part is
`pulsar_game::net::fields` (what is said) and `scripting/driver/mirrored.rs` (what a client does with it).

**What is replicated**

- A class variable with "Replicated" set in the Blueprint editor's variable details, or `@replicated()` on a
  TypeScript field. "When it changes" (`@onChange("method")`) names an event that runs on clients when a new value
  arrives. It runs once a frame at most, after all of the frame's values are in place, and not on the server.
- A component property with `#[property(replicated)]`: `HealthComponent.health` and `max_health`, and a light's
  `enabled`, `intensity` and `color` so far.
- An object replicates when its class has a replicated variable, when it has a `ReplicationComponent`, or when Rust
  called `TickLoop::replicate`. The component also turns it off, and says who has the object: players near it, or
  everyone. The game state always is replicated to everyone; a client mirrors it and spawns none of its own.

**How a value travels**

- Values go in the same datagrams as the segments, encoded once for everyone who gets them, and are not repeated as
  such: a value whose datagram was lost is sent again with the value it has by then. A client can miss a value that
  was overwritten soon after; it never ends on an old one, because every value carries the tick it was said at.
- An object's `Spawn` says how many values belong to it, and it is made once they are here, so its first `begin_play`
  already sees them. A value too long for a datagram goes as a reliable message, one over 16 KB is refused.
- A variable is compared once a tick with what was last said. Properties are read only when their component changed.
- A client that writes a replicated variable itself gets the server's value back within 8 frames. A property it
  writes stays until the server's next change, so plugins ask who decides before they write one.
- The server and the client must have the same class: `Spawn` carries a hash of its replicated variables, and values of
  a class that differs are refused.

**Scripts**: `game::has_authority` ("Has Authority") is true on the server and in a game without a network. Rust and
plugins ask `pulsar_class::replication::has_authority(world)`; `HealthComponent` takes damage only there.

**Not built**: arrays sent as what changed in them, a rate or priority per variable, and exported Rust actors with replicated variables (the export
refuses the class).

**How much it takes**: [MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md)'s runs gave the same numbers with this in
place. Its bots' objects say no values.

## 17. Players, calls and control, as built (2026-12-23)

**Players.** Everyone in a session has a number: 0 is the server's own player and the player of a game without a
network, the others get theirs when they join. Once a client is ready the server spawns a player controller and a
character for it, a little apart from the others. They are destroyed when it leaves, and are there again when it comes
back (section 20). An object is a player's when
it or an object above it has an owner (`pulsar_class::replication::{set_owner, owner_of}`, "Set Owner", "Get Owner",
"Is Mine"). A client is told only what is its own. A player's controller goes to that player only; the game mode goes
to nobody. A variable replicated "To its owner" follows the owner: a new one is told, the last one hears no more.

**Calls between machines.** An event of a Blueprint has "Runs on" (Where It Is Called, Server, Owner, Everyone) and
"Delivery" in its details; TypeScript has `@runsOn("server" | "owner" | "everyone")` and `@unreliable()`. A call is
made like any other. The compiler puts one native call at the start of such a function (`remote::here`), which says
whether to go on here and passes the call on otherwise, so every way to call it is covered. What the server refuses
from a client:

- a function that does not run on the server, or that the class does not have;
- a call on an object that is not theirs;
- arguments that do not read as the function's, or are more than 4096 bytes;
- more than 60 calls a second.

**Control.** The player's machine does not wait for the server to walk its character, and the server believes nothing
about where that character is. Both play it by the same numbered steps of 1/60 s, made from the same nine bytes of
what the player asks (direction, view, jump, crouch, sprint). `pulsar_scene_model::piloted` has the rules, and is
where the three parts meet that do not know each other:

| Part | Player's machine | Server |
|---|---|---|
| network (`pulsar_game::net`) | sends the asks the server has not answered, again with every new one | takes them as asks for that player's own character, whichever that is; answers how it stood |
| character plugin | makes a step of what the player asks now | makes the same step of what was asked |
| physics plugin | plays it at once; when the answer differs by more than 1 cm it goes back there and plays the later steps again | plays it |

- A correction is not seen as a jump: what is shown runs to the corrected place with a half life of 0.1 s, unless it is
  more than 3 m away.
- The server plays asks at 1.05 times its own clock at most, with half a second to catch up, so asking more often
  does not make a player faster. Of asks that wait it keeps the newest 32. After 0.25 s without one the character
  stands, and falls.
- Any nine bytes are asks a player could make. An ask has no speed and no position in it, and does not say whose
  character it is for.
- Speeds are the server's: a client that changes `walk_speed` itself is corrected. A sprint is `sprint` and
  `sprint_speed` on the character for that reason.
- Input events run on the player's own machine only. This changes the plan, which had the server publish them again: a
  graph would then run its input twice for one key. What a key does for everyone goes through an event that runs on the
  server, and walking, looking, jumping, crouching and sprinting travel as asks.
- Everything a server moves carries `pulsar_scene_model::motion::Mirrored` on the players' machines, with the speed it
  is seen to go at. A character controller that has it does not fall or walk there; it only takes its size and says
  whether it stands on something, and the character plugin tells the animation how it goes.
  `CharacterComponent.crouching` is replicated, so others see a crouch.
- `PlayerInputComponent` hears this machine's devices only on the local player's objects and on nobody's.

**Measured** (`plugins/installed/tests/multiplayer.rs`): a dedicated server and four clients run a Blueprint game over a
link of 100 ms each way with 5% loss, walking and sprinting
in four directions, jumping and crouching.

| What | Result |
|---|---|
| Own character moves after the input | in the same ticks; the server's moves 6 ticks (100 ms) later |
| Corrections in 6 s of walking and sprinting | 1 a player, for the fall at the start |
| Own character, once it stands | exactly where the server has it |
| Other players, once they stand | within 2 mm (positions are sent in steps of 2 mm) |
| Own character's longest step in a tick while sprinting at 7 m/s | 0.12 m, which is 7 m/s |
| A character the server moved by 3.6 m | within 1 cm on every machine in 2 s |

**Not built, and known**

- Anything else that moves a player's character (a moving platform, another player, a push) is not foreseen on their
  machine: it is corrected, which shows as a soft pull.
- Other players are shown 100 ms in the past, and the server does not go back to what a player saw when they shot.
- A character that turns its body on its own (`orient_rotation_to_movement`) turns on each machine; it is not
  corrected, and ends the same.
- Where another player looks is not sent, only how their body is turned.
- Bodies that physics moves (crates) still run in each machine's physics and are put back where the server has them.
- Rust and plugins that control something other than a character have `Piloted` but no example.

## 18. The transport, as built (2026-12-23)

`pulsar_net::game` is one UDP socket with sealed datagrams between a `Host` and its `Client`s. It has no threads and
no clock; its owner polls it. The parts, each in a file of `pulsar_net/src/game`:

| Part | What it does |
|---|---|
| `door` | Who gets in: a join cookie, limits, the handshake |
| `link` | One connection: puts channels into datagrams |
| `path` | Which datagrams arrived, how long a round trip takes, what is lost |
| `congestion` | How many bytes a second a connection may send |
| `reliable` (one level up) | Messages that all arrive, in order |

**Joining.** A client says hello and gets a cookie: a MAC of its address and its hello under a secret of the host. Only
a hello that comes back with its cookie costs a key exchange and memory. Nobody can do that from an address that is
not theirs. The answer is shorter than the hello, so a host is of no use to flood somebody else. After that an address
(an IPv6 /64) may begin 5 handshakes a second, 20 at once, and all of them together 2,000 a second. Players on the
server's own machine have no limit of their own. The cookie costs one more round trip, always: a server that asks
for it only under attack has a second way to join that is hardly ever tested.

**Datagrams** carry one of three things: pieces of the reliable channels, a state datagram, or a message sent once.
Each may bring an `Ack` (the newest datagram that came and the 63 before it, and how long the answer waited), so most
answers cost no datagram of their own. State that is overtaken is dropped on arrival; the others are taken late, and
once.

**Lost datagrams** are known by three later ones that came, or by 1.25 round trips, or by silence. What is repeated is
the part of the channel that was in them, at once. Before, everything was repeated every 100 ms.

**Channels.** `Main` has what the game cannot go on without: spawns, calls, the level. `Bulk` has values too long for
a datagram. A long value does not hold up a call.

**Congestion control.** A game's bytes are few and have to be early, so the queue on the way is watched, not only loss:

- A queue is a round trip more than 30 ms (or a quarter) above the shortest of the last ten seconds. Then less is sent
  than arrives, until the queue is gone.
- Loss counts only when it is more than is usual on that link. A radio link that loses 20% whatever is sent keeps its
  rate.
- A cut is also a question: when a queue or a loss is the same after five rounds of sending less, somebody else makes
  it, and the rate goes back.
- The rate starts at 120 kB/s, grows only while the game has more to send than it may, and stays between 4 kB/s and
  8 MB/s. "Budget per Player" is a second limit: the project's own.
- When nothing arrives at all, an eighth of the rate goes on being sent, so the end of an outage shows, and the limit is
  then looked for anew.
- Reliable messages get half of the rate at most while state waits, and always their part of it.
- `Viewer::pack` gets what the link takes now. What does not fit is sent later, the most overdue first.

**Sockets** ask the system for buffers of 8 MB. Linux gives `net.core.rmem_max` at most (often 208 kB), which a busy
server should raise: `sysctl net.core.rmem_max=8388608`, and `wmem_max` too.

**Measured**: `MULTIPLAYER_LOAD_TEST.md`, "Slow links and fake joins".

**Not built**

- One system call for many datagrams. Measured on Linux: `sendmmsg` saves less than 10% of a send, and segmentation
  offload (GSO) needs several full datagrams for one player to save more, which a player seldom gets.
- Reading the socket on more than one thread. With 1,000 players reading takes 4 ms of every 33 on the network thread. Sending has been on every core since section 14.
- Finding the largest datagram a link takes: it is 1,200 bytes everywhere (for a browser, what its QUIC found).

## 19. Who a player is, as built (2026-12-23)

A player's number is of one session. Their identity stays: 32 letters and digits, `game::player_identity(player)` for
scripts ("Get Player Identity") and `pulsar_class::replication::identity_of` for Rust. A server that keeps something
about a player (what they own, where they were, a ban) keeps it under that.

- **It is a key pair on the player's machine** (`pulsar_net::player`, Ed25519), made the first time they host or join,
  in `player.key` beside the game's saves. The identity is the start of the SHA-256 of its public half. There is no
  account and no service to ask, so it works on a LAN and on any server.
- **It is proved, not claimed.** Both ends of a connection derive the same 32 bytes from its handshake, different for
  each connection. The first thing a client says is its public key and its signature over them. The server checks it
  once, at the cost of no extra round trip. What a server learns cannot be used to pass for the player on another one.
- A wrong proof, a second one or none before joining ends the connection, with the reason in the player's log.
- **Games at one machine are different players.** A game holds a lock on its key while it runs. The second one of the
  same project takes `player 2.key`, and so on, so testing with three windows is three players, the same three the next
  time.
- **One identity plays once.** Who joins while they still play somewhere else replaces that connection. A player whose
  game crashed does not wait for the old one to time out, and what is theirs is never in the world twice.
- The server knows everyone's; a client is told no one else's. The player who hosts has one too. In a game without a
  network it is empty.

**What it does not do.** Whoever has the file is the player, and who loses it is a new one. One person may make many
identities, so a ban by identity stops only someone who does not try. A file that cannot be read is left alone and the
player is a new one for that session, with a warning. The file is protected like any other of the user's files, no
more. It is never part of a synchronised project, and the generated `.gitignore` leaves it out.

**Not built**: tickets of a platform (Steam and others), which prove an account. They would come from a plugin and
stand beside this one.

## 20. What stays of a player, as built (2026-12-23)

A player who leaves and comes back finds their character with what it carries, where they left it, and their scripts'
variables. The server keeps a record of each by identity: in memory while it runs, and in every saved game. How it
works and what a game's scripts have to know is in [SAVE_GAMES.md](SAVE_GAMES.md) ("Players on other machines",
"Players who left").

A dedicated server that also keeps them when it stops, or crashes, is section 21.

## 21. A server that keeps its world, as built (2026-12-23)

`--world FILE`, or `--world postgres://user@host/database#name` (also `PULSAR_WORLD`, because an address may hold a
password). The world is written there as it is played, and the next server goes on where the last one was: the level,
every object, the scripts, and every player with what they own. `--level` is for a new world. How it works inside is
in [SAVE_GAMES.md](SAVE_GAMES.md), "A server that keeps its world".

- **How much a crash loses**: at most the seconds since the last save, `project.multiplayer` `keep_world_every_s`
  (5). A clean stop loses nothing.
- **What belongs together stays together.** A save is the world at the end of one tick, written in one transaction. A
  trade that ran in one tick is there for both players after a crash, or for neither.
- **To confirm a trade**, a script calls **Save Game** and tells the players when **On Game Saved** comes: it is on the
  disk then. Trades of the same moment share one write. The name given is only handed back; such a server has no slots,
  and **Load Game** says so.
- **Players who are away cost no memory.** What is theirs is in the store, however many they are, and is read when
  they come, a tick or two later. If it cannot be read they wait: starting them over would write over what they own.
- **One server has a world.** A second one is refused. With Postgres, a server that lost its connection and was
  replaced can write nothing any more, and stops with an error.
- **When the store fails** (a full disk, a database that is away) the game goes on, nothing is called saved, and it is
  tried again every 2 seconds with everything that is missing.
- **Where it is stored**: `crates/core/pulsar_world_store`, a table of keys and values with batches written whole. A
  file (SQLite) or Postgres; another database is one more implementation of its trait `Store`. A game that packages a
  server gets both.

**The gate**, `pulsar_game/src/save/tests/killed.rs`: a server whose players trade is killed at random moments, started
again and compared. `PULSAR_KILLS=1000`, 2026-12-23:

| Store | Kills | Trades confirmed | Lost, doubled or in part |
|---|---|---|---|
| File | 1,000 | 70,918 | 0 |
| Postgres 16 on the same machine | 1,000 | 73,389 | 0 |

A kill ends the process. The machine losing power was not tried: both stores wait for the disk to say it has the data
(`synchronous = FULL`, Postgres' default), and that is as good as the disk's word.

**What it costs**: 1,000 players and 20,000 objects made in play, release build, a 4-core cloud machine. "Tick" is a
tick without a save, and the save happens in one tick.

| Moved since the last save | Tick | The tick that saves | On the disk after |
|---|---|---|---|
| Nothing | 1.1 ms | 7.5 ms | 50 to 60 ms |
| 100 objects, 100 players | 1.3 ms | 8.1 ms | 59 ms |
| 2,000 objects, 1,000 players | 3.8 ms | 17.9 ms | 120 ms |
| All, the first save | 10 ms | 121 ms | 287 ms |

The first save of a level is whole, and so is one after a sublevel came or went; each other one has what changed.

**Not built**: a transaction with something outside the world (a shop's
payment), going back to an earlier state of the world (copy the file, or the database's own backups), and a server that
the editor plays with a kept world.

## 22. One world on several servers, as built (2026-12-23)

The world's ground is cut into **zones**, and each zone has a server of its own. Players connect to a **gateway**, which
shows them all zones as one world. A player who walks from one zone to the next keeps their connection, their
character and everything they see. The code is `pulsar_game::zones` (the map, the moves, the connections),
`tick/zones.rs` (what leaves and what comes) and `net/{gateway,merge,feed,post,across}.rs`.

```text
<project>-server --zones zones.json --gateway 1 --port 7777
<project>-server --zones zones.json --zone west --world west.world
<project>-server --zones zones.json --zone east --world east.world
```

All three also need the same secret, 16 characters or more: `--zone-secret-file FILE` or `PULSAR_ZONE_SECRET`. The
file says who has which ground, and is the same for all; `zones/map.rs` describes it. A zone needs `--world`, a store
of its own (section 21). `--zone-listen` is for a machine whose own address is not the one the others call.

- **What is in a zone** is what one server alone decides: everything with a script, with a ReplicationComponent, with a
  component whose class acts by itself (`ClassSpec::one_server`: NPCs and their groups), or made in play. The rest of a level is scenery and is on every server, as it is on every client. The level is loaded
  whole everywhere, so splitting the world saves simulation and not the memory of its scenery.
- **A move loses nothing and doubles nothing**, whichever server ends at whatever moment. What moves leaves the world in
  the same cut that puts it into a numbered parcel; the parcel is sent once the store has that cut, and dropped once
  the other side's store has it (`zones/moves.rs`). It goes when it is 4 m outside, with everything under it; a player
  goes with all that is theirs.
- **When a server ends**, its players stay connected and see its objects stand still. The next one with the same store
  goes on where the last save was (at most `keep_world_every_s` before, 5 s), and the players with it.
- **What stands just across the edge** is there as a copy, up to `border` metres of the file (50): bodies meet it, and
  scripts find it and read its variables. Its scripts do not run. An event marked to run on the server, the owner or
  everyone runs where the object is, wherever it is called. Destroying a copy is refused with a warning.
  A copy is in no store: an object that went stays gone in this one's while its copy is here (`capture::kept_here`).
- **Several gateways** may share the players. Each has a number. Who joins again through another one replaces their
  older connection there.
- **The connections between the servers** are encrypted, and only who has the secret can be one of them. They find each
  other again by themselves.
- **What the level had and play destroyed** is told to who joins later, also after the server was started again. A
  server without zones did not do that either, and does now.

**The gates.**

| Test | What it does | Result |
|---|---|---|
| `zones/moves.rs`, the rules alone | 1,000,000 moves with random crashes and lost messages | 0 lost, 0 doubled |
| `save/tests/zones.rs`, `PULSAR_ZONE_MOVES` | three game worlds with players, trades, objects and crashes | 1,000,041 moves, 4,639 crashes: 0 lost, 0 doubled |
| `save/tests/killed_zones.rs`, `PULSAR_ZONE_KILLS` | three server processes killed at random moments | 1,000 kills, 151,963 moves: 0 lost, 0 doubled |
| `net_bots --zones 4 --check` | many players through a gateway, objects walking across | [MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md) |

**What a game has to know:**

- An object of the level that players may carry off needs a ReplicationComponent (or a script). Without one it is
  scenery: each server has its own.
- An object that a save rule leaves out of saves does not go to another zone and has no copies.
- A plain function called on a copy acts on the copy alone, and is overwritten by the next news of it. Use an event that
  runs on the server.
- A trade between players in two zones is not one step: move one of them first, or make it two trades that can each
  be undone.
- The game mode and game state are those of the zone with the level's start, where new players begin too. The other
  servers run their own, which players do not see.
- Such a world stays in its level: **Open Level** is refused. A sublevel that is shown must not have objects that a
  zone decides.
- The zones of such a file are fixed. A store knows the ground it was made for and refuses another map. For zones that
  change with the load, see section 24.

**Not built**: a trade across an edge as one step, one game state for all zones, players or controllers as copies across
the edge of what everyone sees.

## 23. Kinds that replicate by themselves, and copies, as built (2026-12-23)

- **By kind.** What brings an object to life may say that players near it have it, so that nobody sets it up: it puts
  `pulsar_class::replication::Replicated` on the object. NPCs do. An object's `ReplicationComponent` has the last word.
- **Copies.** An object the server makes while playing has a class, which a client has too, or it is a bare object.
  One that is a copy of an object of the level carries `CopyOf` with that object's id, and `Spawn` says it. The client
  makes it from the level file, not from the object in its world: play has changed that one, or it is gone
  (`net::copies`, `LevelPart`). The file is read once more, on a worker, when the first copy comes; a level shown
  inside the level is read the same way. What is in a copy has the id `copied_child_id(copy, child)` on every machine.
- A saved game keeps `CopyOf`.
- **In a world on several servers** an NPC thinks where it is. The copy a neighbour has of it walks as told, and other NPCs
  see it and step around it. Where its patrol began goes with it, so its round does not move. What it was doing and what
  it remembered begins again on the next server (`plugins/installed/tests/npcs_zones.rs`).

**Not built**: changes the server made to the level's object before it was copied are not in the copy a client makes,
except what is replicated.

## 24. Zones that split and join with the load, as built (2026-12-24)

One more program, the **director**, decides where the borders are. It cuts a zone in two when its server has too much
to do, lets one with little to do give its ground to those beside it, and gives the zone of a server that ended to
another. The servers are all alike: each waits until it is given a zone. The rest is as in section 22.

```text
<project>-server --zones world.json --director --metrics 0.0.0.0:9100 --world 'postgres://server@db/game#{zone}'
<project>-server --zones world.json --host 10.0.0.11:7101             --world 'postgres://server@db/game#{zone}'
<project>-server --zones world.json --host 10.0.0.12:7101             --world 'postgres://server@db/game#{zone}'
<project>-server --zones world.json --gateway 1 --port 7777
```

```json
{ "director": "10.0.0.10:7100", "border": 50,
  "rules": { "split_above": 0.7, "merge_below": 0.45, "split_after_s": 5, "merge_after_s": 60, "spares": 1 } }
```

`--host` is the address the other servers find this one at. `{zone}` in `--world` stands for the name of each zone
(`zone-0`, `zone-1`, ...; the director's own is `director`): any server must be able to open any zone, so on several
machines that is a database. The rules are the defaults and may be left out. Loads are shares of the time a server has:
what its ticks take, or what its network thread takes if that is more.

- **What keeps the world safe is not the director.** A split or a join only changes who has which ground. What stands
  there then moves as it does when it walks: in parcels that no crash loses or doubles (section 22). Servers may go by
  different borders for a while, and no zone is ever written by two: its store has one writer.
- **A split** takes a server that waits, gives it an empty zone, and only then half of the ground, cut where both halves
  have about as much to do. A zone is not cut narrower than twice `border`. `spares` servers are always left waiting,
  for zones whose server ends. With none left there is no split, so start as many servers as the busiest hour needs, and
  one more.
- **A join** gives a zone's ground to the zones on the other side of its edge. Its server goes on until everything is
  gone and nothing is on the way to it, then closes the store and waits again.
- **A border rests** for 15 s after it changed, so the zones do not swing to and fro.
- **A server that ends** is replaced as soon as its connection breaks. One that is told to stop (Ctrl+C, a terminate
  signal) asks for that first, and ends when another has its zone: that is how to take a machine out of use.
- **When the director ends**, the world is played on with the borders and servers it has. Only a server that ends
  meanwhile is not replaced, until the director is started again. It keeps what it decided, waits 7 s for the servers
  there are, and goes on.
- **The first zone** (`zone-0`) begins with the level, takes in who joins, and never gives its ground away.
- **Numbers for people**: `--metrics` answers with the count of zones, waiting servers, splits and joins, and each
  zone's server, load, players and objects, as Prometheus reads them.

The code is `zones/directory.rs` (the borders, and how they may change), `zones/director.rs` (the decisions; it knows no
clock, network or disk), `zones/{office,desk}.rs` (the director's and the servers' ends of their connections) and
`server/{host,direct}.rs` (the two programs).

**The gates.**

| Test | What it does | Result |
|---|---|---|
| `zones/director_tests.rs`, `PULSAR_DIRECTOR_HOURS` | the decisions alone, through a simulated day of crowds and crashes | 24 h: up to 39 zones, none longer than 0.5 s without a server while the director was there, one zone again at the end |
| `save/tests/zones_that_change.rs`, `PULSAR_ZONE_STEPS` | game worlds with players and objects; borders change at random, servers end at random | 24,000 steps, 380 splits, 382 joins: 0 lost, 0 doubled |
| `save/tests/directed.rs`, `PULSAR_DIRECTED_KILLS` | the real programs: director, servers, gateway, a player | 12 kills, some of the director too: the player kept connection and character; a zone was at most 6.0 s without a server |
| `net_bots --servers N --kill-every S --check` | many players, a crowd that wanders, servers killed meanwhile | [MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md) |

**Not built**: starting and ending machines by itself (the numbers are there for whatever does), moving a zone to a
better machine, more than one level.

## 25. Players in a browser, as built (2026-12-24)

A player in a browser joins the same server as everyone else, at the same UDP port, and says and hears the same
messages. There is no second protocol, no proxy and no second set of limits.

- **How it gets there.** A page may not open a UDP socket. It may open a WebTransport session, which is HTTP/3 over QUIC
  and has datagrams. Each of those carries one of the sealed datagrams of section 18, byte for byte, so joining, channels,
  loss, congestion and identity are the same code on both sides. QUIC's own streams are not used.
- **One port.** A datagram that is neither of a connection of ours nor the start of one goes to QUIC (`game/browser.rs`).
  That is `quinn-proto`, which has no threads and no sockets and is polled like the rest; `wtransport-proto` reads and
  writes HTTP/3's frames, and `ring` does all cryptography.
- **One congestion control.** Ours decides; QUIC's is switched off (`Unhindered`), because two of them on one connection
  hold each other back.
- **Limits.** An address has to prove itself (QUIC's Retry) before a handshake costs anything, and the handshakes an
  address may begin are counted together with those of desktop players. At most 1,024 browsers are connected without
  having joined, each for 10 s at most, and the oldest makes room for a newer one.
- **A datagram that does not fit** goes in two halves (`game/halves.rs`). A cell needs 1,150 bytes and QUIC promises
  less; in practice Chromium takes 1,211 and nothing is cut.
- **Closing the tab** ends the connection at once, without a time-out.

**The certificate.** A browser connects only to a server that shows one.

| Server option | In code | What a page needs |
|---|---|---|
| `--certificate FILE --certificate-key FILE` | `Certificate::Files` | `name:port`. For a server with a name and a certificate of an authority. The files are read again every hour; a broken one is reported and the last stays |
| `--browsers` | `Certificate::MadeHere` | `host:port#hash`. Made by the server, holds 12 days (browsers take 14 at most) and is replaced every 10. The hash is in the log and is what `TickLoop::admit_browsers` returns. It changes with the certificate and with each start |

Without either, browsers are not answered. With zones the gateways take them (`Gateway::admit_browsers`), and the zones'
servers refuse the options.

**In the page** a game calls `TickLoop::connect("host:port#hash")` as it does anywhere. The key of section 19 is in the
page's `localStorage` (`pulsar.player`, one entry of fixed size), so two tabs of one browser are the same player, and
the later one takes over. A page cannot host.

**Which browsers.** Tried: Chromium and Firefox. Safari has WebTransport since 26.4 and was not tried. The session is
opened by the drafts all three know; newer ones need QUIC's `RESET_STREAM_AT`, which `quinn-proto` does not have.

**The gate**: `just page-player --check --loss 0.05` (`tools/page_player`). It builds the game for the browser, opens it in
a browser without a window, has a desktop player join the same server, both through links that lose datagrams, and
compares what each sees with what the server has. Without `--check` it serves the page, to look at it. CI does not run
it: it needs LLVM, `wasm-bindgen` and a browser. The tests in `game/browser/tests.rs` run everywhere, with a page
written in Rust.

| Browser | Loss each way | Both joined after | 200 objects moved, 20 ended | Largest difference |
|---|---|---|---|---|
| Chromium | 0%, 5%, 15% | 0.5 to 0.8 s | seen by both | 2 mm |
| Firefox | 0%, 5%, 10% | 2.2 s, with its start | seen by both | within the same limit |

What a browser player costs the server is in [MULTIPLAYER_LOAD_TEST.md](MULTIPLAYER_LOAD_TEST.md).

**Not built**

- **A whole game in a browser.** This is the game without its renderer (`pulsar_game` without `client`): the world, its
  replication and scripts' natives. Drawing it is [PLATFORM_PLUGINS_PLAN.md](PLATFORM_PLUGINS_PLAN.md), section 7.
- Joining by code through the relay: a page needs an address.
- A server whose address a page finds by itself, and handing the hash of a certificate made here to pages.

## 26. Voice chat, as built (2026-12-25)

Players talk to each other through the game's server. The audio plugin has the microphone and the ears
(`plugins/vendor/audio/README.md`, "Voice chat"); the session has the network and knows nothing of sound. They meet in
the world at `pulsar_scene_model::talk`.

```text
microphone -> Talker (Opus) -> talk::say -> client -> server -> who may hear it -> client -> talk::take_heard -> Hearing -> mixer
```

- **Who hears whom is the server's word.** `talk::Speaker` on a player's character has a reach in metres and the name of
  a channel. The game's server reads it each send; a player's own copy counts for nothing. The game thread hands the
  change to the network thread, which passes packets on as they come (`net/voices.rs`), so a voice does not wait for a
  tick.
- **By distance**, from the speaker's camera to the listener's, and 10 m more, because both have moved since. How loud
  that is, is the listener's own work: the voice is a sound at the character.
- **By channel**, wherever the two are. A listener is told which of the two it was.
- **At most eight at once** reach a player: those of the channel, then the nearest. Another takes a place only when 20%
  nearer, or after half a second of silence. So a crowd of any size costs a player the same: 8 voices are about 30 KB/s.
- **Limits**: 60 packets a second from a player and 512 bytes each. What is over is dropped before anything reads it.
  What is in a packet the server does not look at.
- **Packets are loose**: lost ones are not sent again. Each carries enough of the one before to fill one gap (Opus FEC).
- **What a packet costs** goes by how many hear it, not by how many players there are: the network thread keeps the
  listeners in cells of 32 m and the speakers of each channel by its name. Measured (one core of a cloud machine, players
  20 m apart, a tenth of them talking, 26 listeners a packet): 3.7 us a packet with 5,000 players, where looking at every
  player took 335 us; 20,000 players with 2,000 talking take 37% of a core, without the sending.
- **With zones** the gateway passes them on, by what the zone of the speaker says.
- **With several gateways** the speaker's one checks what they may send, passes it to its own listeners, and hands it on
  with who may hear it and from where (`orders::Speech`). Gateways do not know each other, so the zone the speaker is in
  relays it (`net/post.rs`, on its network thread, never through the game); while that zone is gone, another does. Each
  gateway then finds the listeners among its own players, and the eight at once are counted there, whichever gateway
  they speak through. What is said within one step of a gateway goes as one message. A zone tells the gateways whether
  there are others, so with one gateway nothing is sent.
- **A dedicated server** opens no device and links no codec.

**The gates**: `net/voices.rs` (distance, channels, the crowd, the flood, cells against a look at everybody),
`net/voice_tests.rs` (server, clients and the player who hosts), `gateway` merging
(`who_hears_a_player_is_said_by_the_zone_they_are_in`, `what_a_player_says_goes_to_the_other_gateways_through_a_zone`),
`save/tests/gateway.rs` (`players_hear_who_came_through_another_gateway`: two gateways, three zones, across a border,
over a channel, and with the speaker's zone gone), and
`plugins/installed/tests/multiplayer.rs`: a packaged game, a dedicated server and four players over 100 ms and 5% loss
hear exactly whom they should.

**Not built**: every other gateway gets every packet that is said, also one that has no listener for it. Speech is about
4 KB/s for each player who talks.

## 27. Logs: what a component keeps that only grows, as built (2026-12-24)

The edits of a voxel terrain are too many to send again as a property whenever there is one more. A component's crate
registers its log (`pulsar_class::replication::ReplicatedLogRegistration`): `news` hands over what was not told yet as
pieces of at most 48 KB, `hear` takes a piece in on a player's machine. What is in a piece is the crate's.

- **Server**: `capture` asks every log at each send (`net/logs.rs`); one with nothing new costs a comparison. The network
  thread keeps the pieces of the level, encoded, and how many each player was sent, so who joins late is told the same
  row from its beginning. It sends them on the bulk channel, at most 512 KB on the way to a player at once.
- **Client**: a piece names the object by its stable id, the class and which of them it is, and the level by the tick it
  began at. It waits until that object is there; one of an earlier level is dropped.
- **Everyone** in the level hears all of it, wherever they are.
- **A terrain's piece** (`helio_voxel_data`, `journal/pieces.rs`) says after how many edits it goes and their hash, so a
  level that is not the server's is noticed, and an undo is one that goes on from earlier. Edits in the level's own edit
  file are not sent: players have it.

**Not built**: zones (a server of one zone sends none and says so once), prediction of a player's own edit, keeping only
what is near a player.

## 28. States: what a plugin simulates for the whole level, as built (2026-12-25)

A fluid is in no component, and most of it has changed again before every player heard of it. A plugin registers it as a
state (`pulsar_class::replication::ReplicatedStateRegistration`): `news` says what changed, each part with a key of 64
bits and at most 48 KB, and `hear` takes the newest of a key in on a player's machine. No bytes: that part is gone.

- **The newest only**: the network thread keeps one message a key, in the order they were said (`net/states.rs`,
  `Row`), and the place each player heard up to. A newer one takes the older one's place at the end, so a slow player
  skips what was overtaken, and who joins late is told what is there now and nothing that was.
- **Not too much on the way**: a player has at most 128 KB of it queued, for what is queued cannot be overtaken any more.
  It goes on the bulk channel after the logs: a hole in the ground is there before the water that runs into it.
- **Nobody plays, nothing is asked.** With the first player everything is said anew (`anew`).
- **The plugin says how much**: `news` is asked at every send and knows best what is worth a byte. The fluids say what is
  new or at rest at once, and what goes on moving within 64 KB a second.
- **Client**: what no plugin takes in yet, because the level just loaded, waits, the newest of each key.
- **Log or state**: a log for what must be heard in full and in order, a state for what is only ever now.

**The gates**: `net/states.rs`, the fluids' `online.rs`, and `plugins/installed/tests/fluids_online.rs`: a dam breaks on a
server with two players, one of whom joins during the flood.

**Not built**: zones, as with logs, and telling a player only of what is near.
