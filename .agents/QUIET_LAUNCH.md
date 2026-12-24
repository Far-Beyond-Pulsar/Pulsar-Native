# Quiet launch — scripted runs that stay out of the way

There is no headless editor, deliberately: the editor is the runtime. A
scripted run (an MCP check, an automated test on a dev machine) therefore
starts the real windowed editor. The two environment variables below keep its
windows away from whoever is at the machine (#2355). Both are read once per
process (`OnceLock`) in wgpui, so they must be set before the editor starts.

## The switches

| Variable | Effect |
|---|---|
| `PULSAR_BACKGROUND_WINDOWS=1` | Every window opens at its normal place on the desktop but behind every other window, never activated. The window is created hidden, sent to the bottom of the Z order (`SetWindowPos(HWND_BOTTOM, SWP_NOACTIVATE)`), then shown; winit's first show of a window created inactive is `SW_SHOWNOACTIVATE`, so it never comes in front. The user can still bring the run up from the taskbar to watch it. |
| `PULSAR_OFFSCREEN_WINDOWS=1` | Every window opens far off the desktop (x = -20000), never activated. |

With either switch on the app itself never focuses, activates, raises,
maximizes or moves its windows: `CrossPlatform::activate` (the `cx.activate`
at startup), `CrossWindow::activate`, `zoom` and `set_position`, and the
focus request at window open are all skipped
(`crates/ui/wgpui/src/platform/cross/platform.rs` and `window.rs`, the
`quiet_windows` gate).

Screenshots still render: the windows are real and keep drawing (off-screen
or behind), so `PrintWindow` and the screenshot tools work.

## Scope

- Every window of the process goes through the same open path, so pop-outs,
  dialogs and the loading screen are covered too.
- The switches live in wgpui, so they apply to any process built on it —
  including a game started by Build & Run, which inherits the editor's
  environment.
- Sending a window to the back is Windows-only; elsewhere background mode
  only skips activation and focus, and off-screen mode still places the
  window at x = -20000.

## Companion flags for scripted runs

- `--skip-compatibility-notice` (or `PULSAR_SKIP_COMPATIBILITY_NOTICE=1`):
  log the startup compatibility notice instead of showing it
  (`crates/core/engine/src/args.rs`).
- `--level <path>` (absolute or relative to the project): open this level
  instead of the project's `scene/default.level`.
- `PULSAR_MCP=1` / `PULSAR_MCP_PORT`: turn the MCP server on for one session
  (.agents/MCP.md).

## Verified

- Used for every scripted editor and game run on the reporting machine since
  2026-12-17 (WGPUI PR #297): windows open behind the user's, never take
  focus, and screenshots and `PrintWindow` still render them. Off-screen mode
  worked in two runs.
- Linux and macOS: no code path beyond skipping focus and activation
  (unverified there).