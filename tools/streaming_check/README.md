# Streaming check (test only, never on main)

1. Build: `cargo build --release -p installed_plugins -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --lib --example streaming_check`
2. Put `release/examples/streaming_check.exe`, every `release/*.dll` and the toolchain's `std-*.dll` in one folder (EXE).
3. `python make_levels.py <checkout> <WORK>/projects` (standard library only; makes b_off, b_on, a22_on)
4. `python run.py <EXE> <WORK> b_off timing off1`, then `b_on timing on1`, `b_off timing off2`, `b_on timing on2`
   (alternating; the first of each packs the level first and starts with a cold cache).
5. `python run.py <EXE> <WORK> a22_on cathedral cath1`, and again as `cath2`.
6. Only if on is slower than off: `b_off profile prof_off`, `b_on profile prof_on`.
7. `python colours.py <WORK>/out/<run>` for a timing run; look at the pictures of the cathedral runs.

Pass: while moving, on is no slower than off in median and p99, within the difference between the two off runs;
the nearest missing cell stays near 256 m; colours right in off and on (both can be wrong together);
no error that the off run does not have; the cathedral whole, with lit stained glass.

`packed/` and `projects/` hold a content key: they stay on the machine.
