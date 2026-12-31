"""A copy of a project for a check to write into. The build output in it stays for the next run."""
import os, shutil

MARKER = ".release-check-copy"
# Kept between runs: the game's build, which is large and only rebuilt where it changed.
KEPT = ("target", os.path.join(".pulsar", "sdk"), os.path.join(".pulsar", "build"))


def clear(folder, relative=""):
    for name in os.listdir(os.path.join(folder, relative)):
        here = os.path.join(relative, name)
        if here in KEPT or here == MARKER:
            continue
        path = os.path.join(folder, here)
        if os.path.isdir(path) and not os.path.islink(path):
            if any(kept.startswith(here + os.sep) for kept in KEPT):
                clear(folder, here)
            else:
                shutil.rmtree(path)
        else:
            os.remove(path)


def fresh_copy(source, work):
    """`work/<name>` made equal to the project at `source`, apart from what is kept."""
    source = os.path.abspath(source)
    if not os.path.isfile(os.path.join(source, "Pulsar.toml")) and not os.path.isdir(os.path.join(source, "scene")):
        raise SystemExit(f"{source} is not a project (no Pulsar.toml and no scene folder)")
    copy = os.path.abspath(os.path.join(work, os.path.basename(source)))
    if copy == source or copy.startswith(source + os.sep):
        raise SystemExit("the work folder must be outside the project")
    if os.path.isdir(copy):
        if not os.path.isfile(os.path.join(copy, MARKER)):
            raise SystemExit(f"{copy} exists and no check made it: choose another --work folder")
        clear(copy)

    def left_out(folder, names):
        relative = os.path.relpath(folder, source)
        return [n for n in names if n == ".git" or os.path.normpath(os.path.join(relative, n)) in KEPT]

    shutil.copytree(source, copy, ignore=left_out, dirs_exist_ok=True)
    open(os.path.join(copy, MARKER), "w").close()
    return copy
