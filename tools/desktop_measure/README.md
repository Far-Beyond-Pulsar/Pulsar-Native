# Measuring on a shared Windows PC

Scripts that let several people and agents build, test and time the engine on one PC without disturbing each
other. They were written for one machine and name its folder, `D:/pulsar-builds`, in many places.

- `queue/`: who may build and who may use the graphics card. `build.sh`, `gpu.sh` and `timing.sh` each take a
  short name and a command, wait for their turn and run it. `timing.sh` also waits until nobody uses the PC and
  holds builds back. `slot.sh` hands out checkouts, `keep.sh` sets built programs aside, and `home.sh` gives each
  program its own settings and logs.
- `tools/`: `alone.ps1` says whether somebody uses the PC, `memlog.ps1` records memory, `pngx.py` and `sheet.py`
  read and lay out pictures with Python's standard library alone, `levelcheck.py` and `sunday.py` check and set
  the test levels.
- `jobs/`: the measurements themselves, one folder each. `editor-fps/drive.py` drives a running editor through its
  MCP server. `baseline/bench.sh` runs `plugins/installed/tests/baseline_bench.rs`. The others name the commits they
  compared, so they record how a number was made and need new commits to be of use again.
  `vg-slower` belongs to the virtual geometry work, `fluids-sea` and `fluids-pond` to the fluids, `packages-grids` to
  packages and moving grids, `blog-pictures` to the blog, and `gpufixes` to the graphics card fixes; `gpufixes/slot-edits`
  and `gpufixes/bake` hold local edits as patches.

Always compare two versions in turns (A, B, B, A) on the same PC.
