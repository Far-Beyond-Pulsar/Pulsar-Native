# pulsar-relay

The server through which people who can't reach each other directly edit one project together. It finds the others in a session,
carries the session's messages between them (`CollabFrame`, project files), helps two machines connect directly, and delivers
notifications. It also gives games their join codes, so that players in different homes can play together. What an editing session is: [`docs/public/docs/engine-dev/multiplayer/project-sessions.md`](../../../docs/public/docs/engine-dev/multiplayer/project-sessions.md).

It is a program of its own and knows nothing of the editor or of a game.

| Port | What |
|---|---|
| 8080 (HTTP) | sessions, health, metrics, notifications, and the WebSocket at `/ws` or `/v1/signaling` that carries a session |
| 8443 (UDP) | QUIC relay for two machines that can't connect directly |
| 7000 (UDP) | join codes for games: finds the host of a code, connects both ends directly or carries their game |

## Run it

```bash
cargo run --release -p pulsar-relay            # the defaults above, nothing kept on disk
cargo run --release -p pulsar-relay -- --help  # every option
```

Each option is a flag, an environment variable or a key of the JSON or TOML file named by `--config` (`src/config.rs`):

| Variable | What | Default |
|---|---|---|
| `PULSAR_HTTP_BIND`, `PULSAR_QUIC_BIND`, `PULSAR_UDP_BIND` | addresses | ports above, every interface |
| `PULSAR_JWT_SECRET` | signs session tokens. **Set your own on a server** | a public placeholder |
| `PULSAR_TLS_CERT`, `PULSAR_TLS_KEY` | certificate; without one it makes its own, for development only | none |
| `PULSAR_SERVER_ED25519_KEY` | the server's identity, 32 bytes in hex | made at start |
| `PULSAR_DATABASE_URL` | PostgreSQL, to keep sessions (`schema.sql`) | none: sessions are in memory |
| `PULSAR_STORAGE_DIR` | folder for snapshots | none |
| `PULSAR_LOG_LEVEL`, `PULSAR_OTLP_ENDPOINT` | logging, OpenTelemetry | `info`, none |

## HTTP

| Route | What |
|---|---|
| `GET /health`, `/health/liveness`, `/health/readiness` | health |
| `GET /metrics`, `/metrics/json` | metrics (`src/metrics.rs` names them) |
| `POST /v1/sessions`, `/v1/sessions/{id}/join`, `/v1/sessions/{id}/close`; `GET /v1/sessions/{id}` | sessions |
| `POST /api/v1/auth/github` | sign in with GitHub, for notifications |
| `GET`, `POST /api/v1/notifications`; `POST .../relay`; `GET .../ws` | notifications |
| `GET /api/v1/users/{username}/online` | whether somebody is online |

## Games

A game whose project names this server under Project Settings, Multiplayer, Relay Server gets a join code when it hosts
([how players use it](../../../docs/public/docs/engine-dev/multiplayer/multiplayer-game.md)). Only port 7000 is needed for
that. The protocol is `pulsar_net::relay`, and `src/games.rs` is the program around it.

- Codes are kept in memory. A server that starts again gives each host the same code as before, within seconds.
- Run **one** server for each address. Several behind one address don't know each other's codes, so `kubernetes/`, which
  starts three, needs one replica for games.
- It must see players' own addresses, because it tells the two ends where the other is. Behind a Kubernetes load balancer that
  takes `externalTrafficPolicy: Local`. Without it every game goes through the relay.
- `max_sessions` limits the games, and `relay_bandwidth_limit` the bytes a second of each game that goes through the relay.

## Security

A game's datagrams are sealed between its players, so an honest relay can't read them. One that lies could take the host's part
in a game without a password, and try out guesses of a short one. A long password prevents both. Who joins with a code learns the host's
internet address, as with any game that players host.

The editors encrypt a session from one person to the other with a key made from its password (`crates/editor/project_session/src/link.rs`),
so the relay carries what it can't read. It does see who is in which session, when, and how much they send.

## Deploy

`Dockerfile` and `kubernetes/` (set the secrets in `deployment.yaml`). Open UDP 8443 and 7000 as well as the HTTP port.
