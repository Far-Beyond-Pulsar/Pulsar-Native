import ctypes,os,sys
d=sys.argv[1]; os.add_dll_directory(d)
for n in ("scenedb_impl.dll","profiling_impl.dll"):
    try: ctypes.WinDLL(os.path.join(d,n)); print(n,"loads")
    except OSError as e: print(n,"DOES NOT LOAD:",e); sys.exit(1)
