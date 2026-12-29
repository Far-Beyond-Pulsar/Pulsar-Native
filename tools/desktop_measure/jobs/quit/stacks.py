"""stacks.py <pid> <out.txt> [symbol folders;...]: every thread of one of our own processes by name, the processor time it used over 5 seconds, and its call stack. Only Windows' own dbghelp.dll, no debugger. Each thread is held for the moment its stack is read."""
import ctypes as c, os, sys, time
from ctypes import wintypes as w
pid, out = int(sys.argv[1]), sys.argv[2]; syms = sys.argv[3] if len(sys.argv) > 3 else ""
k = c.WinDLL("kernel32", use_last_error=True); D = r"C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\dbghelp.dll"; d = c.WinDLL(D if os.path.exists(D) else "dbghelp")
P, Q = c.c_void_p, c.c_uint64
def sig(f, r, *a): f.restype, f.argtypes = r, a
sig(k.OpenProcess, P, w.DWORD, w.BOOL, w.DWORD); sig(k.OpenThread, P, w.DWORD, w.BOOL, w.DWORD); sig(k.CreateToolhelp32Snapshot, P, w.DWORD, w.DWORD)
sig(k.SuspendThread, w.DWORD, P); sig(k.ResumeThread, w.DWORD, P); sig(k.GetThreadContext, w.BOOL, P, P); sig(k.CloseHandle, w.BOOL, P); sig(k.LocalFree, P, P)
sig(k.GetThreadDescription, c.c_long, P, c.POINTER(P)); sig(k.GetThreadTimes, w.BOOL, P, P, P, P, P); sig(k.Thread32First, w.BOOL, P, P); sig(k.Thread32Next, w.BOOL, P, P)
sig(d.SymInitialize, w.BOOL, P, c.c_char_p, w.BOOL); sig(d.SymSetOptions, w.DWORD, w.DWORD); sig(d.SymFromAddr, w.BOOL, P, Q, P, P); sig(d.SymGetModuleBase64, Q, P, Q); sig(d.SymFunctionTableAccess64, P, P, Q)
sig(d.StackWalk64, w.BOOL, w.DWORD, P, P, P, P, P, P, P, P); sig(d.SymGetModuleInfo64, w.BOOL, P, Q, P)
class TE(c.Structure): _fields_ = [("n", w.DWORD), ("u", w.DWORD), ("tid", w.DWORD), ("pid", w.DWORD), ("b", w.LONG), ("db", w.LONG), ("f", w.DWORD)]
s = k.CreateToolhelp32Snapshot(4, 0); e = TE(); e.n = c.sizeof(e); tids = []; ok = k.Thread32First(s, c.byref(e))
while ok:
    if e.pid == pid: tids.append(e.tid)
    ok = k.Thread32Next(s, c.byref(e))
k.CloseHandle(s); hp = k.OpenProcess(0x0400 | 0x0010, False, pid); assert hp, c.get_last_error()
hs = {t: k.OpenThread(0x0002 | 0x0008 | 0x0040, False, t) for t in tids}; hs = {t: h for t, h in hs.items() if h}
def name(h):
    p = P(); r = k.GetThreadDescription(h, c.byref(p)); n = c.wstring_at(p) if r >= 0 and p else ""
    if p: k.LocalFree(p)
    return n
def cpu(h):
    a = [Q() for _ in range(4)]; k.GetThreadTimes(h, *[c.byref(x) for x in a]); return (a[2].value + a[3].value) / 1e4
a = {t: cpu(h) for t, h in hs.items()}; t0 = time.time(); time.sleep(5); b = {t: cpu(h) for t, h in hs.items()}; dt = time.time() - t0
d.SymSetOptions(0x2 | 0x4 | 0x10 | 0x200); assert d.SymInitialize(hp, syms.encode() or None, True), "no symbols"
fta, gmb = c.cast(d.SymFunctionTableAccess64, P), c.cast(d.SymGetModuleBase64, P)
def where(pc):
    m = c.create_string_buffer(1680); c.cast(m, c.POINTER(w.DWORD))[0] = 1680; mod = "?"
    if d.SymGetModuleInfo64(hp, pc, m): mod = c.string_at(c.addressof(m) + 36).decode(errors="replace")  # ModuleName
    f = c.create_string_buffer(88 + 2000); c.cast(f, c.POINTER(w.DWORD))[0] = 88; c.cast(c.addressof(f) + 80, c.POINTER(w.DWORD))[0] = 1999; o = Q()
    if d.SymFromAddr(hp, pc, c.byref(o), f): return f"{mod}!{c.string_at(c.addressof(f) + 84).decode(errors='replace')}+0x{o.value:x}"
    return f"{mod}+0x{pc - (d.SymGetModuleBase64(hp, pc) or 0):x}"
def stack(h):
    raw = c.create_string_buffer(1232 + 16); ctx = (c.addressof(raw) + 15) & ~15; at = lambda o: c.cast(ctx + o, c.POINTER(Q))
    c.cast(ctx + 0x30, c.POINTER(w.DWORD))[0] = 0x10000B; r = []
    if k.SuspendThread(h) == 0xFFFFFFFF: return ["could not be held"]
    try:
        if not k.GetThreadContext(h, ctx): return ["no context"]
        fr = c.create_string_buffer(600); F = lambda o: c.cast(c.addressof(fr) + o, c.POINTER(Q))
        for o, reg in ((0, 0xF8), (32, 0xA0), (48, 0x98)): F(o)[0] = at(reg)[0]; c.cast(c.addressof(fr) + o + 12, c.POINTER(w.DWORD))[0] = 3
        for _ in range(80):
            if not d.StackWalk64(0x8664, hp, h, fr, ctx, None, fta, gmb, None) or not F(0)[0]: break
            r.append(F(0)[0])
    finally: k.ResumeThread(h)
    return [where(x) for x in r]
rows = [(b[t] - a[t], t, name(h), stack(h)) for t, h in hs.items()]; rows.sort(reverse=True)
with open(out, "w", encoding="utf-8") as f:
    f.write(f"{len(rows)} threads, processor time over {dt:.1f} s: {sum(r[0] for r in rows):.0f} ms in all\n")
    for ms, t, n, _ in rows: f.write(f"{ms:8.0f} ms  {t:6}  {n or '(no name)'}\n")
    for ms, t, n, st in rows: f.write(f"\n== {t} {n or '(no name)'}: {ms:.0f} ms\n" + "".join(f"  {x}\n" for x in st))
print(len(rows), "threads,", round(sum(r[0] for r in rows)), "ms used in", round(dt, 1), "s; busiest", [(r[2], round(r[0])) for r in rows[:4]])
