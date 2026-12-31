"""TEMPORARY. cargo's test runner: the test program under cdb, with the debugger's own heap checks."""
import os, subprocess, sys
os.environ["_NT_SYMBOL_PATH"] = os.path.dirname(sys.argv[1])
os.environ.pop("_NO_DEBUG_HEAP", None)
then = "g; .echo STOPPED; .lastevent; .exr -1; kn 80; .echo EVERYONE; ~*kn 40; q"
sys.exit(subprocess.call(["cdbX64.exe", "-c", then, *sys.argv[1:]], stdin=subprocess.DEVNULL))
