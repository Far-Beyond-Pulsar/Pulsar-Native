"""Renders the plugin icon (../icon.png) with Blender.

    blender -b -P render_icon.py -- <out.png> [samples]

A dark tile with a pixel grid, and a small amber sprite (a heart) built of cubes standing on it, a
pencil cursor-square in front: the editor in one picture. Transparent background, 128x128.
"""

import math
import sys

import bpy
from mathutils import Vector

ARGS = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
OUT = ARGS[0] if ARGS else "icon.png"
SAMPLES = int(ARGS[1]) if len(ARGS) > 1 and ARGS[1].isdigit() else 96

HEART = [
    "..XX..XX..",
    ".XXXXXXXX.",
    "XXXXXXXXXX",
    "XXXXXXXXXX",
    "XXXXXXXXXX",
    ".XXXXXXXX.",
    "..XXXXXX..",
    "...XXXX...",
    "....XX....",
]
SHADE = {"X": (1.0, 0.62, 0.10)}

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene


def material(name, color, rough=0.5, metal=0.0, emit=None, strength=0.0):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    b = m.node_tree.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (*color, 1)
    b.inputs["Roughness"].default_value = rough
    b.inputs["Metallic"].default_value = metal
    if emit:
        b.inputs["Emission Color"].default_value = (*emit, 1)
        b.inputs["Emission Strength"].default_value = strength
    return m


tile_m = material("tile", (0.045, 0.05, 0.075), 0.35, 0.2)
grid_a = material("grid_a", (0.075, 0.085, 0.12), 0.5)
grid_b = material("grid_b", (0.095, 0.105, 0.15), 0.5)
amber = material("amber", (1.0, 0.55, 0.08), 0.35, emit=(1.0, 0.5, 0.05), strength=0.35)
amber_hi = material("amber_hi", (1.0, 0.8, 0.3), 0.3, emit=(1.0, 0.75, 0.2), strength=0.6)
white = material("white", (0.95, 0.96, 1.0), 0.3, emit=(0.9, 0.95, 1.0), strength=1.0)


def cube(loc, size, mat):
    bpy.ops.mesh.primitive_cube_add(size=1, location=loc)
    o = bpy.context.object
    o.scale = size
    o.data.materials.append(mat)
    bev = o.modifiers.new("bevel", "BEVEL")
    bev.width = 0.02
    bev.segments = 2
    return o


# The tile: a rounded slab.
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, -0.1))
tile = bpy.context.object
tile.scale = (3.0, 3.0, 0.2)
tile.data.materials.append(tile_m)
b = tile.modifiers.new("bevel", "BEVEL")
b.width = 0.12
b.segments = 6

# The checkered canvas grid.
N = 12
cell = 2.4 / N
for gy in range(N):
    for gx in range(N):
        x = (gx - (N - 1) / 2) * cell
        y = (gy - (N - 1) / 2) * cell
        cube((x, y, 0.012), (cell * 0.97, cell * 0.97, 0.024), grid_a if (gx + gy) % 2 else grid_b)

# The sprite: cubes with a lit top-left edge.
rows = len(HEART)
cols = len(HEART[0])
px = cell * 1.0
for r, line in enumerate(HEART):
    for c, ch in enumerate(line):
        if ch == ".":
            continue
        x = (c - (cols - 1) / 2) * px
        y = ((rows - 1) / 2 - r) * px
        edge = (r == 0 or HEART[r - 1][c] == ".") or (c == 0 or line[c - 1] == ".")
        cube((x, y, 0.09), (px * 0.94, px * 0.94, 0.14), amber_hi if edge else amber)

# The cursor: a white pixel outline square at the lower right.
cx, cy = 0.95, -0.95
t = 0.035
s = px * 1.0
for dx, dy, w, h in [(0, s / 2, s, t), (0, -s / 2, s, t), (s / 2, 0, t, s), (-s / 2, 0, t, s)]:
    cube((cx + dx, cy + dy, 0.2), (w, h, 0.06), white)

# Camera: from above and in front.
bpy.ops.object.camera_add(location=(0.0, -3.2, 5.6))
cam = bpy.context.object
cam.rotation_euler = (math.radians(31), 0, 0)
cam.data.type = "ORTHO"
cam.data.ortho_scale = 6.5
scene.camera = cam

# Lights.
bpy.ops.object.light_add(type="AREA", location=(-3, -3, 6))
key = bpy.context.object
key.data.energy = 700
key.data.size = 5
bpy.ops.object.light_add(type="AREA", location=(4, 2, 3))
fill = bpy.context.object
fill.data.energy = 150
fill.data.size = 4
fill.data.color = (0.6, 0.7, 1.0)

scene.render.engine = "CYCLES"
scene.cycles.device = "CPU"
scene.cycles.samples = SAMPLES
scene.cycles.use_denoising = True
scene.render.film_transparent = True
scene.view_settings.view_transform = "Standard"
scene.render.resolution_x = 128
scene.render.resolution_y = 128
scene.render.image_settings.file_format = "PNG"
scene.render.image_settings.color_mode = "RGBA"
scene.render.filepath = OUT
bpy.ops.render.render(write_still=True)
print("rendered", OUT)
