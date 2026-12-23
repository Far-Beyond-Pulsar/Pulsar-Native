# Load-testing a game's multiplayer server

`tools/net_bots` connects headless players to a headless server and reports how long the server's ticks take, how
much it sends and how much memory it holds. It needs no GPU and no window, and since 2026-12-23 it links no renderer,
like a dedicated server.

```
just net-bots                                    50, 100 and 250 players, 1,000 moving objects, 5% loss
just net-bots --bots 100 --objects 10000         another load
just net-bots --moving 10                        one object in ten moves
just net-bots --bots 1000 --objects 10000 --player-threads 3   a full server
just net-bots --bots 8 --seconds 5 --check       exit 1 if a player was lost or ended with a wrong object
just net-bots --npcs --bots 250 --objects 10000 --in-sight 700   the objects are NPCs that think
just net-bots --out <folder>                     also write report.md and report.json
```

`--help` lists the rest: loss, latency, jitter, objects in sight, respawns, rejoins, rate, duration.

## What a case is

- The **server** is a process with a `TickLoop::host`, the server a game runs. Objects walk about a square world;
  some are destroyed and replaced each second. The world grows with the number of objects, so a player always has
  about the same number in sight (`--in-sight`).
- The **players** are `pulsar_game::net::Bot`s in a second process: the client's connection (`net::remote`) with no
  game behind it. They join, look from a place that moves, acknowledge, leave and join again.
- Between them is UDP on loopback. Each player's socket is wrapped in `pulsar_net::link_sim`, which loses and
  delays datagrams both ways and keeps their order.
- With `--npcs` the objects are NPCs of the `pulsar.npcs` plugin with its own behaviors, in a town of houses with a navmesh: one in four
  is a guard that walks its round, the others wander, and each player has somebody in the world whom guards see and chase.
- At the end everything stands still and each player's objects are compared with the server's: missing, misplaced
  (more than the position step off) and extra ones are counted. A player gets whole cells, so up to two cell sizes
  past the margin are not extra.

The same bots run in `pulsar_game/tests/integration/net_bots.rs`, which checks the outcome and no timing.

`ServerStats` (`TickLoop::server_stats`) is where the numbers come from. `capture` (finding what changed and
publishing it) is in the game's tick. The rest is the network thread's, for one send: `receive`, `interest` (what each
player is due), `encode` (each segment once per baseline), `state` (putting together, sealing and sending datagrams)
and `reliable`.

## Results (2026-12-22)

A 4-core cloud machine shared by the server and the players, who keep up to three of the cores busy. 5% loss and 40 to
50 ms each way, about 100 objects in sight, 10 respawns and 1 rejoin a second, 30 Hz asked for, everything moves.

| Players | Objects | Tick, ms | 99% of ticks, ms | Of which capture, ms | Send, ms | 99% of sends, ms | Sends per second | kB/s per player | Memory, MB | Cores |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 50 | 1,000 | 1.3 | 1.6 | 0.5 | 1.2 | 1.7 | 30.0 | 12.6 | 48 | 0.13 |
| 100 | 1,000 | 1.1 | 1.5 | 0.4 | 1.7 | 2.3 | 30.0 | 12.4 | 48 | 0.15 |
| 250 | 1,000 | 1.2 | 1.5 | 0.5 | 3.4 | 6.3 | 30.0 | 12.4 | 52 | 0.23 |
| 50 | 10,000 | 10.7 | 13.5 | 4.1 | 1.7 | 2.7 | 30.1 | 13.5 | 99 | 0.44 |
| 100 | 10,000 | 8.7 | 12.7 | 3.6 | 2.3 | 3.0 | 30.0 | 13.7 | 100 | 0.43 |
| 250 | 10,000 | 10.6 | 15.1 | 4.2 | 5.0 | 10.1 | 30.0 | 13.7 | 104 | 0.59 |
| 500 | 10,000 | 9.8 | 13.6 | 4.0 | 7.6 | 14.2 | 30.0 | 13.9 | 109 | 0.73 |
| 1,000 | 10,000 | 9.4 | 15.4 | 3.9 | 17.7 | 33.4 | 30.0 | 14.4 | 121 | 1.01 |
| 1,000 | 50,000 | 47.0 | 71.5 | 23.1 | 22.1 | 50.8 | 19.4 | 9.6 | 339 | 1.67 |
| 500, all in one place | 1,000 | 1.2 | 2.4 | 0.5 | 14.2 | 29.7 | 30.0 | 59.0 | 81 | 0.54 |

"Tick" and "send" are medians, "capture" the mean. About half of a tick is this tool moving the objects.

- **It is correct.** In every case all players joined, none was lost, and each ended with exactly the server's objects.
- **The tick does not depend on the number of players**, only on the number of objects.
- 1,000 players and 10,000 moving objects hold 30 Hz here, with one core's worth of work. The time of a send is
  measured while the players compete for the same cores; it was not measured on a machine of the server's own.
- 50,000 moving objects do not hold 30 Hz: half of that tick is moving them, half is capture, which runs on one thread.

The server without the renderer (2026-12-23), 10,000 moving objects, players on 3 threads. Everything, the players too,
ran slower in that cloud session than for the table above, so only the memory can be compared with it:

| Players | Tick, ms | 99% of ticks, ms | Send, ms | 99% of sends, ms | Sends per second | kB/s per player | Memory, MB | Cores |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100 | 14.3 | 18.6 | 3.5 | 6.9 | 30.0 | 13.8 | 81 | 0.65 |
| 250 | 14.0 | 19.8 | 7.8 | 12.4 | 30.0 | 13.8 | 86 | 0.77 |
| 1,000 | 14.2 | 27.2 | 22.7 | 47.9 | 30.0 | 14.8 | 105 | 1.29 |

About 16 to 19 MB less than with the renderer linked.

Before `pulsar_state_sync::cells` every changed object was copied into every player's session. The same cases then, on
the same machine and day (main 4dd7ef40):

| Players | Objects | Tick, ms | Sends per second | kB/s per player | Memory, MB |
|---:|---:|---:|---:|---:|---:|
| 50 | 1,000 | 21.3 | 30.0 | 24.5 | 61 |
| 100 | 1,000 | 39.2 | 24.0 | 18.9 | 79 |
| 250 | 1,000 | 136.7 | 7.3 | 8.3 | 163 |
| 50 | 10,000 | 233.5 | 4.3 | 4.9 | 163 |
| 100 | 10,000 | 507.5 | 1.9 | 2.7 | 260 |
| 250 | 10,000 | 1,161.4 | 0.9 | 3.6 | 554 |

In the last one 116 connections broke. That server sent each object in sight as often as the budget let it; now far
objects are sent less often (`MULTIPLAYER_GAME_PLAN.md`, section 14), which is part of why fewer bytes are needed.

Runs in the lighter cases differ by about 10%, in the heavier ones by more. Compare a change with a run on the same
machine on the same day.

### NPCs (2026-12-23)

`--npcs --objects 10000 --in-sight 700`, everything else as above, players at the lowest priority on the same 4 cores:

| Players | Tick, ms | 99% of ticks, ms | Of which NPCs, ms | Capture, ms | Send, ms | Sends per second | kB/s per player | Memory, MB | Cores |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100 | 17.2 | 25.7 | 13.8 | 3.5 | 3.4 | 30.0 | 33.5 | 211 | 1.06 |
| 250 | 22.8 | 32.5 | 18.5 | 4.0 | 8.9 | 29.9 | 50.0 | 227 | 1.45 |
| 250, before "Many NPCs on a server" (`NPCS_PLAN.md`) | 54.5 | 72.5 | not kept | not kept | not kept | 18 | not kept | not kept | not kept |

A tick has 33.3 ms. With 250 players in this world nearly every NPC is near one of them, so this is a crowded case. All players
joined, none was lost and each ended with exactly the server's objects.

## What it leaves out

- Players send where they look from and nothing else: the server takes no gameplay input yet.
- No physics, scripts or animation run on the server. Without `--npcs` this is the cost of the network session alone.
- Loss is independent per datagram, not in bursts, and order is kept.
- Loopback has no bandwidth limit, and the players share the machine with the server.
