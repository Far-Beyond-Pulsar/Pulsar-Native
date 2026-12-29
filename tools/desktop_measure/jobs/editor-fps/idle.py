# idle.py <seconds>: waits until nobody has used mouse or keyboard for that long; reads only
import ctypes as c, sys, time
class LI(c.Structure): _fields_ = [("n", c.c_uint), ("t", c.c_uint)]
while True:
    l = LI(8, 0); c.windll.user32.GetLastInputInfo(c.byref(l)); idle = ((c.windll.kernel32.GetTickCount() - l.t) & 0xffffffff) / 1000
    if idle >= float(sys.argv[1]): break
    time.sleep(min(60, float(sys.argv[1]) - idle + 1))
