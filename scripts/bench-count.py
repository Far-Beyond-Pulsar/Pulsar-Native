#!/usr/bin/env python3
"""Count the instructions that the script VM's and Graphy's benchmarks execute (Linux, needs valgrind).

Time on a shared machine varies too much to compare, so this counts instructions under callgrind instead.
The file that --save writes also says what was counted and with what, under "environment".

    python3 scripts/bench-count.py --save before.json       # on the old commit
    python3 scripts/bench-count.py --compare before.json    # on the new one
"""

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target").resolve()
GRAPHY = ROOT / "crates" / "third-party" / "graphy"

VM_BUILD = [
    "--locked", "-p", "pulsar_script_vm", "-p", "profiling_impl", "-p", "scenedb_impl",
    "-p", "pulsar_workspace_hack", "--features", "scenedb_impl/gpu",
]
# The names in crates/core/pulsar_script_vm/benches/vm.rs, each with its loop count.
VM_CASES = {
    "empty loop": 1000,
    "arithmetic (3 adds)": 1000,
    "wide arithmetic": 10,
    "variable load/store": 1000,
    "call (leaf, 1 arg)": 1000,
    "call (empty leaf)": 1000,
    "call depth 200": 1000,
    "native call (no args)": 1000,
    "list push": 1000,
    "fibonacci recursive": 1000,  # the count is ignored: it always computes fib(31)
}


def environment():
    """The revision, target, settings and tools that the counts belong to."""
    spec = importlib.util.spec_from_file_location("run_info", ROOT / ".github" / "scripts" / "run_info.py")
    run_info = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(run_info)
    record = run_info.run_info(sys.argv, os.environ)
    record["harness"] = {name: value for name, value in record["harness"].items() if name != "nextest"}
    record["harness"]["valgrind"] = run_info.output(["valgrind", "--version"])
    return record


def run(command, **options):
    print("+", " ".join(map(str, command)), file=sys.stderr, flush=True)
    return subprocess.run(command, check=True, text=True, **options)


def build(bench, arguments, cwd, env):
    """Builds one benchmark and returns the path of its executable."""
    command = ["cargo", "bench", "--no-run", "--message-format=json", "--bench", bench, *arguments]
    out = run(command, cwd=cwd, env=env, stdout=subprocess.PIPE).stdout
    for line in out.splitlines():
        message = json.loads(line)
        if message.get("target", {}).get("name") == bench and message.get("executable"):
            return message["executable"]
    sys.exit(f"cargo built no executable for the benchmark {bench}")


def count(executable, arguments, env, collect=()):
    """Runs the executable under callgrind. Returns its instruction count and its output."""
    command = ["valgrind", "--tool=callgrind", f"--callgrind-out-file={os.devnull}", *collect, executable, *arguments]
    done = run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    # A benchmark library may start helper processes, which report too: the benchmark is the largest.
    totals = [int(n) for n in re.findall(r"Collected : (\d+)", done.stderr)]
    if not totals or max(totals) == 0:
        sys.exit(f"callgrind counted nothing for {arguments}:\n{done.stderr[-2000:]}")
    return max(totals), done.stdout


def measure():
    sysroot = run(["rustc", "--print", "target-libdir"], cwd=ROOT, stdout=subprocess.PIPE).stdout.strip()
    release = TARGET / "release"
    env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
    env["LD_LIBRARY_PATH"] = os.pathsep.join([sysroot, str(release), str(release / "deps")])
    results = {}

    # The implementation libraries first: `cargo bench` alone does not build them.
    run(["cargo", "build", "--release", "--lib", *VM_BUILD], cwd=ROOT, env=env)
    vm = build("vm", VM_BUILD, ROOT, env)
    # Only the interpreter's own run is counted, not the start of the program and the linking of the cases.
    collect = ["--collect-atstart=no", "--toggle-collect=*interp::Vm>::call"]
    for case, iterations in VM_CASES.items():
        total, out = count(vm, [case, "--quick", f"--iterations={iterations}"], env, collect)
        if not any(line.startswith(case) for line in out.splitlines()):
            sys.exit(f"the script VM benchmark has no case named {case!r}: update VM_CASES")
        results[f"vm: {case}"] = total

    # Graphy is a workspace of its own. Its link-time optimisation does not work with the shared `std` that
    # this repository's Cargo settings ask for.
    graphy_env = dict(env, CARGO_TARGET_DIR=str(TARGET / "graphy-bench"),
                      CARGO_PROFILE_BENCH_LTO="false", CARGO_PROFILE_RELEASE_LTO="false")
    graphy = build("graph_benchmarks", ["--locked"], GRAPHY, graphy_env)
    listed = run([graphy, "--list"], env=env, stdout=subprocess.PIPE).stdout
    groups = sorted({line.split("/")[0].removesuffix(": benchmark") for line in listed.splitlines()
                     if line.endswith(": benchmark")})
    if not groups:
        sys.exit("Graphy's benchmark lists no cases")
    for group in groups:
        # `--test` makes criterion run each case once.
        results[f"graphy: {group}"], _ = count(graphy, ["--test", f"^{group}(/|$)"], env)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--save", type=Path, help="write the counts to this file")
    parser.add_argument("--compare", type=Path, help="compare with counts written by --save")
    parser.add_argument("--threshold", type=float, default=3.0,
                        help="fail when a count grows by more than this percentage (default: 3)")
    options = parser.parse_args()
    before = json.loads(options.compare.read_text()) if options.compare else {}
    results = measure()
    if options.save:
        saved = {**results, "environment": environment()}
        options.save.write_text(json.dumps(saved, indent=2) + "\n")

    slower = []
    print("| Benchmark | Instructions | Change |\n|---|---:|---:|")
    for name, total in results.items():
        change = ""
        if name in before:
            percent = (total / before[name] - 1) * 100
            change = f"{percent:+.1f}%"
            if percent > options.threshold:
                slower.append(name)
        print(f"| {name} | {total:,} | {change} |")
    if slower:
        sys.exit(f"more than {options.threshold}% more instructions: {', '.join(slower)}")


if __name__ == "__main__":
    main()
