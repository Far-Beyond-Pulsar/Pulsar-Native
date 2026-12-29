"""unpack.py: joins the library's parts of the ground textures and unpacks them and the four levels. Standard library only."""
import glob,os,zipfile,io,re
R="<folder with the downloaded files>/"; I="D:/pulsar-builds/incoming/voxel-hardware-rays/"; P="D:/pulsar-builds/projects/"
num=lambda f:int(re.search(r"blob-(\d+)-",f)[1]); parts=sorted((f for f in glob.glob(R+"mcp-hearthbot-blob-*") if 1798551239460<=num(f)<=1798551260493),key=num); assert len(parts)==23,len(parts)
sizes=[18996958,18862818,18894266,18774392,18950026,18326689,18954874,18664502,18733096,18929621,18024137,4390502]
def out(z,where):
    for i in z.infolist():
        assert not (i.filename.startswith(("/","\\")) or ".." in i.filename or ":" in i.filename),i.filename
    z.extractall(where)
for n,size in enumerate(sizes):
    b=b"".join(open(f,"rb").read() for f in parts[2*n:2*n+2]); assert len(b)==size,(n,len(b))
    z=zipfile.ZipFile(io.BytesIO(b)); assert z.testzip() is None; out(z,P+"loose-ground-assets")
b=open(R+"mcp-hearthbot-blob-1798551220507-p8fch3.zip","rb").read(); open(I+"loose-ground-four-levels.zip","wb").write(b); out(zipfile.ZipFile(io.BytesIO(b)),P+"loose-ground")
