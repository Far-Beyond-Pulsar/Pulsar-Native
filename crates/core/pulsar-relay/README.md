# pulsar-relay

The server through which people who can't reach each other directly edit one project together. It finds the others in a session,
carries the session's messages between them (`CollabFrame`, project files), helps two machines connect directly, and delivers
notifications. What a session is: [`docs/public/docs/engine-dev/multiplayer/project-sessions.md`](../../../docs/public/docs/engine-dev/multiplayer/project-sessions.md).

It is a program of its own and knows nothing of the editor. Games don't use it yet.

| Port | What |
|---|---|
| 8080 (HTTP) | sessions, health, metrics, notifications, and the WebSocket at `/ws` or `/v1/signaling` that carries a session |
| 8443 (UDP) | QUIC relay for two machines that can't connect directly |
| 7000 (UDP) | hole punching |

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

## Security

The editors encrypt a session from one person to the other with a key made from its password (`crates/editor/project_session/src/link.rs`),
so the relay carries what it can't read. It does see who is in which session, when, and how much they send.

## Deploy

`Dockerfile` and `kubernetes/` (set the secrets in `deployment.yaml`). Open UDP 8443 and 7000 as well as the HTTP port. If hole
punching fails between two people, the session still works through the relay.
