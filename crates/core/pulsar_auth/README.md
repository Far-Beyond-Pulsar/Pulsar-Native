# pulsar_auth

GitHub sign-in for the editor, and the signed-in person's profile.

- Owns: the GitHub device flow, reading the person's profile, and keeping the access token (the system's keyring, or a plain file where there is none) and the cached profile between starts.
- Entry points: `restore_session_from_storage`, `start_device_flow`, `wait_for_device_flow_token`, `fetch_profile`, `sign_out`.
- Used for: friends and editing a project together (name and picture).
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: any UI crate, `engine_state`, or the friends and relay crates; they depend on it.
