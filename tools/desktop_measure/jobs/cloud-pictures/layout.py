"""layout.py <layout.json> <level>: the editor's window over the whole screen, with the level's view zoomed to fill it."""
import json,sys
panel=lambda n,i,c=(): {"panel_name":n,"children":list(c),"info":i}; level=panel("Level Editor",{"panel":{"file":f"scene/{sys.argv[2]}.level"}})
dock={"version":1,"center":panel("TabPanel",{"tabs":{"active_index":0}},[level]),"zoomed":{"panel":level,"placement":"center","path":[]}}
json.dump({"version":2,"windows":{"0":{"dock":dock,"window":{"state":"Windowed","bounds":{"origin":{"x":0.0,"y":0.0},"size":{"width":3440.0,"height":1440.0}}}}}},open(sys.argv[1],"w"))
