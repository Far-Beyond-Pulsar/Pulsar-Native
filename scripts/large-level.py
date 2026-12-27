"""Write a large level to measure streaming with.

    python scripts/large-level.py <project>/scene/large.level [--world flat] [--km 16] [--objects 200000]

`--world flat` is a square city, `--km` on a side: blocks of 125 m with streets
between them, each on four pieces of floor, with a pavement, four buildings and
small things in the street up to `--objects` in all. Everything is solid. A
camera flies down the middle street at `--speed`.

`--world players` is the same city with a player character on the middle street
in place of the camera, for a server and its clients (`--listen`, `--connect`).
All players start there, beside each other.

`--world planets` has two voxel planets, `--distance` km between their middles.
The first stands still. The second moves and turns. Each carries a city of
`--km` on a side with half of the objects, on a deck that follows its curve
above the terrain. A camera flies straight from the one deck to the other and
arrives after `--seconds`; it does not stop there, so end the run then.

The same arguments always write the same level. It streams unless `--whole` is
given.
"""

import argparse
import json
import math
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
PLAYER = "plugins/Gameplay/classes/PlayerCharacter.class/graph_save.json"
BLOCK = 125.0
STREET = 21.0
FLIGHT_HEIGHT = 12.0
# The planets: metres, metres a second and radians a second.
STILL_RADIUS = 6_371_000.0
MOVING_RADIUS = 1_737_400.0
MOVING_VELOCITY = (0.0, 0.0, 1000.0)
MOVING_SPIN = 1e-4
# How far a deck is above its planet's radius: over most of the terrain.
DECK = 2000.0


def component(name, **data):
    return {"class_name": name, "enabled": True, "data": data}


def box(size):
    """A solid cube and the scale that gives it `size`, in metres."""
    return [
        component("StaticMeshComponent", mesh_asset=CUBE_MESH, material_slots=CUBE_SLOTS, movability="Static"),
        # A collider is in metres: the scale of its object does not change it.
        component("ColliderComponent", shape="Box", half_extents=[round(axis * 0.5, 3) for axis in size], layer="World"),
    ], [axis / CUBE for axis in size]


def unit(v):
    length = math.hypot(*v)
    return [axis / length for axis in v]


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def along(start, *steps):
    """`start` and each direction of `steps` as many times as it says."""
    return [axis + sum(times * way[n] for times, way in steps) for n, axis in enumerate(start)]


def turned(v, angle):
    """`v` turned about the Y axis, as a body that spins at +Y turns."""
    cos, sin = math.cos(angle), math.sin(angle)
    return [cos * v[0] + sin * v[2], v[1], cos * v[2] - sin * v[0]]


def facing(right, up, back):
    """The rotation of an object with these axes: yaw, then pitch, then roll."""
    pitch = math.asin(max(-1.0, min(1.0, -back[1])))
    return [math.degrees(angle) for angle in (pitch, math.atan2(back[0], back[2]), math.atan2(right[1], up[1]))]


class Flat:
    """Where a city stands on level ground."""

    parent = None

    def place(self, x, y, z):
        return [x, y, z], (0.0, 0.0, 0.0)


class Deck:
    """Where a city stands on a planet: `up` is its middle, seen from the planet's."""

    def __init__(self, up, radius, parent=None):
        self.up, self.radius, self.parent = up, radius, parent
        self.east = unit(cross([0.0, 1.0, 0.0] if abs(up[1]) < 0.9 else [1.0, 0.0, 0.0], up))
        self.south = cross(self.east, up)

    def place(self, x, y, z):
        up = unit(along(self.up, (x / self.radius, self.east), (z / self.radius, self.south)))
        south = unit(cross(self.east, up))
        return along([0.0] * 3, (self.radius + y, up)), facing(cross(up, south), up, south)


class Level:
    def __init__(self):
        self.objects = []
        self.components = {}
        self.children = {}

    def stand(self, ground, name, x, z, size, height=0.0):
        """A box of `size` that stands on `ground`, `height` above it."""
        components, scale = box(size)
        position, rotation = ground.place(x, height + size[1] * 0.5, z)
        self.add(name, position, components, scale, rotation, ground.parent)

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


def blocks_across(km):
    # An even number of blocks, so that a street runs through the middle.
    return max(2, round(km * 1000.0 / BLOCK / 2) * 2)


def city(level, ground, across, objects, chance, prefix=""):
    """`across` blocks on a side, with `objects` in all."""
    small = objects - across * across * 9
    if small < 0:
        raise SystemExit(f"a city this large needs {across * across * 9} objects, not {objects}")
    inside = BLOCK - STREET
    for block in range(across * across):
        name = f"{prefix}block_{block // across}_{block % across}"
        x, z = ((n + 0.5 - across * 0.5) * BLOCK for n in (block // across, block % across))
        quarters = [(east, south) for east in (-1, 1) for south in (-1, 1)]
        for number, (east, south) in enumerate(quarters):
            quarter = BLOCK * 0.5
            level.stand(ground, f"{name}_floor_{number}", x + east * quarter * 0.5, z + south * quarter * 0.5, [quarter, 1.0, quarter], -1.0)
        level.stand(ground, f"{name}_pavement", x, z, [inside, 0.2, inside])
        for number, (east, south) in enumerate(quarters):
            size = [chance.uniform(25.0, 42.0), chance.uniform(9.0, 60.0), chance.uniform(25.0, 42.0)]
            level.stand(ground, f"{name}_building_{number}", x + east * inside * 0.23, z + south * inside * 0.23, size, 0.2)
        # What is left is shared out evenly; it stands along the pavement's edge.
        share = small * (block + 1) // (across * across) - small * block // (across * across)
        for number in range(share):
            along, off = chance.uniform(-0.48, 0.48) * inside, chance.choice((-0.48, 0.48)) * inside
            off = (along, off) if chance.random() < 0.5 else (off, along)
            size = [chance.uniform(0.3, 1.5), chance.uniform(0.8, 6.0), chance.uniform(0.3, 1.5)]
            level.stand(ground, f"{name}_small_{number}", x + off[0], z + off[1], size, 0.2)


def light(level):
    level.add("sun", [0.0, 0.0, 0.0], [component("LightComponent", general={"light_type": "Directional"}, intensity={"intensity": 3.0})], rotation=(-48.0, -35.0, 0.0))
    level.add("sky", [0.0, 0.0, 0.0], [component("AtmosphereComponent")])


def drifting(velocity, spin=(0.0, 0.0, 0.0), **more):
    """A body that nothing pulls and nothing slows down."""
    return component(
        "RigidBodyComponent",
        body_type="Dynamic",
        mass=5.0,
        gravity_scale=0.0,
        can_sleep=False,
        linear_damping=0.0,
        linear_velocity=list(velocity),
        **({"angular_damping": 0.0, "angular_velocity": list(spin)} if any(spin) else {}),
        **more,
    )


def flight(level, start, velocity, looks, far):
    held = {f"lock_rotation_{axis}": True for axis in "xyz"}
    level.add("flight", start, [component("ColliderComponent", shape="Sphere", radius=0.5, layer="Props"), drifting(velocity, **held)])
    level.add("flight_camera", [0.0, 0.0, 0.0], [component("CameraComponent", far=far)], rotation=looks, parent="flight")


def flat(level, arguments, chance):
    across = blocks_across(arguments.km)
    start = [-across * BLOCK * 0.5 + 100.0, FLIGHT_HEIGHT, 0.0]
    light(level)
    settings = {}
    if arguments.world == "players":
        start = [0.0, 2.0, 0.0]
        settings = {"player_character_blueprint": PLAYER, "player_start": start}
    else:
        flight(level, start, [arguments.speed, 0.0, 0.0], (-8.0, -90.0, 0.0), 20000.0)
    city(level, Flat(), across, arguments.objects - len(level.objects), chance)
    return start, settings


def planet(radius, gravity, seed):
    return component("VoxelTerrainComponent", enabled=True, voxel_size=0.1, editable=True, source_revision=0, shape="Sphere", planet_radius=radius, generator_id="helio.terrain", generator_version=1, seed=seed, gravity=gravity)


def planets(level, arguments, chance):
    """The first planet's middle is the middle of the world."""
    first = [arguments.distance * 1000.0, 0.0, 0.0]
    # Where the second one is when the flight arrives, and how far it has turned.
    then = along(first, (arguments.seconds, MOVING_VELOCITY))
    out = unit(then)
    start = along([0.0] * 3, (STILL_RADIUS + DECK + FLIGHT_HEIGHT, out))
    end = along(then, (-(MOVING_RADIUS + DECK + FLIGHT_HEIGHT), out))
    if math.hypot(*then) < STILL_RADIUS + MOVING_RADIUS + 4.0 * DECK:
        raise SystemExit("the planets are too close together")
    velocity = [(b - a) / arguments.seconds for a, b in zip(start, end)]
    landing = turned([-axis for axis in out], -MOVING_SPIN * arguments.seconds)

    light(level)
    level.add("still_planet", [0.0, 0.0, 0.0], [planet(STILL_RADIUS, 9.81, 75)])
    level.add("moving_planet", first, [planet(MOVING_RADIUS, 1.62, 76), drifting(MOVING_VELOCITY, (0.0, MOVING_SPIN, 0.0))])
    back = [-axis for axis in out]
    right = unit(cross([0.0, 1.0, 0.0], back))
    flight(level, start, velocity, facing(right, cross(back, right), back), 1e8)
    across, left = blocks_across(arguments.km), arguments.objects - len(level.objects)
    # What stands on the still planet is no child of it, and what is on the
    # moving one is, so that it goes along.
    city(level, Deck(out, STILL_RADIUS + DECK), across, left // 2, chance, "still_")
    city(level, Deck(landing, MOVING_RADIUS + DECK, "moving_planet"), across, left - left // 2, chance, "moving_")
    print(f"the flight goes at {math.hypot(*velocity) / 1000.0:.1f} km/s and arrives after {arguments.seconds:g} s")
    return start, {}


def build(arguments):
    level = Level()
    chance = random.Random(arguments.seed)
    start, settings = (planets if arguments.world == "planets" else flat)(level, arguments, chance)
    return {
        "version": "2.2",
        "objects": level.objects,
        "components": level.components,
        "metadata": {},
        "world_settings": {
            "gravity": [0.0, -9.81, 0.0],
            "physics_enabled": True,
            "level_streaming": not arguments.whole,
            **settings,
        },
        "editor": {"camera": {"position": start, "yaw": -1.5708, "pitch": -0.26}},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("level", type=Path)
    parser.add_argument("--world", choices=("flat", "players", "planets"), default="flat")
    parser.add_argument("--km", type=float, help="a side of the city (default 16, on a planet 4)")
    parser.add_argument("--objects", type=int, default=200_000)
    parser.add_argument("--speed", type=float, default=100.0, help="metres a second")
    parser.add_argument("--distance", type=float, default=20_000.0, help="km between the planets")
    parser.add_argument("--seconds", type=float, default=180.0, help="how long the flight between the planets takes")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--whole", action="store_true", help="do not stream it")
    arguments = parser.parse_args()
    if arguments.km is None:
        arguments.km = 4.0 if arguments.world == "planets" else 16.0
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
