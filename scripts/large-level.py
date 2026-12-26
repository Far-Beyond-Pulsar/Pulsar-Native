"""Write a large level to measure streaming with.

    python scripts/large-level.py <project>/scene/large.level [--km 16] [--objects 200000]

The level is a square city, `--km` on a side: blocks of 125 m with streets
between them, each on four pieces of floor, with a pavement, four buildings and
small things in the street up to `--objects` in all. Everything is solid. A
camera flies down the middle street at `--speed`. The same arguments always write the
same level. It streams unless `--whole` is given.
"""

import argparse
import json
import random
import shutil
from pathlib import Path

# The cube of the engine's primitives is this many metres wide. Only native
# meshes stream, so the project gets a copy of it as one.
CUBE = 200.0
CUBE_SOURCE = Path(__file__).resolve().parents[1] / "plugins/vendor/meshes/component/primitives/SM_Cube.mesh"
CUBE_MESH = "assets/meshes/city_block.mesh"
# As the editor saves it: the engine fills in what a level leaves out when the
# mesh loads, and an object that differs from its level is never streamed out.
CUBE_SLOTS = {
    "slots": [
        {
            "source_material": 0,
            "name": "Material 1",
            "material_asset": "",
            "imported_surface": {
                "base_color": [0.800000011920929, 0.800000011920929, 0.800000011920929, 1.0],
                "roughness": 0.27216553688049316,
                "metallic": 1.0,
                "emissive": [0.0, 0.0, 0.0],
                "emissive_intensity": 1.0,
                "alpha": 1.0,
                "double_sided": False,
                "alpha_cutoff": None,
            },
            "surface_override": None,
        }
    ]
}
BLOCK = 125.0
STREET = 21.0
FLIGHT_HEIGHT = 12.0


def component(name, **data):
    return {"class_name": name, "enabled": True, "data": data}


def box(size):
    """A solid cube and the scale that gives it `size`, in metres."""
    return [
        component("StaticMeshComponent", mesh_asset=CUBE_MESH, material_slots=CUBE_SLOTS, movability="Static"),
        # A collider is in metres: the scale of its object does not change it.
        component("ColliderComponent", shape="Box", half_extents=[round(axis * 0.5, 3) for axis in size], layer="World"),
    ], [axis / CUBE for axis in size]


class Level:
    def __init__(self):
        self.objects = []
        self.components = {}
        self.children = {}

    def stand(self, name, x, z, size, ground=0.0):
        """A box of `size` that stands on `ground`."""
        components, scale = box(size)
        self.add(name, [x, ground + size[1] * 0.5, z], components, scale)

    def add(self, name, position, components, scale=(1.0, 1.0, 1.0), rotation=(0.0, 0.0, 0.0), parent=None):
        self.objects.append(
            {
                "id": name,
                "name": name,
                "object_type": "Empty",
                "transform": {
                    "position": [round(axis, 3) for axis in position],
                    "rotation": [round(axis, 2) for axis in rotation],
                    "scale": [round(axis, 6) for axis in scale],
                },
                "visible": True,
                "locked": False,
                "parent": parent,
                "children": [],
                "scene_path": f"{parent}/{name}" if parent else name,
                "props": {},
            }
        )
        if parent:
            self.children[parent].append(name)
        self.children[name] = self.objects[-1]["children"]
        self.components[name] = components


def build(arguments):
    # An even number of blocks, so that a street runs through the middle.
    across = max(2, round(arguments.km * 1000.0 / BLOCK / 2) * 2)
    side = across * BLOCK
    small = arguments.objects - 4 - across * across * 9
    if small < 0:
        raise SystemExit(f"a city this large needs {across * across * 9 + 4} objects")
    level = Level()
    start = [-side * 0.5 + 100.0, FLIGHT_HEIGHT, 0.0]
    level.add("sun", [0.0, 0.0, 0.0], [component("LightComponent", general={"light_type": "Directional"}, intensity={"intensity": 3.0})], rotation=(-48.0, -35.0, 0.0))
    level.add("sky", [0.0, 0.0, 0.0], [component("AtmosphereComponent")])
    level.add(
        "flight",
        start,
        [
            component("ColliderComponent", shape="Sphere", radius=0.5, layer="Props"),
            component(
                "RigidBodyComponent",
                body_type="Dynamic",
                mass=5.0,
                gravity_scale=0.0,
                can_sleep=False,
                linear_damping=0.0,
                linear_velocity=[arguments.speed, 0.0, 0.0],
                lock_rotation_x=True,
                lock_rotation_y=True,
                lock_rotation_z=True,
            ),
        ],
    )
    level.add("flight_camera", [0.0, 0.0, 0.0], [component("CameraComponent", far=20000.0)], rotation=(-8.0, -90.0, 0.0), parent="flight")
    chance = random.Random(arguments.seed)
    inside = BLOCK - STREET
    for block in range(across * across):
        name = f"block_{block // across}_{block % across}"
        x, z = ((n + 0.5 - across * 0.5) * BLOCK for n in (block // across, block % across))
        quarters = [(east, south) for east in (-1, 1) for south in (-1, 1)]
        for number, (east, south) in enumerate(quarters):
            quarter = BLOCK * 0.5
            level.stand(f"{name}_floor_{number}", x + east * quarter * 0.5, z + south * quarter * 0.5, [quarter, 1.0, quarter], -1.0)
        level.stand(f"{name}_pavement", x, z, [inside, 0.2, inside])
        for number, (east, south) in enumerate(quarters):
            size = [chance.uniform(25.0, 42.0), chance.uniform(9.0, 60.0), chance.uniform(25.0, 42.0)]
            level.stand(f"{name}_building_{number}", x + east * inside * 0.23, z + south * inside * 0.23, size, 0.2)
        # What is left is shared out evenly; it stands along the pavement's edge.
        share = small * (block + 1) // (across * across) - small * block // (across * across)
        for number in range(share):
            along, off = chance.uniform(-0.48, 0.48) * inside, chance.choice((-0.48, 0.48)) * inside
            off = (along, off) if chance.random() < 0.5 else (off, along)
            size = [chance.uniform(0.3, 1.5), chance.uniform(0.8, 6.0), chance.uniform(0.3, 1.5)]
            level.stand(f"{name}_small_{number}", x + off[0], z + off[1], size, 0.2)

    return {
        "version": "2.2",
        "objects": level.objects,
        "components": level.components,
        "metadata": {},
        "world_settings": {
            "gravity": [0.0, -9.81, 0.0],
            "physics_enabled": True,
            "level_streaming": not arguments.whole,
        },
        "editor": {"camera": {"position": start, "yaw": -1.5708, "pitch": -0.26}},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("level", type=Path)
    parser.add_argument("--km", type=float, default=16.0)
    parser.add_argument("--objects", type=int, default=200_000)
    parser.add_argument("--speed", type=float, default=100.0, help="metres a second")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--whole", action="store_true", help="do not stream it")
    arguments = parser.parse_args()
    level = build(arguments)
    arguments.level.parent.mkdir(parents=True, exist_ok=True)
    arguments.level.write_text(json.dumps(level, separators=(",", ":")), encoding="utf-8")
    mesh = arguments.level.resolve().parents[1] / CUBE_MESH
    mesh.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(CUBE_SOURCE, mesh)
    size = arguments.level.stat().st_size / 1e6
    print(f"{arguments.level}: {len(level['objects'])} objects, {size:.0f} MB")


if __name__ == "__main__":
    main()
