# Load-testing a game's multiplayer server

`tools/net_bots` connects headless players to a headless server and reports how long the server's ticks take, how
much it sends and how much memory it holds. It needs no GPU and no window, and since 2026-12-23 it links no renderer,
like a dedicated server.

```
just net-bots                                    50, 100 and 250 players, 1,000 moving objects, 5% loss
just net-bots --bots 100 --objects 10000         another load
just net-bots --moving 10                        one object in ten moves
just net-bots --bots 1000 --objects 10000 --player-threads 3   a full server
just net-bots --link-kb 10                       players on slow links, 10 kB/s each
just net-bots --flood 50000                      50,000 fake joins a second meanwhile
just net-bots --zones 4                          the world on four servers behind a gateway
just net-bots --servers 6 --kill-every 20 --day 240   zones that split and join, a server killed every 20 s
just net-bots --bots 8 --seconds 5 --check       exit 1 if a player was lost or ended with a wrong object
just net-bots --npcs --bots 250 --objects 10000 --in-sight 700   the objects are NPCs that think
just net-bots --npcs --objects 10000 --in-sight 700 --zones 4    the same NPCs on four servers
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
  delays datagrams both ways and keeps their order. With `--link-kb` it also has a narrowest part with a queue of
  0.4 s, like a home router.
- `--flood` is a third process (Linux and Windows: it uses the addresses 127.0.1.1 to 127.0.1.8). A third of its joins
  are first hellos, a third have a cookie nobody gave, and a third bring their cookie back and go no further.
- With `--npcs` the objects are NPCs of the `pulsar.npcs` plugin with its own behaviors, in a town of houses with a navmesh: one in four
  is a guard that walks its round, the others wander, and each player has somebody in the world whom guards see and chase.
- With `--zones` the world is on that many servers (`MULTIPLAYER_GAME.md`, "One world on several servers"), each a process with a store
  of its own, and the players join a gateway in another one. Objects walk from zone to zone all the time. At the end
  every object must be in exactly one zone, too.
- With `--servers` a director splits and joins the zones (section 24 there), on that many servers with the command line of
  real ones. `--gateways` shares the players out, `--rules` are the director's as JSON, `--kill-every` kills a server that
  has a zone and starts another (and the director with every fifth), and with `--day` everyone is drawn to one corner of
  the world and then to the one across. The report says how many zones there were and how long one had no server.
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

With SceneDB's cells (2026-12-24, `MULTIPLAYER_GAME.md`, "Replication for many players"), which send the bytes that changed and not
packed bits. Before and after ran one after the other on the same machine, 10 to 12 s each:

| Players | Objects | Capture, ms: before | after | Send, ms: before | after | 99% of sends, ms: before | after | kB/s per player: before | after |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100 | 1,000 | 0.49 | 0.41 | 1.9 | 1.9 | 2.5 | 3.3 | 12.4 | 15.2 |
| 500 | 10,000 | 4.42 | 3.60 | 9.4 | 8.5 | 19.0 | 16.4 | 13.8 | 16.9 |
| 1,000 | 10,000 | 5.78 | 4.96 | 20.5 | 19.5 | 43.2 | 40.9 | 13.7 | 16.6 |
| 500, 760 in sight | 1,000 | 0.46 | 0.37 | 11.0 | 9.2 | 19.8 | 20.3 | 39.0 | 45.6 |
| 50, links of 10 kB/s | 1,000 | 0.58 | 0.45 | 1.6 | 1.6 | 3.8 | 2.2 | 7.2 | 7.4 |

Capture takes about a sixth less, a send up to a sixth less, and there is about a fifth more traffic where the link has
room for it. It was one run each, with the players on the same cores, so small differences say nothing. Every player
ended with exactly the server's objects in all of them.

Before there were segments every changed object was copied into every player's session. The same cases then, on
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
objects are sent less often (`MULTIPLAYER_GAME.md`, "Replication for many players"), which is part of why fewer bytes are needed.

Runs in the lighter cases differ by about 10%, in the heavier ones by more. Compare a change with a run on the same
machine on the same day.

### NPCs (2026-12-23)

`--npcs --objects 10000 --in-sight 700`, everything else as above, players at the lowest priority on the same 4 cores:

| Players | Tick, ms | 99% of ticks, ms | Of which NPCs, ms | Capture, ms | Send, ms | Sends per second | kB/s per player | Memory, MB | Cores |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100 | 17.2 | 25.7 | 13.8 | 3.5 | 3.4 | 30.0 | 33.5 | 211 | 1.06 |
| 250 | 22.8 | 32.5 | 18.5 | 4.0 | 8.9 | 29.9 | 50.0 | 227 | 1.45 |
| 250, before "Many NPCs on a server" (`NPCS.md`) | 54.5 | 72.5 | not kept | not kept | not kept | 18 | not kept | not kept | not kept |

A tick has 33.3 ms. With 250 players in this world nearly every NPC is near one of them, so this is a crowded case. All players
joined, none was lost and each ended with exactly the server's objects.

On several servers (2026-12-24), 100 players and 10,000 NPCs, one server and four zones one after the other on the same machine:

| Servers | NPCs on each | Tick, ms | 99% of ticks, ms | Send, ms | 99% of sends, ms | Sends per second | kB/s per player | Memory of each, MB | Cores for each |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| one | 10,000 | 23.4 | 36.3 | 4.5 | 15.8 | 30 | 35.4 | 225 | 1.49 |
| 4 zones | 2,491 to 2,569 | 16.0 to 16.5 | 33 to 35 | | | 30 | | 350 | 0.50 to 0.53 |
| and their gateway | | | | 5.1 | 24.5 | 31 | 46.1 | 90 | 0.36 |

59 NPCs walked from zone to zone, what they know and are doing with them, and every player ended with exactly the right
ones. The four zones, the gateway and the players share four cores, so this says that zones are right and not that they are faster.

Zones that split, on servers that are killed (2026-12-24): 100 players, 5,000 NPCs, a crowd that wanders, a server killed every 15 s:

```
just net-bots --npcs --bots 100 --objects 5000 --in-sight 300 --servers 4 --day 50 --kill-every 15 --seconds 60
  --rules '{"split_above":0.4,"merge_below":0.3,"split_after_s":3,"merge_after_s":5}'
```

| | Navmesh built on the threads of the tick | Read from its file |
|---|---:|---:|
| Splits, servers killed | 2, 3 | 2, 3 |
| Longest without a server, ms | 819 | 1,207 |
| Sent to each player, kB/s | 3.0 | 20.4 |
| 99% of the objects are at most this old, ms | 14,600 | 915 |
| Longest tick of a server, ms | 1,230 | 330 |
| NPCs lost or doubled, of 5,000 | 0 | 0 |
| Wrong at the end | 0 of 44,168 | 0 of 28,298 |

Each server that takes a zone begins with the whole level. On the left it built the level's navmesh first, 30 s of work for a core, on the
threads that each of its ticks waits for. Now a game builds on threads of its own that let others go first
(`editor_task_queue::pools::spawn_background`): one server with 5,000 NPCs and no navmesh yet sends 30 times a second meanwhile, before
3.5 times. And the tool writes the navmesh into the level first, as the editor does before a game is packaged, so servers only read it.
What the one tick of 330 ms does was not looked into; the times a zone has no server at all are longer.

## Slow links and fake joins (2026-12-23)

With the transport of `MULTIPLAYER_GAME.md`, "The transport". The same machine, 5% loss, everything moves.

100 players and 2,000 objects, each player behind a link that is too narrow for them. "Without" is the same build with
the congestion control's lowest rate set so high that it never acts. How old an object is counts from the newest send
any player has seen:

| Link, kB/s | Objects in sight | Sent, kB/s: without | with | Half are at most this old, ms: without | with | 99% are, ms: without | with |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 6 | 100 | 18.0 | 4.6 | 233 | 233 | 3,434 | 1,600 |
| 10 | 100 | 16.1 | 6.8 | 500 | 100 | 2,700 | 800 |
| 20 | 300 | 42.8 | 16.4 | 467 | 100 | 6,634 | 600 |

"Sent" leaves out IP and UDP headers. In every case each player ended with exactly the server's objects.

Fake joins, players on links without a limit:

| Players | Fake joins a second | Send, ms | Of which reading, ms | Half of the rejoins took, ms | Joins unanswered | Lost connections |
|---:|---:|---:|---:|---:|---:|---:|
| 200 | 0 | 3.5 | 1.0 | 364 | 0 | 0 |
| 200 | 60,000 | 7.3 | 5.1 | 366 | 0 | 0 |
| 200 | 200,000 | 15.5 | 13.2 | 366 | 0 | 0 |
| 1,000 | 0 | 17.0 | 4.2 | 413 | 0 | 0 |
| 1,000 | 100,000 | 24.9 | 11.3 | 410 | 0 | 0 |

`net.core.rmem_max` was 4 MB there. With the 208 kB many systems have, a flood fills the socket's buffer while the
server sends, and real datagrams are lost too: raise it on a server.

## One world on four servers (2026-12-23)

10,000 moving objects, everything on the same 4 cores: four zones, the gateway and the players. "Putting together" is
what the gateway's own thread takes to make one send of what the zones say.

| Players | Servers | Putting together, ms | Send, ms | 99% of sends, ms | Sends per second | kB/s per player | Half of the objects are at most this old, ms | 99% are |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 50 | 4 zones, 1 gateway | 6.1 | 2.4 | 5.5 | 30.1 | 13.7 | 33 | 199 |
| 1,000 | 4 zones, 1 gateway | 5.3 | 18.6 | 48.7 | 30.9 | 13.3 | 32 | 291 |
| 1,000 | one server | | 19.5 | 36.7 | 30.0 | 13.8 | 33 | 200 |

- **It is correct.** Every object ended in exactly one zone, and every player with exactly the right objects, while 49 to
  69 objects walked into each zone in 12 s.
- **Players get the same**: as many bytes, and objects as fresh, as from one server.
- A zone with 2,500 moving objects took 6 to 7 ms a tick with 50 players on the machine: a third of it is this tool
  moving them. It is more for each object than in one server without a store, because a zone keeps its world and looks
  for what has to go.
- The gateway's send is that of a single server: about 1,000 players each. More players need more gateways.
- **What it does not show** is that more servers carry more: that needs more than one machine, and was not tried.

The zones' servers tick at the same moments by the clock on the wall (`net/slots.rs`). Before that the gateway got their
news spread over a tick and sent 58 times a second instead of 30, with half as many bytes again. Machines whose clocks
differ by more than about 8 ms get that too, and nothing worse.

## One world with a director, 10,000 players (2026-12-24)

Zones that split and join (`MULTIPLAYER_GAME.md`, "Zones that split and join with the load"), for 15 minutes. A crowd wanders through the world
four times, a server is killed every 15 s and the director with every fifth:

```
just net-bots --bots 10000 --objects 10000 --in-sight 10 --rate 2 --servers 7 --gateways 3 --player-threads 2
  --work 50 --respawns 2 --rejoins 5 --seconds 900 --day 220 --kill-every 15 --check
  --rules '{"split_above":0.4,"merge_below":0.3,"split_after_s":3,"merge_after_s":5}'
```

| | |
|---|---:|
| Splits, joins | 18, 16 |
| Most zones at once | 6 |
| Servers killed, directors killed | 59, 11 |
| Half of the times a zone was without a server were at most | 1.0 s |
| The longest, when the director was killed too | 8.1 s |
| Lost connections, joins nobody answered | 0, 0 |
| Objects lost or doubled, of 10,000 | 0 |
| Wrong at the end, of the 224,141 objects the players had together | 0 |
| Sent to each player | 0.9 kB/s |

Rougher and smaller: 50 players and 2,000 objects of which 200 a second are replaced, 9 servers, one killed every 4 to
8 s. In four runs of 7 minutes 308 servers and 59 directors were killed: nothing lost or doubled, every player right.
An earlier run of this kind found an object that was there twice (`save/tests/across.rs`,
`a_zone_knows_what_stands_across_its_edge`, has what caused it).

**What it does not show.** All of it ran on 4 cores: the director, 7 servers, 3 gateways and 10,000 players. So the
world is sent twice a second and not 30 times, a player has about 10 objects in sight, and half of what they see is up
to 0.45 s old. The players look and have no character. `--work` makes a zone's tick longer by waiting, so that it is
busy for the director and not for the machine. Whether 10,000 players get 30 sends a second is a question for several
machines, and was not tried.

## A player in a browser (2026-12-24)

What one costs the server's network thread next to a desktop player (`MULTIPLAYER_GAME.md`, "Players in a browser"), for a state
of 1,000 bytes. Release build, `cargo test --release -p pulsar_net what_a_page_costs -- --ignored --nocapture`:

| | Desktop | Browser |
|---|---:|---:|
| One send, us | 2.4 | 4.1 |
| One datagram read, us | 0.9 | 3.0 |
| Bytes of the datagram | 1,034 | 1,101 |

It is sealed twice, by us and by QUIC. `net_bots` has no browser players.

## What it leaves out

- Players send where they look from and nothing else: these players give no gameplay input (a real game's do).
- No physics, scripts or animation run on the server. Without `--npcs` this is the cost of the network session alone.
- Loss is independent per datagram, not in bursts, and order is kept.
- The players share the machine with the server.
