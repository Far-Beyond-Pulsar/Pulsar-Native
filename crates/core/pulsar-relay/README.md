# pulsar-relay

The server through which people who can't reach each other directly edit one project together. It finds the others in a session,
carries the session's messages between them (`CollabFrame`, project files), helps two machines connect directly, and delivers
notifications. What a session is: [`docs/public/docs/engine-dev/multiplayer/project-sessions.md`](../../../docs/public/docs/engine-dev/multiplayer/project-sessions.md).

It is a program of its own and knows nothing of the editor. Games don't use it: what helps their players find each other is a plugin's, such as
[`plugins/vendor/relay`](../../../plugins/vendor/relay).

| Port | What |
|---|---|
| 8080 (HTTP) | sessions, health, metrics, notifications, and the WebSocket at `/ws` or `/v1/signaling` that carries a session |
| 8443 (UDP) | QUIC relay for two machines that can't connect directly |

## Run it

```bash
cargo run --release -p pulsar-relay            # the defaults above, nothing kept on disk
cargo run --release -p pulsar-relay -- --help  # every option
```

Each option is a flag, an environment variable or a key of the JSON or TOML file named by `--config` (`src/config.rs`):

| Variable | What | Default |
|---|---|---|
| `PULSAR_HTTP_BIND`, `PULSAR_QUIC_BIND` | addresses | ports above, every interface |
| `PULSAR_JWT_SECRET` | signs the sign-in for notifications, for an hour. Set your own (`openssl rand -base64 32`) so that people stay signed in when the relay restarts; several relays behind one address need the same | made at start |
| `PULSAR_TLS_CERT`, `PULSAR_TLS_KEY` | certificate for QUIC, both or neither; without one it makes its own, for development only | none |
| `PULSAR_SERVER_ED25519_KEY` | the server's identity, 32 bytes in hex | made at start |
| `PULSAR_DATABASE_URL` | PostgreSQL, to keep sessions (`schema.sql`) | none: sessions are in memory |
| `PULSAR_STORAGE_DIR` | folder for snapshots | none |
| `PULSAR_LOG_LEVEL`, `PULSAR_OTLP_ENDPOINT` | logging; an OpenTelemetry collector (OTLP over gRPC) that gets a span for each connection, with its session id and no tokens or addresses | `info`, none |

## HTTP

| Route | What |
|---|---|
| `GET /health` | health: the database (asked every 30 seconds), the dates of the TLS certificate (degraded in its last 14 days), and the load |
| `GET /health/liveness`, `/health/readiness` | whether the server runs, and whether it can take more clients (its load only) |
| `GET /metrics`, `/metrics/json` | metrics (`src/metrics.rs` names them) |
| `POST /v1/sessions`, `/v1/sessions/{id}/join`, `/v1/sessions/{id}/close`; `GET /v1/sessions/{id}` | sessions |
| `POST /api/v1/auth/github` | sign in with GitHub, for notifications |
| `GET /api/v1/notifications`, `GET .../ws` | read your own notifications |
| `POST /api/v1/notifications/relay` | send somebody a notification, as the person who is signed in |
| `POST /api/v1/notifications`, `GET .../sent/{id}` | between two relays: a notification waits here, and fetching it |
| `GET /api/v1/users/{username}/online` | whether somebody is online |

## Security

Anybody may create a session, so one address may create ten at once and then ten a minute, and the relay keeps at most
`max_sessions` (10,000). Beyond that it answers 429 or 503. Behind a proxy, it takes the address from the last entry of
`X-Forwarded-For`, and only from a proxy in a private network.

People send notifications through their own home server, where they sign in. It tells the other person's relay only an
id, and that relay fetches the notification from it over HTTPS. So `from_home_server` of a notification is always the
server that vouches for the sender, and the editor compares it with the home servers in the sender's friends list. A
relay needs a public `https://` address for this. Relays from before this change do not exchange notifications with
newer ones.

The editors encrypt a session from one person to the other with keys made with the help of its join token
(`crates/editor/project_session/src/link.rs`). The relay creates that token, so **the relay must be trusted**: a
dishonest or broken-into relay could put itself between the two and read and change everything they send. The
encryption does protect a session from others who only see the traffic. The relay also sees who is in which session,
when, and how much they send.

## Deploy

`Dockerfile` and `kubernetes/` (set the secrets in `deployment.yaml`). Open UDP 8443 as well as the HTTP port.
