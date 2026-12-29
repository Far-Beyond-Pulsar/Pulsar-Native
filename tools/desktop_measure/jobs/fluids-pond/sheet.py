import sys
from PIL import Image, ImageDraw
# sheet.py <out> <names,comma> <folder>...: one row a name, one column a folder
out,names,*folders=sys.argv[1:]; names=names.split(','); w,h=598,364
s=Image.new('RGB',(w*len(folders),h*len(names)))
for r,n in enumerate(names):
    for c,f in enumerate(folders):
        try: im=Image.open(f'{f}/{n}.png').convert('RGB').resize((w,h))
        except OSError: continue
        s.paste(im,(c*w,r*h)); ImageDraw.Draw(s).text((c*w+6,r*h+4),f'{f.split("/")[-1]} {n}',fill=(255,255,0))
s.save(out)
