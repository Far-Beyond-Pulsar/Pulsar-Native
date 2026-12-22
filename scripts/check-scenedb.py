"""Exercise SceneDB as a consumer outside the engine's Cargo workspace."""

import json
from pathlib import Path
import subprocess
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]


def cargo(directory, *args):
    return subprocess.check_output(["cargo", *args], cwd=directory, text=True)


def consumer_manifest(api):
    # Use the checkout's siblings. In particular, profiling_api reaches
    # pulsar-boundary by a relative path that a standalone Git fetch lacks.
    # Leave [patch.crates-io] behind so the registry wgpu check is independent.
    patches = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["patch"]
    lines = [
        "[workspace]",
        "[package]",
        'name = "scenedb-resolve-check"',
        'version = "0.1.0"',
        'edition = "2021"',
        "[dependencies.pulsar_scenedb]",
        'package = "scenedb_api"',
        f"path = {json.dumps(str(api))}",
        "[features]",
        'gpu = ["pulsar_scenedb/gpu"]',
    ]
    for repo in ("Pulsar-Profiling", "Pulsar-Reflection"):
        source = f"https://github.com/Far-Beyond-Pulsar/{repo}"
        lines.append(f'[patch."{source}"]')
        for name, spec in patches[source].items():
            path = ROOT / spec["path"]
            lines.append(f"{name} = {{ path = {json.dumps(str(path))} }}")
    return "\n".join(lines) + "\n"


def check_tree(directory, *args):
    # Read only normal edges. Cargo errors must fail the check before filtering.
    tree = cargo(directory, "tree", "--locked", "-e", "normal", "--prefix", "none", *args)
    for line in tree.splitlines():
        name = line.split()[0].lower()
        if any(term in name for term in ("helio", "gpui")):
            raise SystemExit(f"SceneDB must stay independent of the renderer and UI: {line}")


def check_registry(packages):
    registry = "registry+https://github.com/rust-lang/crates.io-index"
    for package in packages:
        name = package["name"]
        if name.startswith("wgpu") and package["source"] != registry:
            raise SystemExit(f"Expected registry {name}, found {package['source']}")
    versions = [p["version"] for p in packages if p["name"] == "wgpu"]
    if not versions or any(not v.startswith("30.") for v in versions):
        raise SystemExit(f"Expected standalone wgpu 30, found {versions}")
    print(f"SceneDB standalone GPU dependency: registry wgpu {', '.join(versions)}")


def main():
    workspace = json.loads(cargo(ROOT, "metadata", "--locked", "--no-deps", "--format-version", "1"))
    apis = [Path(p["manifest_path"]).parent for p in workspace["packages"] if p["name"] == "scenedb_api"]
    if len(apis) != 1:
        raise SystemExit(f"Expected one scenedb_api in the locked workspace, found {len(apis)}")

    # The implementation owns the runtime code. A consumer links only the API.
    check_tree(ROOT, "-p", "scenedb_impl")
    check_tree(ROOT, "-p", "scenedb_impl", "--features", "gpu")

    with tempfile.TemporaryDirectory(prefix="scenedb-consumer-") as tmp:
        base = Path(tmp)
        (base / "src").mkdir()
        (base / "src/lib.rs").touch()
        (base / "Cargo.toml").write_text(consumer_manifest(apis[0]), encoding="utf-8")
        graph = json.loads(cargo(base, "metadata", "--format-version", "1", "--features", "gpu"))
        check_registry(graph["packages"])
        check_tree(base)
        check_tree(base, "--features", "gpu")


if __name__ == "__main__":
    main()
