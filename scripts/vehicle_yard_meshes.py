#!/usr/bin/env python3
"""The Vehicle Yard's car and wheel, as native `.mesh` files.

They are made here from a few numbers, so they are the project's own work: no
model was copied and no licence comes with them. Run it from the repository
root after a change (`pip install xxhash` first):

    python3 scripts/vehicle_yard_meshes.py

Metres, +Y up, the car looks along -Z, a wheel turns about X. The format is
`.mesh` version 6 (`plugins/vendor/meshes/component/src/mesh_cache`).
"""

import json
import math
import struct
from pathlib import Path

import xxhash

OUT = Path("assets/examples/vehicle_yard/assets/vehicles")


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def unit(a):
    length = math.sqrt(sum(x * x for x in a)) or 1.0
    return tuple(x / length for x in a)


class Mesh:
    """Flat-shaded triangles, gathered by material."""

    def __init__(self):
        self.materials = []
        self.faces = []

    def material(self, name, color, roughness, metallic=0.0, emissive=(0, 0, 0), strength=0.0):
        self.materials.append(
            {
                "name": name,
                "surface": {
                    "base_color": [*color, 1.0],
                    "roughness": roughness,
                    "metallic": metallic,
                    "emissive": list(emissive),
                    "emissive_intensity": strength,
                    "alpha": 1.0,
                    "double_sided": False,
                    "alpha_cutoff": None,
                },
            }
        )
        self.faces.append([])
        return len(self.materials) - 1

    def triangle(self, material, a, b, c, out):
        """Counter-clockwise seen from the side `out` points to."""
        normal = cross(sub(b, a), sub(c, a))
        if sum(n * o for n, o in zip(normal, out)) < 0:
            b, c = c, b
        self.faces[material].append((a, b, c))

    def quad(self, material, a, b, c, d, out):
        self.triangle(material, a, b, c, out)
        self.triangle(material, a, c, d, out)

    def box(self, material, center, size):
        half = [s / 2 for s in size]
        for axis in range(3):
            for side in (-1, 1):
                u, v = (axis + 1) % 3, (axis + 2) % 3
                corners = []
                for su, sv in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
                    at = list(center)
                    at[axis] += side * half[axis]
                    at[u] += su * half[u]
                    at[v] += sv * half[v]
                    corners.append(tuple(at))
                out = [0, 0, 0]
                out[axis] = side
                self.quad(material, *corners, out)

    def extrude(self, material, profile, half_width):
        """A side profile of (z, y) points, going round once, made solid.
        `half_width(y)` is how far it reaches to each side at that height."""

        def at(point, side):
            z, y = point
            return (side * half_width(y), y, z)

        area = sum(
            a[0] * b[1] - b[0] * a[1] for a, b in zip(profile, profile[1:] + profile[:1])
        )
        turn = 1 if area > 0 else -1
        for a, b in zip(profile, profile[1:] + profile[:1]):
            out = (0, -(b[0] - a[0]) * turn, (b[1] - a[1]) * turn)
            self.quad(material, at(a, -1), at(a, 1), at(b, 1), at(b, -1), out)
        for a, b, c in ears(profile):
            for side in (-1, 1):
                self.triangle(material, at(a, side), at(b, side), at(c, side), (side, 0, 0))

    def write(self, path):
        vertices, disk, indices, sections, slots = bytearray(), bytearray(), [], [], []
        low, high = [math.inf] * 3, [-math.inf] * 3
        count = 0
        for slot, (material, faces) in enumerate(zip(self.materials, self.faces)):
            sections.append(
                {"first_index": len(indices), "index_count": 3 * len(faces), "material_slot": slot}
            )
            slots.append(
                {"source_material": slot, **material, "material_asset": ""},
            )
            for face in faces:
                normal = unit(cross(sub(face[1], face[0]), sub(face[2], face[0])))
                axis = max(range(3), key=lambda i: abs(normal[i]))
                u, v = {0: (2, 1), 1: (0, 2), 2: (0, 1)}[axis]
                tangent = [0.0, 0.0, 0.0]
                tangent[u] = 1.0
                along = sum(t * n for t, n in zip(tangent, normal))
                tangent = unit([t - along * n for t, n in zip(tangent, normal)])
                for p in face:
                    uv = (p[u], p[v])
                    n, t = snorm(normal), snorm(tangent)
                    vertices += struct.pack("<3f2f2H2I", *p, *uv, 0, 0, n, t | 0x7F000000)
                    disk += struct.pack("<3ff2f2f2I", *p, 1.0, *uv, 0.0, 0.0, n, t)
                    indices.append(count)
                    count += 1
                    low = [min(a, b) for a, b in zip(low, p)]
                    high = [max(a, b) for a, b in zip(high, p)]
        index_bytes = struct.pack(f"<{len(indices)}I", *indices)
        content_id = xxhash.xxh3_128_intdigest(bytes(disk) + index_bytes)
        metadata = json.dumps(
            [sections, slots, {"virtual_geometry": False, "impostor": False}],
            separators=(",", ":"),
        ).encode()
        header = b"PMSH" + struct.pack("<IQQ", 6, count, len(indices))
        header += content_id.to_bytes(16, "little")
        header += struct.pack("<QQ", len(metadata), 0)
        header += struct.pack("<B6f", 0, *low, *high)
        path.write_bytes(header.ljust(128, b"\0") + bytes(vertices) + index_bytes + metadata)


def snorm(v):
    x, y, z = (round(max(-1.0, min(1.0, c)) * 127) & 0xFF for c in v)
    return x | y << 8 | z << 16


def ears(polygon):
    """The triangles of a simple polygon."""

    def turns(a, b, c):
        return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])

    points = list(polygon)
    area = sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(points, points[1:] + points[:1]))
    if area < 0:
        points.reverse()
    found = []
    while len(points) > 3:
        for i in range(len(points)):
            a, b, c = points[i - 1], points[i], points[(i + 1) % len(points)]
            if turns(a, b, c) <= 1e-9:
                continue
            others = (p for p in points if p not in (a, b, c))
            if any(
                turns(a, b, p) >= 0 and turns(b, c, p) >= 0 and turns(c, a, p) >= 0 for p in others
            ):
                continue
            found.append((a, b, c))
            del points[i]
            break
        else:
            raise ValueError("the profile crosses itself")
    found.append(tuple(points))
    return found


def arch(z, center_y, radius, floor):
    """A wheel arch in the underside, from its front foot to its rear one."""
    start = math.asin((floor - center_y) / radius)
    steps = 10
    angles = (math.pi - start - i * (math.pi - 2 * start) / steps for i in range(steps + 1))
    return [(z + radius * math.cos(a), center_y + radius * math.sin(a)) for a in angles]


def car():
    mesh = Mesh()
    paint = mesh.material("Paint", (0.62, 0.05, 0.05), 0.35, 0.1)
    glass = mesh.material("Glass", (0.05, 0.07, 0.09), 0.1, 0.3)
    trim = mesh.material("Trim", (0.03, 0.03, 0.035), 0.8)
    head = mesh.material("Headlamps", (0.95, 0.95, 0.85), 0.2, emissive=(1, 0.96, 0.85), strength=1.5)
    tail = mesh.material("Tail lamps", (0.5, 0.02, 0.02), 0.3, emissive=(1, 0.03, 0.02), strength=0.8)

    body = [(-1.90, 0.34)]
    body += arch(-1.25, 0.31, 0.37, 0.34)
    body += arch(1.25, 0.31, 0.37, 0.34)
    body += [(1.90, 0.34), (1.93, 0.56), (1.87, 0.92), (-0.75, 0.92), (-1.76, 0.77), (-1.92, 0.57)]
    mesh.extrude(paint, body, lambda y: 0.79)

    # The greenhouse leans in towards the roof.
    def lean(y):
        return 0.74 - (y - 0.92) * 0.2

    cabin = [(-0.75, 0.92), (1.84, 0.92), (1.62, 1.36), (1.40, 1.42), (-0.05, 1.42), (-0.25, 1.36)]
    mesh.extrude(paint, cabin, lean)

    # Windows stand a little proud of the paint.
    for side in (-1, 1):
        for pane in (
            [(-0.56, 0.97), (0.28, 0.97), (0.28, 1.34), (-0.20, 1.34)],
            [(0.38, 0.97), (1.20, 0.97), (1.20, 1.34), (0.38, 1.34)],
            [(1.30, 0.97), (1.70, 0.97), (1.53, 1.32), (1.30, 1.34)],
        ):
            corners = [(side * (lean(y) + 0.004), y, z) for z, y in pane]
            mesh.quad(glass, *corners, (side, 0, 0))

    def screen(bottom, top, out):
        lift = [0.006 * o for o in unit(out)]
        (z0, y0), (z1, y1) = bottom, top
        corners = []
        for z, y, side in ((z0, y0, -1), (z0, y0, 1), (z1, y1, 1), (z1, y1, -1)):
            corners.append((side * (lean(y) - 0.05), y + lift[1], z + lift[2]))
        mesh.quad(glass, *corners, out)

    # The windscreen, from the scuttle to the roof, and the rear window.
    screen((-0.69, 0.97), (-0.30, 1.32), (0, 0.45, -0.5))
    screen((1.81, 0.98), (1.65, 1.30), (0, 0.16, 0.32))

    for side in (-1, 1):
        mesh.box(head, (side * 0.55, 0.66, -1.875), (0.30, 0.12, 0.08))
        mesh.box(tail, (side * 0.60, 0.74, 1.90), (0.26, 0.14, 0.07))
        mesh.box(trim, (side * 0.83, 1.02, -0.52), (0.14, 0.10, 0.07))
    mesh.box(trim, (0, 0.52, -1.90), (0.80, 0.16, 0.05))
    mesh.box(trim, (0, 0.40, -1.89), (1.56, 0.12, 0.10))
    mesh.box(trim, (0, 0.40, 1.90), (1.56, 0.12, 0.10))
    mesh.write(OUT / "hatchback.mesh")


def wheel(radius=0.31, width=0.205, around=32):
    mesh = Mesh()
    rubber = mesh.material("Rubber", (0.04, 0.04, 0.045), 0.9)
    alloy = mesh.material("Alloy", (0.7, 0.7, 0.72), 0.3, 0.8)
    half = width / 2
    rim = radius * 0.66

    def at(x, r, turn):
        return (x, r * math.sin(turn), r * math.cos(turn))

    def ring(material, profile):
        """A closed (x, r) profile turned about the axle."""
        for (x0, r0), (x1, r1) in zip(profile, profile[1:]):
            for i in range(around):
                a, b = (i * math.tau / around, (i + 1) * math.tau / around)
                middle = (a + b) / 2
                # Out of the profile: it runs from -x over the top to +x.
                out_x, out_r = -(r1 - r0), x1 - x0
                out = (out_x, out_r * math.sin(middle), out_r * math.cos(middle))
                mesh.quad(material, at(x0, r0, a), at(x1, r1, a), at(x1, r1, b), at(x0, r0, b), out)

    # Sidewall, rounded shoulder, tread, and the same back; then the inside.
    ring(
        rubber,
        [
            (-half + 0.012, rim),
            (-half, rim + 0.02),
            (-half, radius - 0.025),
            (-half + 0.025, radius),
            (half - 0.025, radius),
            (half, radius - 0.025),
            (half, rim + 0.02),
            (half - 0.012, rim),
        ],
    )
    ring(alloy, [(half - 0.012, rim), (half - 0.02, rim - 0.022)])
    ring(alloy, [(-half + 0.02, rim - 0.022), (-half + 0.012, rim)])
    # The barrel, seen between the spokes from either side.
    ring(rubber, [(half - 0.02, rim - 0.022), (half - 0.07, rim - 0.03)])
    ring(rubber, [(-half + 0.07, rim - 0.03), (-half + 0.02, rim - 0.022)])
    ring(rubber, [(half - 0.07, rim - 0.03), (-half + 0.07, rim - 0.03)])

    for i in range(around):
        # A dark disc behind the spokes, so the wheel is not seen through.
        a, b = (i * math.tau / around, (i + 1) * math.tau / around)
        for side in (-1, 1):
            corners = (side * 0.02, 0, 0), at(side * 0.02, rim - 0.03, a), at(side * 0.02, rim - 0.03, b)
            mesh.triangle(rubber, *corners, (side, 0, 0))

    for side in (-1, 1):
        face = side * (half - 0.022)
        hub = side * (half - 0.012)
        for spoke in range(5):
            turn = spoke * math.tau / 5 + math.pi / 2
            root = [at(face, 0.045, turn - 0.55), at(face, 0.045, turn + 0.55)]
            tip = [at(face, rim - 0.02, turn + 0.11), at(face, rim - 0.02, turn - 0.11)]
            mesh.quad(alloy, root[0], root[1], tip[0], tip[1], (side, 0, 0))
        for i in range(around):
            a, b = (i * math.tau / around, (i + 1) * math.tau / around)
            mesh.triangle(alloy, (hub, 0, 0), at(hub, 0.06, a), at(hub, 0.06, b), (side, 0, 0))
            mesh.quad(
                alloy,
                at(hub, 0.06, a),
                at(hub, 0.06, b),
                at(face - side * 0.008, 0.065, b),
                at(face - side * 0.008, 0.065, a),
                (side, 0, 0),
            )
    mesh.write(OUT / "road_wheel.mesh")


if __name__ == "__main__":
    car()
    wheel()
