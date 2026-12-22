# Load-testing a game's multiplayer server

`tools/net_bots` connects headless players to a headless server and reports how long the server's ticks take, how
much it sends and how much memory it holds. It needs no GPU and no window.

```
just net-bots                                    50, 100 and 250 players, 1,000 moving objects, 5% loss
just net-bots --bots 100 --objects 10000         another load
just net-bots --moving 10                        one object in ten moves
just net-bots --bots 8 --seconds 5 --check       exit 1 if a player was lost or ended with a wrong object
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
- At the end everything stands still and each player's objects are compared with the server's: missing, misplaced
  (more than the position step off) and extra ones are counted.

The same bots run in `pulsar_game/tests/integration/net_bots.rs`, which checks the outcome and no timing.

`ServerStats` (`TickLoop::server_stats`) is where the numbers come from: `receive`, `capture` (each changed object
into each player's session), `interest`, `state` (building, sealing and sending datagrams) and `reliable`.

## Baseline (2026-12-22, main 4dd7ef40)

A 4-core cloud machine shared by the server (one thread) and the players (two threads). 5% loss and 40 to 50 ms
each way, about 100 objects in sight, 10 respawns and 1 rejoin a second, 30 Hz asked for.

| Players | Objects | Moving | Tick, ms | 99% of ticks, ms | Of which capture, ms | Sends per second | kB/s per player | Memory, MB |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 50 | 1,000 | all | 21.3 | 31.3 | 18.4 | 30.0 | 24.5 | 61 |
| 100 | 1,000 | 10% | 6.7 | 12.7 | 4.9 | 30.1 | 6.1 | 74 |
| 100 | 1,000 | all | 39.2 | 68.9 | 35.2 | 24.0 | 18.9 | 79 |
| 250 | 1,000 | all | 136.7 | 155.4 | 115.7 | 7.3 | 8.3 | 163 |
| 50 | 10,000 | all | 233.5 | 246.6 | 213.8 | 4.3 | 4.9 | 163 |
| 100 | 10,000 | all | 507.5 | 696.1 | 485.3 | 1.9 | 2.7 | 260 |
| 250 | 10,000 | all | 1,161.4 | 1,312.7 | 1,093.7 | 0.9 | 3.6 | 554 |

"Tick" is the median and "capture" the mean. An empty server holds 39 MB with 1,000 objects and 61 MB with 10,000.

- **It is correct.** In every case each connected player ended with exactly the server's objects.
- **It is not fast enough past about 50 players** with 1,000 moving objects: a tick has 33 ms at 30 Hz.
- **Capture is most of the tick**: 84 to 94% of an average tick when everything moves. It copies every changed
  object into every player's session, in sight or not, so it grows with players times objects.
- At 250 players and 10,000 objects connections break (116) and joins go unanswered for 10 s (199).
- Bytes per player fall as load grows only because the server sends less often.

Two sets of runs on that machine differed by up to 13% at 50 and 100 players with 1,000 objects, and by up to 36%
in the heavier cases. Compare a change with a baseline taken on the same machine on the same day.

## What it leaves out

- Players send where they look from and nothing else: the server takes no gameplay input yet.
- No physics, scripts or animation run on the server. This is the cost of the network session alone.
- Loss is independent per datagram, not in bursts, and order is kept.
- Loopback has no bandwidth limit, and the players share the machine with the server.
