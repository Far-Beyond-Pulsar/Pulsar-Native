#!/usr/bin/env python3
"""Writes the engine's primitive meshes (assets/meshes/primitives/SM_*.fbx).

The shapes are Blender's built-in primitives at their default sizes, so the
files are made here and nobody else's work is in them. Run with Blender's
Python (`pip install bpy`) from anywhere: `python scripts/make_primitives.py`.
"""

from pathlib import Path

import bpy

OUT = Path(__file__).resolve().parent.parent / "assets" / "meshes" / "primitives"

SHAPES = {
    "Cube": bpy.ops.mesh.primitive_cube_add,
    "Cylinder": bpy.ops.mesh.primitive_cylinder_add,
    "Plane": bpy.ops.mesh.primitive_plane_add,
    "Sphere": bpy.ops.mesh.primitive_uv_sphere_add,
    "Torus": bpy.ops.mesh.primitive_torus_add,
}


def main():
    for name, add in SHAPES.items():
        bpy.ops.wm.read_factory_settings(use_empty=True)
        add()
        shape = bpy.context.active_object
        shape.name = shape.data.name = name
        bpy.ops.object.shade_smooth()
        if name == "Cube":
            shape.data.materials.append(bpy.data.materials.new("Material"))
        bpy.ops.export_scene.fbx(filepath=str(OUT / f"SM_{name}.fbx"), use_selection=True)


if __name__ == "__main__":
    main()
