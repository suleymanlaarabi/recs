#!/usr/bin/env python3
"""Find surfaces that fight for the same pixels in a RECS scene.

Runs the game headless, reads the world pose of every solid mesh and reports
pairs of differently colored faces that share a plane, face the same way and
overlap where no other solid covers them. Exit status 1 means visible conflicts.

    python3 tools/recs-surfaces.py scenes/pizza/main.ecs
    python3 tools/recs-surfaces.py game.ecs --ticks 600 --near 4,-0.7 --radius 10

Parts hidden at the end of the run are checked too and listed apart: they
only conflict when the game shows both sides together. Boxes, cylinders, cone
bases and `mesh` shapes are covered. Spheres, tori, prisms and Text3d are not.
The compiler itself warns about parts that conflict inside one mesh.
"""
import argparse
import math
import os
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MESHES = {"BoxMesh": "Cube", "CylinderMesh": "Cylinder", "ConeMesh": "Cone"}
CELL = 4.0
SIDES = 24

PROBE = """use "./{module}";
// The outermost hidden ancestor, or the mesh itself when it is on screen.
fn auditHidden(id: entity) -> entity {{
    mut node = id;
    mut hidden = id;
    while true {{
        if let v = node[Visible] {{ if !v.shown {{ hidden = node; }} }}
        let up = pose_parent(node);
        if up == node {{ return hidden; }}
        node = up;
    }}
    return hidden;
}}
system AuditSurfaces in Shutdown {{
{loops}}}
"""
LOOP = """    for id: entity, t: Transform3d, {term}, c: ?Color {{
        let w = world_pose(id);
        mut k = Color {{}};
        if let s = c {{ k = copy(s); }}
        let root = auditHidden(id);
        let r = world_pose(root).position;
        mut shown = root != id;
        if let v = root[Visible] {{ shown = v.shown; }} else {{ shown = true; }}
        println("@surface {label} {{shown}} {{w.position.x}} {{w.position.y}} {{w.position.z}} {{w.rotation.x}} {{w.rotation.y}} {{w.rotation.z}} {{w.rotation.w}} {{w.scale.x}} {{w.scale.y}} {{w.scale.z}} {{t.position.x}} {{t.position.y}} {{t.position.z}} {{t.scale.x}} {{t.scale.y}} {{t.scale.z}} {{k.r}} {{k.g}} {{k.b}} {{r.x}} {{r.y}} {{r.z}}");
    }}
"""


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


class Shape:
    """A `mesh` of the program, in half units like the other solids."""

    def __init__(self, name):
        self.name, self.triangles, self.reach = name, [], [0, 0, 0]

    def add(self, fields):
        v = [2 * float(x) for x in fields[:9]]
        self.triangles.append(([tuple(v[i:i + 3]) for i in (0, 3, 6)], None if fields[9] == "-" else fields[9]))
        self.reach = [max(self.reach[i], *(abs(x) for x in v[i::3])) for i in range(3)]

    def contains(self, p):
        """Count the triangles above a point. An open surface hides nothing."""
        above = 0
        for (a, b, c), _ in self.triangles:
            u, v, w = ((q[0] - p[0], q[2] - p[2]) for q in (a, b, c))
            s = (u[0] * v[1] - u[1] * v[0], v[0] * w[1] - v[1] * w[0], w[0] * u[1] - w[1] * u[0])
            total = sum(s)
            if total and (min(s) >= 0 or max(s) <= 0):
                height = (s[1] * a[1] + s[2] * b[1] + s[0] * c[1]) / total
                above += (1 if total > 0 else -1) if height > p[1] else 0
        return above != 0


class Solid:
    __slots__ = ("shape", "mesh", "shown", "at", "axes", "half", "local", "size", "color", "reach", "root")

    def __init__(self, fields, shapes):
        self.shape = shapes.get(fields[0])
        self.mesh = self.shape.name if self.shape else MESHES[fields[0]]
        self.shown = fields[1] == "true"
        v = [float(x) for x in fields[2:18]]
        self.at = v[:3]
        x, y, z, w = v[3:7]
        self.axes = (
            (1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w)),
            (2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w)),
            (2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y)),
        )
        self.half = [s / 2 for s in v[7:10]] if self.shape else [abs(s) / 2 for s in v[7:10]]
        self.local, self.size = v[10:13], v[13:16]
        self.color = "#%02x%02x%02x" % tuple(int(c) for c in fields[18:21])
        self.root = tuple(fields[21:24])
        size = [abs(h) * (self.shape.reach[k] if self.shape else 1) for k, h in enumerate(self.half)]
        self.reach = [sum(abs(self.axes[k][i]) * size[k] for k in range(3)) for i in range(3)]

    def point(self, a, b, c):
        n = (a * self.half[0], b * self.half[1], c * self.half[2])
        return tuple(self.at[i] + sum(self.axes[k][i] * n[k] for k in range(3)) for i in range(3))

    def contains(self, p):
        d = [p[i] - self.at[i] for i in range(3)]
        for i in range(3):
            if abs(d[i]) > self.reach[i]:
                return False
        q = [dot(d, self.axes[k]) / self.half[k] for k in range(3)]
        if self.shape:
            return self.shape.contains(q)
        if abs(q[1]) > 1:
            return False
        if self.mesh == "Cube":
            return abs(q[0]) <= 1 and abs(q[2]) <= 1
        limit = 1 if self.mesh == "Cylinder" else (1 - q[1]) / 2
        return q[0] * q[0] + q[2] * q[2] <= limit * limit

    def faces(self):
        """Yield (outward normal, polygon, color) for each flat face."""
        if self.shape:
            for triangle, color in self.shape.triangles:
                a, b, c = polygon = [self.point(*p) for p in triangle]
                n = cross([b[i] - a[i] for i in range(3)], [c[i] - a[i] for i in range(3)])
                size = math.sqrt(dot(n, n))
                if size > 1e-12:
                    # A mirrored entity turns its triangles around.
                    size *= math.copysign(1, self.half[0] * self.half[1] * self.half[2])
                    yield tuple(x / size for x in n), polygon, color or self.color
            return
        if self.mesh == "Cube":
            for k in range(3):
                for s in (-1, 1):
                    corners = []
                    for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
                        c = [a, a, a]
                        c[k], c[(k + 1) % 3], c[(k + 2) % 3] = s, a, b
                        corners.append(self.point(*c))
                    yield tuple(s * x for x in self.axes[k]), corners, self.color
            return
        ring = [(math.cos(i * math.tau / SIDES), math.sin(i * math.tau / SIDES)) for i in range(SIDES)]
        for s in (-1, 1) if self.mesh == "Cylinder" else (-1,):
            yield tuple(s * x for x in self.axes[1]), [self.point(a, s, b) for a, b in ring], self.color

    def label(self):
        def triple(v):
            return "{" + ",".join(f"{x:.4g}" for x in v) + "}"
        return f"{self.mesh} position: {triple(self.local)} scale: {triple(self.size)} color: {self.color}"


def capture(game, recs, ticks, opt):
    loops = "".join(LOOP.format(term=tag, label=tag) for tag in MESHES)
    loops += LOOP.format(term="shape: __Shape", label="{shape.id}")
    fd, name = tempfile.mkstemp(prefix="surfaces-", suffix=".ecs", dir=game.parent)
    try:
        with os.fdopen(fd, "w") as probe:
            probe.write(PROBE.format(module=game.name, loops=loops))
        check = subprocess.run([recs, "check", name, "--emit=meshes"], capture_output=True, text=True)
        run = subprocess.run([recs, "run", name, opt, "--ticks", str(ticks), "--tick-period", "16ms"],
                             capture_output=True, text=True)
    finally:
        os.unlink(name)
    if run.returncode:
        sys.exit(run.stderr or run.stdout or f"recs exited with status {run.returncode}")
    shapes = {}
    for line in check.stdout.splitlines():
        fields = line.split()
        if fields[0] == "mesh":
            shape = shapes[fields[1]] = Shape(" ".join(fields[2:]))
        else:
            shape.add(fields)
    solids = [Solid(line.split()[1:], shapes) for line in run.stdout.splitlines() if line.startswith("@surface ")]
    # A zero axis hides a mesh. Engine tools use it for parked parts.
    return [s for s in solids if min(abs(h) for h in s.half) > 1e-5]


def basis(n):
    helper = (0, 1, 0) if abs(n[1]) < 0.9 else (1, 0, 0)
    u = (helper[1] * n[2] - helper[2] * n[1], helper[2] * n[0] - helper[0] * n[2], helper[0] * n[1] - helper[1] * n[0])
    size = math.sqrt(dot(u, u))
    u = tuple(x / size for x in u)
    return u, (n[1] * u[2] - n[2] * u[1], n[2] * u[0] - n[0] * u[2], n[0] * u[1] - n[1] * u[0])


def area(poly):
    return sum(a[0] * b[1] - a[1] * b[0] for a, b in zip(poly, poly[1:] + poly[:1])) / 2


def clip(subject, window):
    for a, b in zip(window, window[1:] + window[:1]):
        def side(p):
            return (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        out = []
        for p, q in zip(subject, subject[1:] + subject[:1]):
            sp, sq = side(p), side(q)
            if sp >= 0:
                out.append(p)
            if sp * sq < 0:
                t = sp / (sp - sq)
                out.append((p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t))
        subject = out
        if len(subject) < 3:
            return []
    return subject


class Cover:
    """Answers whether a point lies inside a solid other than a given pair."""

    def __init__(self, solids):
        self.cells, self.large = defaultdict(list), []
        for s in solids:
            if max(s.reach) > 8 * CELL:
                self.large.append(s)
                continue
            lo, hi = ([math.floor((s.at[i] + d * s.reach[i]) / CELL) for i in range(3)] for d in (-1, 1))
            for x in range(lo[0], hi[0] + 1):
                for y in range(lo[1], hi[1] + 1):
                    for z in range(lo[2], hi[2] + 1):
                        self.cells[x, y, z].append(s)

    def hides(self, p, a, b):
        near = self.cells.get(tuple(math.floor(x / CELL) for x in p), ())
        return any(s is not a and s is not b and s.contains(p) for group in (self.large, near) for s in group)


def conflicts(solids, gap):
    """Yield (a, b, point, area, separation) for overlapping faces."""
    # Group by quantized orientation and depth, then compare neighboring depths.
    planes = defaultdict(list)
    frames = {}
    for solid in solids:
        for normal, polygon, color in solid.faces():
            key = tuple(round(x * 500) for x in normal)
            if key not in frames:
                frames[key] = (normal, *basis(normal))
            n, u, v = frames[key]
            flat = [(dot(p, u), dot(p, v)) for p in polygon]
            if area(flat) < 0:
                flat.reverse()
            depth = dot(polygon[0], normal)
            xs, ys = [p[0] for p in flat], [p[1] for p in flat]
            planes[key].append((depth, min(xs), max(xs), min(ys), max(ys), flat, solid, color))
    everything, shown = Cover(solids), Cover([s for s in solids if s.shown])
    for key, faces in planes.items():
        n, u, v = frames[key]
        faces.sort(key=lambda f: f[0])
        # Slabs of faces within the gap, swept along u.
        start = 0
        while start < len(faces):
            end = start + 1
            while end < len(faces) and faces[end][0] - faces[end - 1][0] <= gap:
                end += 1
            slab = sorted(faces[start:end], key=lambda f: f[1])
            start = end
            active = []
            for face in slab:
                active = [f for f in active if f[2] > face[1]]
                for other in active:
                    a, b = other[6], face[6]
                    # Parts parked on one spot take turns: lids, looks, idle actors.
                    if not a.shown and not b.shown and a.root == b.root and a.local == b.local:
                        continue
                    if a is b or other[7] == face[7] or abs(other[0] - face[0]) > gap:
                        continue
                    if other[3] >= face[4] or face[3] >= other[4]:
                        continue
                    shared = clip(other[5], face[5])
                    if not shared:
                        continue
                    size = area(shared)
                    span = max(math.dist(p, q) for p in shared for q in shared)
                    if size < 1e-4 or size / span < 2e-3:
                        continue
                    cx = sum(p[0] for p in shared) / len(shared)
                    cy = sum(p[1] for p in shared) / len(shared)
                    cover = shown if a.shown and b.shown else everything
                    level = max(other[0], face[0])
                    for t, p in [(0, shared[0])] + [(t, p) for p in shared for t in (0.5, 0.95)]:
                        x, y = cx + (p[0] - cx) * t, cy + (p[1] - cy) * t
                        # A solid within 3 cm of the surface keeps it out of sight.
                        world, above = (tuple(u[i] * x + v[i] * y + n[i] * (level + d) for i in range(3))
                                        for d in (max(2e-3, gap), 0.03))
                        if not cover.hides(world, a, b) and not cover.hides(above, a, b):
                            yield a, b, world, size, abs(other[0] - face[0]), n
                            break
                active.append(face)


def main():
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    cli.add_argument("game", type=Path)
    cli.add_argument("--ticks", type=int, default=3, help="16 ms ticks before the capture (default 3)")
    cli.add_argument("--gap", type=float, default=0.001, help="planes closer than this conflict, in metres (default 0.001)")
    cli.add_argument("--near", help="only report around this X,Z point")
    cli.add_argument("--radius", type=float, default=20, help="radius around --near (default 20)")
    cli.add_argument("--limit", type=int, default=60, help="maximum groups printed per section")
    cli.add_argument("--recs", default=str(ROOT / "target/release/recs"), help="compiler to use")
    cli.add_argument("-O", dest="opt", default="1", choices=["0", "1", "3"])
    args = cli.parse_args()
    solids = capture(args.game.resolve(), args.recs, args.ticks, "-O" + args.opt)
    centre = [float(x) for x in args.near.split(",")] if args.near else None
    # Copies of one prefab share their local poses: report each pattern once.
    groups = {True: {}, False: {}}
    for a, b, point, size, gap, normal in conflicts(solids, args.gap):
        if centre and math.hypot(point[0] - centre[0], point[2] - centre[1]) > args.radius:
            continue
        key = tuple(sorted((a.label(), b.label())))
        group = groups[a.shown and b.shown].setdefault(key, [0, point, size, gap, normal])
        group[0] += 1
    print(f"{len(solids)} solids checked")
    for shown, title in ((True, "Visible conflicts"), (False, "Conflicts if both parts are shown together")):
        found = sorted(groups[shown].items(), key=lambda g: -g[1][0] * g[1][2])
        print(f"\n{title}: {len(found)}")
        for (first, second), (count, point, size, gap, normal) in found[:args.limit]:
            where = ", ".join(f"{x:.2f}" for x in point)
            facing = ",".join(f"{x:.2g}" for x in normal)
            print(f"  x{count}  world {{{where}}}  facing {{{facing}}}  {size * 1e4:.0f} cm2  {gap * 1e3:.2f} mm apart")
            print(f"      {first}\n      {second}")
        if len(found) > args.limit:
            print(f"  ... {len(found) - args.limit} more (--limit)")
    return 1 if groups[True] else 0


if __name__ == "__main__":
    sys.exit(main())
