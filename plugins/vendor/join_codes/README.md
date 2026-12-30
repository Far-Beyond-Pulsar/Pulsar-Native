# Join Codes (`pulsar.join_codes`)

A [session service](../../../docs/public/docs/engine-dev/multiplayer/multiplayer-game.md#session-services) for games that no
store brings together. The host gets a code such as `7KQ2-M9XD`, and players in other homes give it to **Join Game** in place
of an address. A game on Steam or another store uses that store's plugin instead.

Turn it on by running the relay below and entering its address in Project Settings, **Join Codes**, **Relay Server**, or in the
variable `PULSAR_JOIN_RELAY`. While both are empty the plugin does nothing and calls nobody.

| Folder | What |
|---|---|
| `src/` | the root crate: the service that the engine calls, and the setting |
| `net/` | `join_codes`: the protocol, the part of both ends and the relay's, without threads or a clock of its own |
| `server/` | `join_relay`: the relay as a program |

## The relay

```
cargo run --release -p join_relay -- --bind 0.0.0.0:7000
```

It needs one open UDP port and no database, certificate or secret. `--help` lists its limits. What it does is written to its log
once a minute, when that changed.

- Codes are kept in memory. A relay that starts again gives each host the same code as before, within seconds.
- Run **one** for each address. Several behind one address don't know each other's codes.
- It must see players' own addresses, because it tells the two ends where the other is. Behind a Kubernetes load balancer that
  takes `externalTrafficPolicy: Local`. Without it every game goes through the relay.

A game's datagrams are sealed between its players, so an honest relay can't read them. One that lies could take the host's part
in a game without a password, and try out guesses of a short one. A long password prevents both. Who joins with a code learns the
host's internet address, as with any game that players host.
