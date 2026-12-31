"""The built editor as a child process, driven through its MCP server. Standard library only."""
import base64, ctypes, glob, json, os, signal, subprocess, sys, time, urllib.error, urllib.request

WINDOWS = os.name == "nt"
# Set by a job's environment for its own builds; a project's build must not land in the engine's target folder.
NOT_FOR_THE_EDITOR = ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR")


class CheckFailed(Exception):
    pass


def appdata():
    """Where the editor keeps its logs and its MCP endpoint files."""
    if os.environ.get("PULSAR_CHECK_APPDATA"):
        return os.environ["PULSAR_CHECK_APPDATA"]
    if WINDOWS:
        return os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data")
    if sys.platform == "darwin":
        return os.path.expanduser("~/Library/Application Support/com.Pulsar.Pulsar_Engine")
    return os.path.join(os.environ.get("XDG_DATA_HOME") or os.path.expanduser("~/.local/share"), "pulsar_engine")


def environment(**extra):
    env = {k: v for k, v in os.environ.items() if k.upper() not in NOT_FOR_THE_EDITOR}
    env.update(PULSAR_BACKGROUND_WINDOWS="1", **extra)
    return env


def program(path, *args):
    """The command that starts `path`; a `.py` stand-in runs under this Python."""
    return ([sys.executable, path] if path.endswith(".py") else [path]) + list(args)


class Editor:
    def __init__(self, exe, project, level, out_log, cwd=None, open_limit=600):
        self.started = time.time()
        self.level = level
        self.log_path = out_log
        self.url = self.token = None
        self._log = open(out_log, "wb")
        self.process = subprocess.Popen(
            program(exe, "--project-path", project, "--level", level, "--skip-compatibility-notice"),
            cwd=cwd or os.getcwd(), stdin=subprocess.DEVNULL, stdout=self._log, stderr=subprocess.STDOUT,
            env=environment(PULSAR_MCP="1", PULSAR_MCP_PORT="0", HELIO_SHADER_HOT_RELOAD="0"))
        try:
            self._open(open_limit)
        except BaseException:
            self.kill()
            raise

    def _open(self, limit):
        endpoint = os.path.join(appdata(), "mcp", f"endpoint-{self.process.pid}.json")

        def ready():
            with open(endpoint, encoding="utf-8") as f:
                found = json.load(f)
            self.url, self.token = found["url"], found["token"]
            # Named, so an editor still loading the level does not answer for it.
            return self.call("level_editor_get_camera", file_path=self.level)

        self.until(limit, "the level did not open", ready)

    def alive(self):
        return self.process.poll() is None

    def until(self, limit, what, ask, poll=0.5):
        """`ask` until it returns something true. An error or a false value is asked again."""
        deadline, last = time.time() + limit, "no answer"
        while True:
            try:
                answer = ask()
                if answer:
                    return answer
                last = "not yet"
            except CheckFailed:
                raise
            except Exception as e:  # not listening yet, or the tool is not ready
                last = str(e)
            if not self.alive():
                raise CheckFailed(f"the editor closed (exit {self.process.returncode}): {what}")
            if time.time() >= deadline:
                raise CheckFailed(f"{what} within {limit:.0f} s: {last[:500]}")
            time.sleep(poll)

    def call(self, name, /, timeout=300, **arguments):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": name, "arguments": arguments}}).encode()
        request = urllib.request.Request(self.url, body, {
            "Authorization": "Bearer " + self.token, "Content-Type": "application/json", "Accept": "application/json"})
        with urllib.request.urlopen(request, timeout=timeout) as f:
            answer = json.loads(f.read())
        if "error" in answer:
            raise RuntimeError(f"{name}: {answer['error'].get('message', answer['error'])}")
        result = answer["result"]
        text = "\n".join(c.get("text", "") for c in result.get("content", []) if c.get("type") == "text")
        if result.get("isError"):
            raise RuntimeError(f"{name}: {text[:1500]}")
        if result.get("structuredContent") is not None:
            return result["structuredContent"]
        try:
            return json.loads(text)
        except ValueError:
            return {"text": text}

    def scene(self):
        return self.call("level_editor_query_scene", file_path=self.level)

    def private_bytes(self):
        return private_bytes(self.process.pid)

    def video_bytes(self):
        """Video memory in use, or None where the editor does not report it."""
        try:
            video = self.call("memory_process").get("video_memory")
            return video["local_usage_bytes"] if video else None
        except Exception:
            return None

    def close(self, limit=120):
        """Close as a user does (the windows are asked to close); a kill is a failure."""
        began = time.time()
        if not self.alive():
            raise CheckFailed(f"the editor was already gone (exit {self.process.returncode})")
        if WINDOWS:
            close_windows(self.process.pid)
        else:
            self.process.send_signal(signal.SIGTERM)
        try:
            code = self.process.wait(limit)
        except subprocess.TimeoutExpired:
            self.kill()
            raise CheckFailed(f"the editor did not close within {limit} s and was killed")
        self._log.close()
        # Without windows to ask, ending on the signal is all that can be expected.
        if code != 0 and not (not WINDOWS and code == -signal.SIGTERM):
            raise CheckFailed(f"the editor closed with exit code {code}")
        return {"exit_code": code, "seconds": round(time.time() - began, 1), "asked_by": "window close" if WINDOWS else "SIGTERM"}

    def kill(self):
        if self.alive():
            if self.url:  # a game or build it started would outlive it
                try:
                    self.call("build_stop", timeout=30)
                except Exception:
                    pass
            self.process.kill()
            self.process.wait()
        self._log.close()

    def panics(self):
        """Panic lines in what the editor printed and in the engine logs written since it started."""
        paths = [self.log_path] + [p for p in glob.glob(os.path.join(appdata(), "logs", "*", "engine.log*"))
                                   if os.path.getmtime(p) >= self.started - 2]
        return panics_in(paths)


def panics_in(paths, most=5):
    found = []
    for path in paths:
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                found += [line.strip()[:400] for line in f if "panicked at" in line]
        except OSError:
            pass
    return list(dict.fromkeys(found))[:most]


def close_windows(pid):
    """Sends WM_CLOSE to each visible window of the process."""
    from ctypes import wintypes
    user32 = ctypes.WinDLL("user32")
    windows = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(window, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(window):
            windows.append(window)
        return True

    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user32.EnumWindows(each, 0)
    if not windows:
        raise CheckFailed("the editor has no window to close")
    for window in windows:
        user32.PostMessageW(window, 0x0010, 0, 0)


def private_bytes(pid):
    if WINDOWS:
        from ctypes import wintypes

        class Counters(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in (
                    "peak_working_set", "working_set", "peak_paged", "paged", "peak_nonpaged", "nonpaged",
                    "pagefile", "peak_pagefile", "private")]

        kernel32, psapi = ctypes.WinDLL("kernel32"), ctypes.WinDLL("psapi")
        kernel32.OpenProcess.restype = wintypes.HANDLE
        handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            return None
        try:
            counters = Counters()
            counters.cb = ctypes.sizeof(counters)
            ok = psapi.GetProcessMemoryInfo(wintypes.HANDLE(handle), ctypes.byref(counters), counters.cb)
            return counters.private if ok else None
        finally:
            kernel32.CloseHandle(wintypes.HANDLE(handle))
    try:
        with open(f"/proc/{pid}/status", encoding="ascii") as f:
            return next(int(line.split()[1]) * 1024 for line in f if line.startswith("VmRSS:"))
    except (OSError, StopIteration):
        try:
            return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)])) * 1024
        except (OSError, ValueError, subprocess.CalledProcessError):
            return None
