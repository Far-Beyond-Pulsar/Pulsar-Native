"""Play, as both checks use it."""
import time

from editor import CheckFailed


def stopped(editor):
    play, build = editor.scene()["play"], editor.call("build_status")
    return not (play["running"] or play["building"] or build["game_running"] or build["build_running"])


def play(editor, seconds, limit):
    """Press Play, let the game run for `seconds`, press Stop. A project with Rust code of its
    own runs in a window of its own, and the editor stays in edit mode."""
    before = editor.scene()["object_count"]
    began, idle_since = time.time(), [None]
    editor.call("level_editor_play_control", action="play", file_path=editor.level)

    def running():
        play, build = editor.scene()["play"], editor.call("build_status")
        if play["last_error"]:
            raise CheckFailed(f"Play failed: {play['last_error']}")
        if play["running"]:
            return "in the editor"
        if build["game_running"]:
            return "in its own window"
        if play["building"] or build["build_running"]:
            idle_since[0] = None
            return None
        last = build.get("last_build") or {}
        idle_since[0] = idle_since[0] or time.time()
        if time.time() - idle_since[0] > 30:
            raise CheckFailed(f"Play neither builds nor runs (last build: {last.get('outcome')}, {last.get('detail')})")
        return None

    where = editor.until(limit, "the game did not start", running)
    ready = time.time()
    time.sleep(seconds)
    still = running()
    if not still:
        raise CheckFailed(f"the game stopped by itself within {seconds} s")
    return {"where": where, "seconds_to_start": round(ready - began, 1), "objects_before": before}


def stop(editor, started, limit):
    editor.call("level_editor_play_control", action="stop", file_path=editor.level)
    editor.until(limit, "Play did not stop", lambda: stopped(editor))
    after = editor.until(limit, "the level did not come back", lambda: editor.scene())["object_count"]
    if after != started["objects_before"]:
        raise CheckFailed(f"the level has {after} objects after Play, {started['objects_before']} before")
