# zorder.py: read only: which visible windows lie above an editor window, how much of it they cover, and how long nobody touched mouse or keyboard
import ctypes as c, ctypes.wintypes as w, sys
u=c.windll.user32; d=c.windll.dwmapi; u.SetProcessDpiAwarenessContext(c.c_void_p(-4)); W=[]
class LI(c.Structure): _fields_=[("n",w.UINT),("t",w.DWORD)]
def rect(h):
    r=w.RECT(); d.DwmGetWindowAttribute(h,9,c.byref(r),16); return (r.left,r.top,r.right,r.bottom)
def f(h,_):
    if u.IsWindowVisible(h) and not u.IsIconic(h):
        k=w.DWORD(); d.DwmGetWindowAttribute(h,14,c.byref(k),4); p=w.DWORD(); u.GetWindowThreadProcessId(h,c.byref(p)); b=c.create_unicode_buffer(60); u.GetClassNameW(h,b,60)
        if not k.value: W.append((h,p.value,rect(h),b.value))
    return True
u.EnumWindows(c.WINFUNCTYPE(c.c_bool,w.HWND,w.LPARAM)(f),0)
def report(pid):
    l=LI(8,0); u.GetLastInputInfo(c.byref(l)); idle=(c.windll.kernel32.GetTickCount()-l.t)/1000
    own=[i for i,x in enumerate(W) if x[1]==pid and x[2][2]-x[2][0]>600]
    if not own: return f"no window of {pid}; nobody at the keyboard for {idle:.0f} s"
    i=own[0]; a=W[i][2]; N=40; above=[x for x in W[:i] if x[3] not in("Progman","WorkerW") and x[2][2]>x[2][0]]
    hit=sum(any(q[2][0]<=a[0]+(a[2]-a[0])*(s+.5)/N<q[2][2] and q[2][1]<=a[1]+(a[3]-a[1])*(t+.5)/N<q[2][3] for q in above) for s in range(N) for t in range(N))
    return f"window {a}, {len(above)} windows above it, {100*hit/N/N:.0f} % of it under them {[(q[2],q[3]) for q in above][:8]}; screen {u.GetSystemMetrics(0)}x{u.GetSystemMetrics(1)}; nobody at the keyboard for {idle:.0f} s"
if __name__=="__main__": print(report(int(sys.argv[1])))
