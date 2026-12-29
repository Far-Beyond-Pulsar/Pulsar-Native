"""Writes the bucket project (blog item 1): a pond in voxel ground, a hill with a groove beside it, and a player who carries water up.
make_bucket.py [out dir]. Standard library only. The ground, sky and grass settings come from assets/examples/voxel_building."""
import json, math, os, sys, uuid

SLOT = "D:/pulsar-builds/slots/1"
OUT = sys.argv[1] if len(sys.argv) > 1 else "D:/pulsar-builds/jobs/blog-pictures/bucket"
src = json.load(open(f"{SLOT}/assets/examples/voxel_building/scene/default.level", encoding="utf-8"))
SO = {o["id"]: o for o in src["objects"]}; SC = src["components"]

def write(path, text):
    path = os.path.join(OUT, path); os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f: f.write(text)

def obj(i, name, p, r=(0, 0, 0), s=(1, 1, 1), parent=None, kind="Empty"):
    return dict(id=i, name=name, object_type=kind, transform=dict(position=list(map(float, p)), rotation=list(map(float, r)), scale=list(map(float, s))),
                parent=parent, visible=True, locked=False, props={})
def comp(n, d): return dict(class_name=n, enabled=True, data=d)
def edit(c, r, op, m=0, shape="Sphere", h=0.0): return dict(center=[float(v) for v in c], radius=float(r), shape=shape, op=op, material=m, height=float(h))

# --- the ground -------------------------------------------------------------------------------------------------
GRASS, DIRT, STONE = 1, 2, 3
HX, HZ, HR, HY = 0.25, -16.0, 23.0, -20.0          # the hill: a big ball, its top 3 m above the plain
def hill(x, z): return max(0.0, HY + math.sqrt(max(0.0, HR * HR - (x - HX) ** 2 - (z - HZ) ** 2)))
edits = [edit((HX, HY, HZ), HR, "Add", GRASS)]
edits += [edit((0, -1.0, 0), 3.0, "Remove", 0, "Cube")]                          # the pit: 6 x 6 m, 4 m deep
POUR_Z = -12.75
POOL = None                                           # a column to sink 0.1 m as a pool; none: the water runs on to the pond
z = POUR_Z
path = []
while z < -2.6: path.append(z); z += 0.25
edits += [edit((HX, hill(HX, z) - 0.05, z), 0.95, "Paint", DIRT) for z in path[::2]]   # bare earth along the groove: grass would hide the water
# the groove: one water column (0.5 m) wide and flat inside each column, so that a thin sheet of water lies on the voxels and not under them
beds = []
for k in range(-26, -6):                              # columns z = k/2 .. k/2 + 0.5
    zc = k * 0.5 + 0.25; b = math.floor((hill(HX, zc) - 0.1) * 10 + 1e-6) / 10
    if beds: b = min(b, beds[-1][1])
    if k == POOL: b = round(b - 0.2, 1)
    beds.append((zc, b)) if k != POOL else beds.append((zc, b))
for i, (zc, b) in enumerate(beds):
    if i and POOL is not None and beds[i - 1][0] == POOL * 0.5 + 0.25: b = beds[i] = (zc, round(beds[i - 1][1] + 0.1, 1)); b = b[1]
    edits += [edit((HX, round(b + 0.25, 3), zc), 0.25, "Remove", 0, "Cube"), edit((HX, round(b + 0.65, 3), zc), 0.25, "Remove", 0, "Cube")]
edits += [edit((HX, round(b - 0.05, 3), zc), 0.35, "Paint", 40, "Cube") for zc, b in beds]   # lined with dark stone: water shows on it
edits += [edit((2.0, hill(2.0, z) - 0.1, z), 0.6, "Paint", DIRT) for z in path[::2]]   # a trodden path beside it

ground = [json.loads(json.dumps(c)) for c in SC["voxel_ground"]]
for c in ground:
    if c["class_name"] == "VoxelTerrainComponent": c["data"].update(voxel_size=0.1, features=[], materials=[dict(material='40', name='Dark Slate', restyle=True, colour=[0.022, 0.026, 0.032, 1.0], roughness=0.7)], edits=dict(edits=edits))

# --- the bucket: staves, hoops and a handle from the engine's cube, a disc of water from its sphere -----------------
def mesh(asset, color, rough=0.75, metal=0.0):
    return comp("StaticMeshComponent", dict(mesh_asset=f"meshes/primitives/{asset}.fbx", movability="Movable",
        legacy_material_override=dict(base_color=[*color, 1.0], metallic=metal, roughness=rough, emissive_color=[0, 0, 0], emissive_intensity=0.0, alpha=1.0)))
U = 0.005                                             # the primitives are 200 units wide
objects, components = [], {}
def add(o, *cs): objects.append(o); components[o["id"]] = list(cs)
H, RT, RB, N = 0.38, 0.215, 0.175, 18                 # metres: about 45 litres to the brim
add(obj("bucket", "Bucket", (0, -50, 0)))
lean = math.degrees(math.atan2(RT - RB, H)); RM = (RT + RB) / 2
WOOD = [(0.42, 0.26, 0.13), (0.36, 0.215, 0.10), (0.47, 0.30, 0.155)]
for i in range(N):
    a = 2 * math.pi * i / N; w = 2 * math.pi * RT / N * 1.02
    add(obj(f"stave{i}", f"Stave {i}", (RM * math.sin(a), H / 2, RM * math.cos(a)), (lean, math.degrees(a), 0), (w * U, H * U, 0.018 * U), "bucket"), mesh("SM_Cube", WOOD[i * 7 % 3]))
    for k, y in enumerate((0.07, 0.29)):
        r = RB + (RT - RB) * y / H + 0.011
        add(obj(f"hoop{k}_{i}", f"Hoop {k} {i}", (r * math.sin(a), y, r * math.cos(a)), (lean, math.degrees(a), 0), (2 * math.pi * r / N * 1.03 * U, 0.03 * U, 0.006 * U), "bucket"),
            mesh("SM_Cube", (0.23, 0.24, 0.26), 0.4, 0.9))
add(obj("bucket_floor", "Bucket Floor", (0, 0.012, 0), (0, 0, 0), (2 * RB * U, 0.02 * U, 2 * RB * U), "bucket"), mesh("SM_Sphere", (0.30, 0.18, 0.09)))
add(obj("bucket_water", "Bucket Water", (0, 0.012, 0), (0, 0, 0), (0.0001 * U,) * 3, "bucket"), mesh("SM_Sphere", (0.05, 0.20, 0.27), 0.05))
M = 11
for i in range(M):                                    # the handle, hanging over the back rim
    a = math.pi * (i + 0.5) / M; r = RT + 0.012
    add(obj(f"handle{i}", f"Handle {i}", (r * math.cos(a), H - 0.03 + r * 0.55 * math.sin(a), r * 0.80 * math.sin(a)), (0, 0, math.degrees(a) + 90), (math.pi * r / M * 1.15 * U, 0.012 * U, 0.012 * U), "bucket"),
        mesh("SM_Cube", (0.23, 0.24, 0.26), 0.4, 0.9))

# --- the level ---------------------------------------------------------------------------------------------------
def keep(i, *cs): objects.append(dict(SO[i])); components[i] = list(cs) if cs else SC[i]
keep("voxel_ground", *ground); keep("voxel_sun"); keep("post_process"); keep("meadow")
next(o for o in objects if o["id"] == "voxel_sun")["transform"] = dict(position=[0.0] * 3, rotation=[48.0, 4.0, 0.0], scale=[1.0] * 3)
WATER_Y = -0.35
add(obj("pond", "Pond", (0, WATER_Y, 0)), comp("FluidBodyComponent", dict(enabled=True, fluid="water", size=[6.0, 6.0], depth=3.6, endless=False)))
START = (HX, 1.0, -3.75)
add(obj("player", "Player", START), comp("ClassInstance", {"class": "", "class_name": "Carrier"}))
for o in objects:
    o['scene_path'] = (next(q['name'] for q in objects if q['id'] == o['parent']) + '/' if o.get('parent') else '') + o['name']; o['children'] = [c['id'] for c in objects if c.get('parent') == o['id']]
level = dict(version="2.2", objects=objects, components=components, metadata={}, world_settings=dict(src["world_settings"], fluids_as_blocks=False),
             editor=dict(camera=dict(position=[7.0, 4.5, 4.0], yaw=0.65, pitch=-0.3)))
for k in ("player_character_blueprint", "player_start"): level["world_settings"].pop(k, None)
write("scene/default.level", json.dumps(level, indent=1)); write("scene/pond7.level", json.dumps(level, indent=1))
write("Pulsar.toml", '# Blog picture: water carried from a pond up a hill in a bucket.\n[project]\nname = "Bucket"\nversion = "0.1.0"\nengine_version = "nightly"\n')
write("Pulsar/project.json", json.dumps(dict(startup_level="scene/default.level", levels=[])))

# --- the words on screen ------------------------------------------------------------------------------------------
write("ui/Hud.widget", json.dumps(dict(format=1, id="6f1d2c3a-0a11-4b7e-9c10-0000000b0001", design_size=[1920, 1080],
    parameters=[dict(id=1, name="Litres", type="text", default="", targets=[dict(node=4, prop="text")]),
                dict(id=2, name="Doing", type="text", default="", targets=[dict(node=3, prop="text")]),
                dict(id=3, name="Share", type="number", default=0.0, targets=[dict(node=5, prop="percent")])],
    next_node_id=6, next_param_id=4,
    root=dict(id=1, name="Root", kind="canvas", children=[dict(id=2, name="Box", kind="vertical_box",
        slot=dict(anchor_min=[0, 0], anchor_max=[0, 0], offsets=[64, 112, 760, 230], alignment=[0, 0]),
        children=[dict(id=3, name="Doing", kind="text", props=dict(text="", font_size=44, weight="semibold", color="#ffffff", outline_color="#000000a0", outline_width=3)),
                  dict(id=4, name="Litres", kind="text", props=dict(text="", font_size=84, weight="bold", color="#ffffff", outline_color="#000000a0", outline_width=4)),
                  dict(id=5, name="Bar", kind="progress_bar", props=dict(percent=0.0, fill_color="#4ab4e6", back_color="#10141ab0", thickness=26, corner_radius=6), slot=dict(padding=[0, 10, 0, 0]))])])), indent=1))

# --- the player ---------------------------------------------------------------------------------------------------
write("src/classes/Carrier/class.json", json.dumps(dict(class_id="9e000000-0000-4000-8000-0000000b0c01")))
slot = lambda n: f"9e000000-0000-4000-8000-0000000b0d{n:02d}"
write("src/classes/Carrier/prefab.json", json.dumps(dict(prefab_version=1, name="Carrier", components=[
    dict(slot_id=slot(1), class_name="CharacterComponent", enabled=True, data=dict(walk_speed=3.4, acceleration=9.0, orient_rotation_to_movement=False)),
    dict(slot_id=slot(2), class_name="CharacterControllerComponent", enabled=True, data={}),
    dict(slot_id=slot(3), class_name="CameraComponent", enabled=True, data=dict(eye_offset=[0.0, 0.7, 0.0], arm_length=0.0, fov_y_deg=62.0, use_pawn_control_rotation=True)),
    dict(slot_id=slot(4), class_name="FluidContainerComponent", enabled=True, data=dict(capacity_litres=40.0, start_litres=0.0, fluid="water", mouth_radius=0.3)),
    dict(slot_id=slot(5), class_name="WidgetComponent", enabled=True, data=dict(widget_asset="ui/Hud.widget", enabled=True)),
]), indent=1))
write("src/classes/Carrier/class.ts", r"""// Fills a bucket at a pond, carries it up a hill and pours it out. The walk is
// timed, so that it is the same in every take; the water is the fluid world's:
// `fill_from` and `pour_at` move it, and what the screen says is `litres`.
export default class Carrier extends ScriptClass {
    @ownComponent body!: CharacterComponent;
    @ownComponent can!: FluidContainerComponent;
    @ownComponent hud!: WidgetComponent;

    started: number = -1.0;
    yaw: number = 0.0;          // degrees; 0 looks up the hill, 180 at the pond
    pitch: number = 0.0;
    dip: number = 0.0;          // 0 the bucket is carried, 1 it is in the pond
    tilt: number = 0.0;         // degrees
    nextWater: number = 0.0;
    filled: number = 0.0;
    poured: number = 0.0;
    said: boolean = false;

    begin_play(): void {
        world.set_view_target(this.entity);
        this.turn(180.0, -30.0);
    }

    // 0 before a, 1 after b, smooth between.
    ease(t: number, a: number, b: number): number {
        let x: number = math.clamp((t - a) / (b - a), 0.0, 1.0);
        return x * x * (3.0 - 2.0 * x);
    }

    turn(yaw: number, pitch: number): void {
        this.body.add_control_yaw(yaw - this.yaw);
        this.body.add_control_pitch(pitch - this.pitch);
        this.yaw = yaw;
        this.pitch = pitch;
    }

    tick(delta: number): void {
        let me: Vec3 = Transform.of(this.entity).position;
        if (this.started < 0.0) { this.started = this.time + LEAD; }
        let t: number = this.time - this.started;

        // Look: the pond, up the hill, and back down over the groove.
        let up: number = this.ease(t, 4.6, 5.7);
        let back: number = this.ease(t, 9.3, 10.5);
        this.turn(180.0 - 180.0 * up + 170.0 * back,
            -34.0 + 8.0 * this.ease(t, 3.6, 4.6) + 14.0 * up - 27.0 * back + 6.0 * this.ease(t, 14.6, 16.0));

        // Walk: along the path beside the groove, then behind its top.
        let doing: string = "At the pond";
        if (t > 5.5 && me.z > TOP_Z) {
            let side: number = me.z < -11.0 ? 1.05 : 1.9;
            this.body.add_movement_input(math.clamp((side - me.x) * 0.9, -0.6, 0.6), 0.0, -1.0, 1.0);
        }
        if (t > 5.0) { doing = "Carrying it up the hill"; }

        // Fill: thirty times a second, what the mouth can take.
        this.dip = this.ease(t, 0.8, 1.5) - this.ease(t, 3.7, 4.5);
        if (t > 1.5 && t < 3.8) {
            doing = "Filling the bucket";
            if (this.time >= this.nextWater && this.can.room > 0.0) {
                this.nextWater = this.time + 0.033;
                this.filled += this.can.fill_from(Vec3.new_(HX, WATER_Y - 0.1, -2.3), 0.72);
            }
        }

        // Pour: over the top of the groove.
        this.tilt = 118.0 * this.ease(t, 10.5, 12.2) - 118.0 * this.ease(t, 15.2, 16.4);
        if (t > 10.3) { doing = "Pouring it out"; }
        if (this.tilt > 50.0 && t < 15.2 && this.time >= this.nextWater && this.can.litres > 0.0) {
            this.nextWater = this.time + 0.033;
            this.poured += this.can.pour_at(Vec3.new_(HX, POUR_Y, POUR_Z), 0.85);
        }
        if (t > 11.0 && this.can.litres < 0.05) { doing = "Empty"; }

        // The words.
        let litres: number = this.can.litres;
        let tenths: int = math.round(litres * 10.0) as int;
        this.hud.set_text("Doing", doing);
        this.hud.set_text("Litres", ((tenths / 10) as string) + "." + ((tenths % 10) as string) + " litres");
        this.hud.set_number("Share", litres / 40.0);
        if (t > 17.0 && !this.said) {
            this.said = true;
            std.println("BUCKET|filled " + (this.filled as string) + "|poured " + (this.poured as string) + "|left " + (litres as string)
                + "|at " + (me.x as string) + " " + (me.y as string) + " " + (me.z as string));
        }

        // The bucket in the hands, and the water in it as high as it holds.
        let a: number = math.to_radians(this.yaw);
        let tipped: number = this.tilt / 118.0;
        let ahead: number = 0.78 + 0.67 * this.dip + 0.10 * tipped;
        let low: number = me.y - 0.45 - 0.95 * this.dip - 0.10 * tipped + 0.02 * math.sin(this.time * 9.0) * math.clamp(t - 5.6, 0.0, 1.0) * (1.0 - this.ease(t, 9.0, 9.6));
        let bucket: Entity = world.find_by_name("Bucket");
        let bx: number = me.x - math.sin(a) * ahead;
        let bz: number = me.z - math.cos(a) * ahead;
        Transform.of(bucket).set_position(Vec3.new_(bx + (HX - bx) * back, low - 0.22 * tipped, bz + (-13.15 - bz) * back));
        Transform.of(bucket).set_rotation_degrees(Vec3.new_(0.0 - this.tilt - 18.0 * this.dip, this.yaw, 0.0));
        let water: Entity = world.find_by_name("Bucket Water");
        let share: number = litres / 45.0;
        let wide: number = litres > 0.05 ? (0.335 + 0.075 * share) * 0.005 : 0.0000001;
        Transform.of(water).set_position(Vec3.new_(0.0, 0.02 + 0.36 * share, 0.0));
        Transform.of(water).set_scale(Vec3.new_(wide, 0.00003, wide));
    }
}
""".replace("LEAD", "3.0").replace("POUR_Y", f"{hill(HX, POUR_Z):.3f}").replace("POUR_Z", str(POUR_Z)).replace("TOP_Z", str(POUR_Z - 0.25)).replace("WATER_Y", str(WATER_Y)).replace("HX", str(HX)))
print("written", OUT, len(objects), "objects,", len(edits), "edits; hill at the pour", round(hill(HX, POUR_Z), 2))
