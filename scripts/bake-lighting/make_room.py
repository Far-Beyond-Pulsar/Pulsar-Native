"""Writes the test room for baked lighting: make_room.py <project folder> <checkout>.
A closed room with coloured walls and a window, a sun through it, a mirror ball,
a reflection capture, and a crate that moves."""
import json, pathlib, shutil, sys
project, checkout = map(pathlib.Path, sys.argv[1:3])
(project / "meshes").mkdir(parents=True, exist_ok=True)
for name in ("SM_Cube", "SM_Sphere"):
    shutil.copy(checkout / f"assets/meshes/primitives/{name}.fbx", project / "meshes" / f"{name}.fbx")
objects, components, ids = [], {}, iter(range(1, 1000))
def add(id, at, size, *parts, turn=(0, 0, 0)):
    objects.append({"id": id, "name": id, "object_type": "Empty", "parent": None, "visible": True, "locked": False, "props": {},
                    "transform": {"position": list(at), "rotation": list(turn), "scale": list(size)}})
    components[id] = [{"index": i, "class_name": c, "enabled": True, "data": {**d, "__instance_id": f"{next(ids):032x}"}} for i, (c, d) in enumerate(parts)]
def mesh(color, rough=0.9, metal=0.0, moves="Static", file="SM_Cube"):
    return ("StaticMeshComponent", {"mesh_asset": f"meshes/{file}.fbx", "movability": moves, "legacy_material_override": {
        "base_color": [*color, 1.0], "metallic": metal, "roughness": rough, "emissive_color": [0, 0, 0], "emissive_intensity": 0.0, "alpha": 1.0}})
def block(id, at, metres, *a, **k):
    add(id, at, [m / 200 for m in metres], mesh(*a, **k))   # the files are 200 across
white, red, green = (.75, .73, .7), (.7, .07, .05), (.08, .5, .12)
block("floor", (0, -.1, 0), (8, .2, 10), (.55, .5, .45))
block("ceiling", (0, 4.1, 0), (8, .2, 10), white)
block("back", (0, 2, -5.1), (8, 4.4, .2), white)
block("front", (0, 2, 5.1), (8, 4.4, .2), white)
block("left", (-4.1, 2, 0), (.2, 4.4, 10.4), red)
# The right wall, round a window of 3 by 2 metres.
block("sill", (4.1, .4, 0), (.2, 1.2, 10.4), green)
block("lintel", (4.1, 3.6, 0), (.2, 1.2, 10.4), green)
block("right-back", (4.1, 2, -3.35), (.2, 2, 3.7), green)
block("right-front", (4.1, 2, 3.35), (.2, 2, 3.7), green)
block("pillar", (-1.8, 1.5, -2.2), (.9, 3, .9), white)
block("ball", (1, .8, -1.5), (1.6, 1.6, 1.6), (.95, .93, .9), rough=.05, metal=1.0, file="SM_Sphere")
block("crate", (-1, .4, 1), (.8, .8, .8), (.2, .3, .8), moves="Movable")
sun = {"general": {"light_type": "Directional", "movability": "Static"}, "intensity": {"intensity": 10.0}}
add("sun", (0, 6, 0), (1, 1, 1), ("LightComponent", sun), turn=(15, 0, -55))
add("capture", (0, 2, 0), (1, 1, 1), ("ReflectionCaptureComponent", {"enabled": True, "shape": "Box", "influence_radius": 10.0,
    "extents": [4.2, 2.2, 5.2], "transition_distance": .3, "brightness": 1.0}))
level = {"version": "2.1", "objects": objects, "components": components, "metadata": {}}
(project / "room.level").write_text(json.dumps(level, indent=1))
