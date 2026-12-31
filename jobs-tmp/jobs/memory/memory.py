"""memory.py --editor <program> --project <dir> --second-level <file.level> --out <dir>: what one editor's
memory does over repeated Play, level changes, idling and a long session (Pulsar-Native 3345). A line per
sample in samples.jsonl, the growth per phase in report.json. Exit code 1 on a crash or a panic."""
import argparse, json, os, shutil, sys, time, traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.append(os.path.join(HERE, "..", "release-check"))
from editor import CheckFailed, Editor  # noqa: E402
from play import play, stop  # noqa: E402
from project import fresh_copy  # noqa: E402

MIB = 1024 * 1024
DEVICE = ("buffers", "textures", "bind_groups", "command_encoders", "buffer_memory_bytes", "texture_memory_bytes",
          "acceleration_structure_memory_bytes", "allocator_allocated_bytes", "allocator_reserved_bytes")
BYTES = ("private_bytes", "working_set_bytes", "video_local_bytes", "video_non_local_bytes",
         "buffer_memory_bytes", "texture_memory_bytes", "allocator_allocated_bytes", "allocator_reserved_bytes")


def read_memory(editor):
    """One sample. What the platform does not report is None, never 0."""
    found = editor.call("memory_process")
    video = found.get("video_memory") or {}
    line = {"private_bytes": found.get("private_bytes") or editor.private_bytes(),
            "working_set_bytes": found.get("working_set_bytes") or None,
            "video_local_bytes": video.get("local_usage_bytes"),
            "video_non_local_bytes": video.get("non_local_usage_bytes"),
            "video_budget_bytes": video.get("local_budget_bytes"),
            "devices": len(found.get("devices") or [])}
    for key in DEVICE:
        values = [d[key] for d in found.get("devices") or [] if d.get(key) is not None]
        line[key] = sum(values) if values else None
    return line


def growth(samples, warm_up):
    """For each figure: first and last after the warm-up, and the least-squares slope a sample."""
    result = {}
    for key in BYTES + ("buffers", "textures", "bind_groups"):
        values = [s[key] for s in samples[warm_up:] if s.get(key) is not None]
        if len(values) < 3:
            continue
        scale = MIB if key in BYTES else 1
        values = [v / scale for v in values]
        mx, my = (len(values) - 1) / 2, sum(values) / len(values)
        slope = sum((x - mx) * (v - my) for x, v in enumerate(values)) / sum((x - mx) ** 2 for x in range(len(values)))
        name = key.replace("_bytes", "_mib")
        result[name] = {"first": round(values[0], 1), "last": round(values[-1], 1),
                        "peak": round(max(values), 1), "per_sample": round(slope, 2)}
    return result


class Run:
    def __init__(self, args, editor):
        self.args, self.editor, self.samples = args, editor, []
        self.flight_errors = []
        self.began = time.time()

    def sample(self, phase, number, state="after"):
        time.sleep(self.args.settle)
        line = {"phase": phase, "number": number, "state": state,
                "minutes": round((time.time() - self.began) / 60, 2), **read_memory(self.editor)}
        self.samples.append(line)
        with open(os.path.join(self.args.out, "samples.jsonl"), "a", encoding="utf-8") as f:
            f.write(json.dumps(line) + "\n")
        mib = {k: None if line[k] is None else round(line[k] / MIB) for k in
               ("private_bytes", "video_local_bytes", "allocator_reserved_bytes")}
        print(f"{phase} {number} {state}: private {mib['private_bytes']} MiB, video {mib['video_local_bytes']} MiB, "
              f"allocator reserved {mib['allocator_reserved_bytes']} MiB", flush=True)
        panics = self.editor.panics()
        if panics:
            raise CheckFailed("panic: " + " | ".join(panics))

    def play_once(self, phase, number):
        started = play(self.editor, self.args.play_seconds, self.args.build_limit)
        self.sample(phase, number, "playing")
        stop(self.editor, started, 300)

    def plays(self):
        for number in range(1, self.args.plays + 1):
            self.play_once("play", number)
            self.sample("play", number)

    def show(self, level):
        """Bring a level's tab to the front, opening it the first time, and wait for it to answer."""
        self.editor.call("editor_open_file", path=level)
        self.editor.until(600, f"{level} did not open",
                          lambda: self.editor.call("level_editor_get_camera", file_path=level))

    def levels(self):
        second = os.path.join(os.path.dirname(self.editor.level), "second.level")
        self.sample("levels", 0)
        for number in range(1, self.args.level_changes + 1):
            self.show(second if number % 2 else self.editor.level)
            self.sample("levels", number)
        self.show(self.editor.level)

    def idle(self):
        for number in range(int(self.args.idle_minutes) + 1):
            if number:
                time.sleep(max(0, 60 - self.args.settle))
            self.sample("idle", number)

    def fly(self, number):
        start = {"seconds": 0, "x": 0, "y": 0, "z": 0, "yaw": 0, "pitch": 0}
        keys = [start, {**start, "seconds": 20, "z": 200, "yaw": 1.5}, {**start, "seconds": 40}]
        folder = os.path.join(self.args.work, f"flight-{os.getpid()}-{number}")
        self.editor.call("viewport_flight", folder=folder, keys=keys, relative=True,
                         viewport=self.editor.level, timeout=900)
        shutil.rmtree(folder, ignore_errors=True)

    def edit(self, number):
        level = self.editor.level
        made = [self.editor.call("level_editor_spawn_object", name=f"memory {number} {i}",
                                 position=[float(i), 2.0, 0.0], file_path=level)["created_id"] for i in range(25)]
        self.editor.call("level_editor_undo", steps=2, file_path=level)
        self.editor.call("level_editor_redo", steps=2, file_path=level)
        self.editor.call("level_editor_delete_objects", ids=made, file_path=level)
        self.editor.call("level_editor_save_scene", file_path=level)

    def session(self):
        """Flying, editing, playing and changing level until the hours are over."""
        deadline, number = time.time() + self.args.hours * 3600, 0
        second = os.path.join(os.path.dirname(self.editor.level), "second.level")
        while time.time() < deadline:
            number += 1
            try:
                self.fly(number)
            except RuntimeError as e:  # memory is still worth measuring without the flight
                self.flight_errors.append(f"cycle {number}: {e}"[:500])
            self.edit(number)
            self.play_once("session", number)
            self.show(second)
            self.show(self.editor.level)
            self.sample("session", number)


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--editor", required=True)
    parser.add_argument("--project", required=True)
    parser.add_argument("--second-level", required=True, help="a level file to copy beside the project's own")
    parser.add_argument("--out", required=True)
    parser.add_argument("--work", default="memory-work")
    parser.add_argument("--cwd")
    parser.add_argument("--plays", type=int, default=50)
    parser.add_argument("--level-changes", type=int, default=20)
    parser.add_argument("--idle-minutes", type=float, default=10)
    parser.add_argument("--hours", type=float, default=0)
    parser.add_argument("--play-seconds", type=float, default=10)
    parser.add_argument("--settle", type=float, default=5, help="seconds to wait before each sample")
    parser.add_argument("--build-limit", type=float, default=3600)
    return parser.parse_args(argv)


def main(argv=None):
    args = arguments(argv)
    args.out, args.editor, args.work = (os.path.abspath(p) for p in (args.out, args.editor, args.work))
    os.makedirs(args.out, exist_ok=True)
    project = fresh_copy(os.path.abspath(args.project), args.work)
    level = os.path.join(project, "scene", "default.level")
    shutil.copyfile(args.second_level, os.path.join(project, "scene", "second.level"))
    editor = Editor(args.editor, project, level, os.path.join(args.out, "editor.log"), args.cwd)
    run, errors, done = Run(args, editor), [], []
    try:
        editor.call("level_editor_get_camera", file_path=level)
        time.sleep(30)  # streaming and first pipelines
        run.sample("open", 0)
        for name, wanted in (("plays", args.plays), ("levels", args.level_changes),
                             ("idle", args.idle_minutes), ("session", args.hours)):
            if wanted:
                getattr(run, name)()
                done.append(name)
        editor.close()
    except Exception as e:
        errors.append(f"{e}"[:2000])
        if not isinstance(e, (CheckFailed, RuntimeError, OSError)):
            errors.append(traceback.format_exc()[-2000:])
    finally:
        editor.kill()
    phases = {}
    for phase, state, warm_up in (("play", "after", 3), ("play", "playing", 3), ("levels", "after", 2),
                                  ("idle", "after", 0), ("session", "after", 1)):
        found = [s for s in run.samples if s["phase"] == phase and s["state"] == state]
        if found:
            phases[f"{phase}, {state}"] = {"samples": len(found), "warm_up": warm_up, **growth(found, warm_up)}
    report = {"ok": not errors, "errors": errors, "finished": done, "platform": sys.platform,
              "open": run.samples[0] if run.samples else None,
              "flights_failed": len(run.flight_errors), "flight_errors": run.flight_errors[:3], "phases": phases}
    with open(os.path.join(args.out, "report.json"), "w", encoding="utf-8") as f:
        json.dump(report, f, indent=1)
    print(json.dumps(report, indent=1))
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
