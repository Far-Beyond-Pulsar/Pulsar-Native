"""zip.py <out.zip> <folder> <name>...: stores the named files of the folder"""
import sys,zipfile,os
with zipfile.ZipFile(sys.argv[1],'w',zipfile.ZIP_DEFLATED) as z:
    for n in sys.argv[3:]: z.write(os.path.join(sys.argv[2],n),os.path.basename(n))
print(sys.argv[1],os.path.getsize(sys.argv[1]))
