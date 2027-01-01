#!/usr/bin/env python3
"""Count and report the GPU tests that passed without doing anything.

A test with no GPU adapter says so and returns, which the test runner counts as
passed. nextest keeps what every test printed in its JUnit file (`.config/nextest.toml`),
and this reads it back. `scripts/run-tests.sh` runs it.

    scripts/gpu-skips.py JUNIT_XML [NEXTEST_LIST_JSON]
    scripts/gpu-skips.py --self-test

With PULSAR_REQUIRE_GPU set (and not 0), a test that skipped for lack of an adapter fails the run.
A test skipped because its adapter lacks a feature is reported and does not fail it.
"""

import json
import os
import re
import sys
import xml.etree.ElementTree as ET

# "No adapter with BC" or "that binds texture arrays" is a feature the machine lacks, not a missing GPU.
NO_ADAPTER = re.compile(
    r"NO_ADAPTER|\bno (?:\w+ )?adapter\b(?! (?:with|that)\b)|\badapter unavailable\b"
    r"|\bno (?:wgpu )?(?:GPU|device)\b(?! (?:mirror|draw|timing|adapter))",
    re.IGNORECASE,
)
SKIP = re.compile(r"\bskip(?:ped|ping)?\b|_SKIPPED", re.IGNORECASE)
MISSING_FEATURE = re.compile(
    r"SKIPPED_|SKIPPED, not verified|adapter|ray.quer|micromap|binding arrays|TEXTURE_COMPRESSION"
    r"|timestamp|software device|64-bit|INDIRECT_FIRST_INSTANCE|\bfxc\b",
    re.IGNORECASE,
)


def classify(output):
    """`("no adapter" | "missing feature", line)` for what a test printed, or None."""
    feature = None
    for line in output.splitlines():
        if not SKIP.search(line):
            continue
        if NO_ADAPTER.search(line):
            return "no adapter", line.strip()
        if feature is None and MISSING_FEATURE.search(line):
            feature = line.strip()
    return ("missing feature", feature) if feature else None


def skipped_tests(junit):
    found = {"no adapter": [], "missing feature": []}
    for suite in ET.parse(junit).getroot().iter("testsuite"):
        for case in suite.iter("testcase"):
            if case.find("failure") is not None or case.find("error") is not None:
                continue
            output = "\n".join(
                case.findtext(tag) or "" for tag in ("system-out", "system-err")
            )
            kind = classify(output)
            if kind:
                found[kind[0]].append((f"{suite.get('name')} {case.get('name')}", kind[1]))
    return found


def left_out(listing):
    """The tests the profile's default filter did not run, by binary."""
    counts = {}
    with open(listing, encoding="utf-8") as file:
        suites = json.load(file).get("rust-suites", {})
    for binary, suite in suites.items():
        for case in suite.get("testcases", {}).values():
            match = case.get("filter-match", {})
            if match.get("status") == "mismatch" and match.get("reason") == "default-filter":
                counts[binary] = counts.get(binary, 0) + 1
    return counts


def report(found, excluded):
    lines = [
        f"GPU tests skipped for lack of an adapter: {len(found['no adapter'])}",
        f"GPU tests skipped for a feature the adapter lacks: {len(found['missing feature'])}",
    ]
    for tests in found.values():
        lines += [f"  SKIPPED {name}: {why}" for name, why in tests]
    if excluded:
        lines.append(f"Tests left out by the profile's filter (not run): {sum(excluded.values())}")
        lines += [f"  NOT RUN {binary}: {count}" for binary, count in sorted(excluded.items())]
    return "\n".join(lines)


def self_test():
    for line in (
        "SKIPPED a_test: no GPU adapter (none)",
        "GPU_VALIDATION_SKIPPED_NO_ADAPTER: the shipped pipelines",
        "no GPU: skipped",
        "skipping: no GPU adapter available",
        "no GPU adapter; skipping",
        "skipped: no graphics adapter",
        "no adapter: skipped",
        "no wgpu device; skipping",
        "skipped no_ray_query: adapter unavailable",
    ):
        assert classify(line)[0] == "no adapter", line
    for line in (
        "no ray queries: skipped",
        "skipped: no adapter that binds texture arrays",
        "skipping: no GPU adapter with ray queries available",
        "skipping: the adapter lacks the virtual-geometry device limits",
        "adapter has no TEXTURE_COMPRESSION_BC; skipping",
        "GPU_VALIDATION_SKIPPED_NO_RAY_QUERY: parity",
    ):
        assert classify(line)[0] == "missing feature", line
    for line in ("Skipping malformed trait declaration", "no GPU timings", "test passed"):
        assert classify(line) is None, line


def main(args):
    if args == ["--self-test"]:
        self_test()
        return 0
    if not args or not os.path.isfile(args[0]):
        print(f"gpu-skips: no test report at {args[0] if args else '?'}", file=sys.stderr)
        return 1
    sys.stdout.reconfigure(errors="replace")  # a Windows console may not be UTF-8
    found = skipped_tests(args[0])
    excluded = left_out(args[1]) if len(args) > 1 else {}
    text = report(found, excluded)
    print(text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as file:
            file.write(f"### GPU test skips\n\n```\n{text}\n```\n")
    required = os.environ.get("PULSAR_REQUIRE_GPU", "") not in ("", "0")
    if required and found["no adapter"]:
        print("PULSAR_REQUIRE_GPU is set and tests skipped for lack of an adapter", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
