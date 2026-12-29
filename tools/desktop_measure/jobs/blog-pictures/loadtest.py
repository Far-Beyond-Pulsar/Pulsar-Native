import ctypes,sys,os
ctypes.windll.kernel32.SetErrorMode(1)
d=os.path.abspath(sys.argv[1]); os.add_dll_directory(d)
for n in sys.argv[2:]:
    try: ctypes.CDLL(os.path.join(d,n)); print("loads ",n)
    except OSError as e: print("FAILS ",n,e)
