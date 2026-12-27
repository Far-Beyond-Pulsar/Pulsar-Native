# ui_flamegraph: the profiler

The editor's one profiler (Tools menu and status bar, "Profiler"). It records
this editor or another process (a running game, another editor) and views
recordings of any size.

How it works, the file format, the data sources and the budgets are in
[`docs/public/docs/engine-dev/editor/profiler.md`](../../../docs/public/docs/engine-dev/editor/profiler.md).

## Modules

| Module | What |
|---|---|
| `recorder`, `collector` | The one running recording: a thread streams events and records into a `.pprec` file as they arrive |
| `library` | A project's recordings (`.pprec`, and the earlier `.db`, converted once) |
| `window` | Start screen, record screen, opening, export |
| `view` | The session screen: `strip` (frames and memory), `timeline` (lanes, counters, sync arrows), `panels` (Frame/Span/Memory), `tables` (analysis tabs), `queries` (background work), `layout`, `time`, `style` |
| `mcp`, `profile_db` | The `profile_*` MCP tools; their SQL runs over both recording forms |
| `export` | CSV statistics and Chrome trace, streamed |

## Tests

```powershell
cargo test --release -p ui_flamegraph
```

Build all targets first with the same selection, so the implementation DLLs
match (see `docs/public/docs/engine-dev/building/build-lessons.md`). The recording store's own tests and
benchmark are in `crates/external/pulsar-profiling/crates/profiling_store`.
