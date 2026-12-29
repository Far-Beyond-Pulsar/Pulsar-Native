"""Throwaway: three levels for Plugin_Physics PR 68. Usage: mkships.py <checkout> <project>"""
import json, os, sys, uuid
SRC, OUT = sys.argv[1], sys.argv[2]
base = json.load(open(SRC + "/assets/examples/physics_playground/scene/default.level", encoding="utf8"))
keep = {o["id"]: o for o in base["objects"]}
PROBE, WATCH = "5b0f2c10-0000-4000-8000-000000000001", "5b0f2c10-0000-4000-8000-000000000002"

def comp(name, **data): return {"class_name": name, "enabled": True, "data": data}
def mesh(rgb): return comp("StaticMeshComponent", mesh_asset="meshes/primitives/SM_Cube.fbx", movability="Movable",
    legacy_material_override={"base_color": [*rgb, 1.0], "metallic": 0.0, "roughness": 0.8, "emissive_color": [0, 0, 0], "emissive_intensity": 0.0, "alpha": 1.0})
def box(half, center=(0, 0, 0)): return comp("ColliderComponent", enabled=True, shape="Box", center=list(center), half_extents=list(half))
def body(kind, **k): return comp("RigidBodyComponent", enabled=True, body_type=kind, can_sleep=False, **k)
def probe(label, every=0.5): return comp("ClassInstance", **{"class": PROBE, "class_name": "Probe", "variable_overrides": {"label": label, "every": every}})
def watch(label): return comp("ClassInstance", **{"class": WATCH, "class_name": "GridWatch", "variable_overrides": {"label": label}})

class Level:
    def __init__(s): s.objects = [json.loads(json.dumps(keep[i])) for i in ("sun", "sky", "spectator_camera")]
    def add(s, name, at, comps, parent=None, scale=(1, 1, 1)):
        i = name.lower().replace(" ", "_")
        for n, c in enumerate(comps): c["index"] = n
        s.objects.append({"id": i, "name": name, "object_type": "Empty", "transform": {"position": list(map(float, at)), "rotation": [0.0, 0.0, 0.0], "scale": list(map(float, scale))},
            "visible": True, "locked": False, "parent": parent, "children": [], "scene_path": name, "props": {}, "component_instances": comps})
        if parent: next(o for o in s.objects if o["id"] == parent)["children"].append(i)
        return i
    def block(s, name, at, half, rgb, extra=(), parent=None, collider=True):
        return s.add(name, at, [mesh(rgb), *([box(half)] if collider else []), *extra], parent, [h / 100 for h in half])
    def save(s, name, cam, pitch):
        c = next(o for o in s.objects if o["id"] == "spectator_camera"); c["transform"]["position"] = list(map(float, cam)); c["transform"]["rotation"] = [float(pitch), 0.0, 0.0]
        d = {"version": base["version"], "objects": s.objects, "world_settings": base["world_settings"], "metadata": {}, "editor": {"camera": {"position": list(map(float, cam)), "yaw": 0.0, "pitch": pitch * 3.14159 / 180}}}
        os.makedirs(OUT + "/scene", exist_ok=True); json.dump(d, open(f"{OUT}/scene/{name}.level", "w", encoding="utf8"), indent=1)

LOCK = dict(lock_rotation_x=True, lock_rotation_y=True, lock_rotation_z=True, lock_position_x=True, lock_position_y=True)
def ship(L, name, at, velocity, half=(5, 8), gravity="Own", rgb=(0.35, 0.45, 0.6), mass=50000.0, volume=None, watcher=True):
    """A flat ship: the root has the body, the grid and a hull below; the deck under it is the inside."""
    c, h = volume or ((0, 3, 0), (half[0] + 0.5, 3.4, half[1] + 0.5))
    s = L.add(name, at, [box((half[0], 0.4, half[1]), (0, -1.2, 0)), body("Dynamic", mass=mass, gravity_scale=0.0, linear_velocity=list(velocity), **LOCK),
        comp("PhysicsGridComponent", enabled=True, center=list(c), half_extents=list(h), margin=0.25, gravity=gravity, gravity_vector=[0.0, -9.81, 0.0]), *([watch(name)] if watcher else [probe(name)])])
    L.block(name + " Deck", (0, -0.2, 0), (half[0], 0.2, half[1]), rgb, parent=s)
    return s
WOOD, RED, POST = (0.72, 0.5, 0.26), (0.75, 0.15, 0.1), (0.9, 0.75, 0.1)
def crate(L, name, at, parent=None, rgb=WOOD, extra=(), every=0.5, mass=20.0, **more):
    return L.block(name, at, (0.5, 0.5, 0.5), rgb, [body("Dynamic", mass=mass, **more), *extra, probe(name, every)], parent)
def fixed(to, a, b): return comp("JointComponent", kind="Fixed", connected_object=to, anchor=list(map(float, a)), connected_anchor=list(map(float, b)))

# (a) the ship sails off at 3 m/s along -Z; the red crate under it is tied to a bollard on the dock
L = Level()
L.block("Dock", (15.5, -0.5, 0), (10, 0.5, 12), (0.45, 0.45, 0.42), [body("Static")])
L.block("Dock Bollard", (6.5, 0.6, 0), (0.3, 0.6, 0.3), POST, [body("Static"), probe("Dock Bollard")])
s = ship(L, "Ship", (0, 0, 0), (0, 0, -3))
crate(L, "Tied Crate", (4, 0.6, 0), s, RED, [fixed("Dock Bollard", (1.25, 0, 0), (-1.25, 0, 0))])
crate(L, "Loose Crate", (-2, 0.5, 2), s)
L.block("Dock Bollard 2", (6.5, 0.6, 5), (0.3, 0.6, 0.3), POST, [body("Static"), probe("Dock Bollard 2")])
crate(L, "Tied Root Crate", (4, 0.6, 5), None, (0.2, 0.6, 0.25), [fixed("Dock Bollard 2", (1.25, 0, 0), (-1.25, 0, 0))])
L.block("Dock Bollard 3", (6.5, 0.6, -5), (0.3, 0.6, 0.3), POST, [body("Static"), probe("Dock Bollard 3")])
crate(L, "Tied Smooth Crate", (4, 0.6, -5), s, (0.55, 0.2, 0.6), [fixed("Dock Bollard 3", (1.25, 0, 0), (-1.25, 0, 0))], smooth_motion=True)
L.save("a_dock", (4, 14, 26), -27)

# (b) the rover (own grid, four hinged wheels) rolls at 8 m/s into a carrier that goes at 2 m/s
L = Level()
L.block("Ground", (0, -0.5, -10), (30, 0.5, 50), (0.42, 0.44, 0.4), [body("Static")])
s = ship(L, "Carrier", (0, 0, -20), (0, 0, -1), (6, 15), mass=200000.0, volume=((0, 3, 0), (6.5, 3.4, 12)))
for n, at, half in (("Left Wall", (-6, 1, 0), (0.2, 1, 15)), ("Right Wall", (6, 1, 0), (0.2, 1, 15)), ("Front Wall", (0, 1, -15), (6, 1, 0.2))): L.block("Carrier " + n, at, half, (0.3, 0.38, 0.5), parent=s)
roll = dict(linear_velocity=[0.0, 0.0, -12.0], linear_damping=0.25)
L.add("Rover", (0, 0.8, 12), [mesh(RED), box((0.9, 0.3, 1.6)), body("Dynamic", mass=1000.0, **roll),
    comp("PhysicsGridComponent", enabled=True, center=[0.0, 0.9, 0.0], half_extents=[0.8, 0.6, 1.2], margin=0.1, gravity="Outer"), watch("Rover")], None, (0.009, 0.003, 0.016))
for n, x, z in (("Wheel FL", -1.15, -1.2), ("Wheel FR", 1.15, -1.2), ("Wheel RL", -1.15, 1.2), ("Wheel RR", 1.15, 1.2)):
    L.add(n, (x, 0.45, 12 + z), [mesh((0.08, 0.08, 0.08)), comp("ColliderComponent", enabled=True, shape="Cylinder", radius=0.45, height=0.3, axis="X"),
        body("Dynamic", mass=30.0, angular_velocity=[-26.7, 0.0, 0.0], **roll), comp("JointComponent", kind="Hinge", connected_object="Rover", anchor=[0.0, 0.0, 0.0], connected_anchor=[x, -0.35, float(z)], axis=[1.0, 0.0, 0.0]), probe(n)], None, (0.0015, 0.0032, 0.0032))
L.save("b_rover", (0, 20, 30), -28)

# (c) two ships side by side at the same speed, a crate in each, the crates joined: weightless near the camera, with gravity behind
L = Level()
for tag, z, g, y in (("Free", 0, "Weightless", 1.5),):
    a, b = (ship(L, f"{tag} Ship {k}", (x, 0, z), (0, 0, -2), (5.3, 6), g, c) for k, x, c in (("A", -6, (0.35, 0.45, 0.6)), ("B", 6, (0.4, 0.58, 0.42))))
    crate(L, f"{tag} Crate A", (5.0, y, 0), a, RED, [fixed(f"{tag} Crate B", (1, 0, 0), (-1, 0, 0))], 0.0)
    crate(L, f"{tag} Crate B", (-5.0, y, 0), b, WOOD, (), 0.0)
    crate(L, f"{tag} Crate C", (0.0, y, 3), a, POST, (), 0.0)
crate(L, "Smooth Crate A", (5.0, 1.5, -2), "free_ship_a", (0.55, 0.2, 0.6), [fixed("Smooth Crate B", (1, 0, 0), (-1, 0, 0))], 0.0, smooth_motion=True)
crate(L, "Smooth Crate B", (-5.0, 1.5, -2), "free_ship_b", (0.2, 0.5, 0.65), (), 0.0, smooth_motion=True)
crate(L, "Root Crate A", (-1, 1.5, -4), None, RED, [fixed("Root Crate B", (1, 0, 0), (-1, 0, 0))], 0.0)
crate(L, "Root Crate B", (1, 1.5, -4), None, WOOD, (), 0.0)
L.save("c_two_ships", (0, 16, 20), -32)

for name, guid, code in (("Probe", PROBE, """// Writes where the object is, every so many seconds (0: every tick).
export default class Probe extends ScriptClass {
    label: string = "?";
    every: number = 0.5;
    next: number = 0.0;

    tick(delta: number): void {
        if (this.time < this.next) { return; }
        this.next = this.time + this.every;
        let p: Vec3 = Transform.of(this.entity).position;
        std.println("PROBE|" + (this.time as string) + "|" + this.label + "|" + (p.x as string) + "|" + (p.y as string) + "|" + (p.z as string));
    }
}
"""), ("GridWatch", WATCH, """// Writes where the ship is, and who comes into its grid and who leaves.
export default class GridWatch extends ScriptClass {
    label: string = "?";
    entered: int = 0;
    gone: int = 0;
    @ownComponent grid!: PhysicsGridComponent;

    tick(delta: number): void {
        let p: Vec3 = Transform.of(this.entity).position;
        std.println("PROBE|" + (this.time as string) + "|" + this.label + "|" + (p.x as string) + "|" + (p.y as string) + "|" + (p.z as string));
    }

    who(other: Entity): string {
        NAMES
        return "someone else";
    }

    @onComponent("grid", "physics::PhysicsGridComponent.entered")
    on_entered(object: Entity, component: Entity, other: Entity): void {
        this.entered += 1;
        std.println("GRID|" + (this.time as string) + "|" + this.label + "|entered|" + this.who(other) + "|" + (this.entered as string));
    }

    @onComponent("grid", "physics::PhysicsGridComponent.left")
    on_left(object: Entity, component: Entity, other: Entity): void {
        this.gone += 1;
        std.println("GRID|" + (this.time as string) + "|" + this.label + "|left|" + this.who(other) + "|" + (this.gone as string));
    }
}
""")):
    names = ["Tied Smooth Crate", "Smooth Crate A", "Smooth Crate B", "Tied Root Crate", "Root Crate A", "Root Crate B", "Dock Bollard", "Tied Crate", "Loose Crate", "Rover", "Wheel FL", "Wheel FR", "Wheel RL", "Wheel RR"] + [f"{t} Crate {k}" for t in ("Free", "Heavy") for k in "ABC"]
    code = code.replace("NAMES", "\n        ".join(f'if (other == world.find_by_name("{n}")) {{ return "{n}"; }}' for n in names))
    d = f"{OUT}/src/classes/{name}"; os.makedirs(d, exist_ok=True); open(d + "/class.ts", "w", encoding="utf8", newline="\n").write(code); json.dump({"class_id": guid}, open(d + "/class.json", "w"))
open(OUT + "/Pulsar.toml", "w").write('[project]\nname = "Packages Grids Ships"\nversion = "0.1.0"\n')
print("levels:", os.listdir(OUT + "/scene"))
