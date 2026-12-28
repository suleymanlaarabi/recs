"""Turn the body of the mz2 studio into a glTF model: a dummy without a head, with its skeleton.

The sliders of the figure are in `scenes/studio/figure.ecs`.

    python3 tools/mz2-body.py ../mz2 scenes/studio/body.glb
"""
import json
import pathlib
import struct
import sys

POINTS, CORNERS = 20_282, 113_382
NECK = 1.305  # height of the cut

root = pathlib.Path(sys.argv[1]) / "assets/library"
data = (root / "pieces/rose-body.bin").read_bytes()


def table(start, width, kind="f"):
    size = POINTS * width * struct.calcsize(kind)
    rows = struct.iter_unpack(f"<{width}{kind}", data[start:start + size])
    return list(rows), start + size


positions, at = table(0, 3)
normals, at = table(at, 3)
_, at = table(at, 2)  # The skin has one plain color: no texture.
joints, at = table(at, 4, "H")
weights, at = table(at, 4)
corners = struct.unpack_from(f"<{CORNERS}H", data, at)

rig = json.loads((root / "rigs/starter-female.json").read_text())
doc = rig["doc"]
body = next(n for n in doc["nodes"] if n.get("name") == "Body")
skin = doc["skins"][body["skin"]]
accessor = doc["accessors"][skin["inverseBindMatrices"]]
part = next(p for p in rig["parts"] if accessor["bufferView"] in p["views"])
view = doc["bufferViews"][accessor["bufferView"]]
matrices = (root / part["file"]).read_bytes()
start = view.get("byteOffset", 0) + accessor.get("byteOffset", 0)
inverse = [struct.unpack_from("<16f", matrices, start + 64 * i) for i in range(len(skin["joints"]))]

# One point for each place: the seams of the texture are gone.
places, welded, kept = {}, [], []
for i, p in enumerate(positions):
    key = tuple(round(v * 1e5) for v in p)
    if key not in places:
        places[key] = len(kept)
        kept.append(i)
    welded.append(places[key])
sums = [[0.0] * 3 for _ in kept]
for i, n in enumerate(normals):
    for k in range(3):
        sums[welded[i]][k] += n[k]
points = [positions[i] for i in kept]
skins = [[(j, w) for j, w in zip(joints[i], weights[i]) if w > 0] for i in kept]
faces, cuts, rim = [], {}, {}


def cross(a, b):
    """The point where the side from `a`, below the cut, to `b` meets it."""
    if (a, b) not in cuts:
        t = (NECK - points[a][1]) / (points[b][1] - points[a][1])
        cuts[a, b] = len(points)
        points.append(tuple(u + (v - u) * t for u, v in zip(points[a], points[b])))
        sums.append([u + (v - u) * t for u, v in zip(sums[a], sums[b])])
        skins.append(skins[a])
    return cuts[a, b]


for i in range(0, CORNERS, 3):
    face = [welded[c] for c in corners[i:i + 3]]
    if len(set(face)) < 3:
        continue
    shape, ends = [], {}
    for a, b in zip(face, face[1:] + face[:1]):
        low, high = points[a][1] < NECK, points[b][1] < NECK
        if low:
            shape.append(a)
        if low and not high:
            shape.append(cross(a, b))
            ends["out"] = shape[-1]
        elif high and not low:
            shape.append(cross(b, a))
            ends["in"] = shape[-1]
    faces.extend([shape[0], shape[k], shape[k + 1]] for k in range(1, len(shape) - 1))
    if ends:
        rim[ends["in"]] = ends["out"]
# A flat lid closes the neck. Its points are its own: the edge stays sharp.
ring = [points[a] for a in rim]
lid = {a: len(points) + k for k, a in enumerate(rim)}
points.extend(ring)
sums.extend([0, 1, 0] for _ in rim)
skins.extend(skins[a] for a in rim)
middle = len(points)
points.append(tuple(sum(p[k] for p in ring) / len(ring) for k in range(3)))
sums.append([0, 1, 0])
skins.append(skins[middle - 1])
faces.extend([middle, lid[a], lid[b]] for a, b in rim.items() if b in lid)
# Leave out what the cut dropped.
order = {p: i for i, p in enumerate(sorted({p for f in faces for p in f}))}
faces = [[order[p] for p in f] for f in faces]
points, sums, skins = ([rows[p] for p in order] for rows in (points, sums, skins))

# The bones that move the skin, with those between them and the root.
parents = {c: i for i, n in enumerate(doc["nodes"]) for c in n.get("children", [])}
order = skin["joints"]
used = {order[j] for skin_row in skins for j, _ in skin_row}
for node in list(used):
    while node in parents:
        node = parents[node]
        if node in order:
            used.add(node)
bones = [n for n in order if n in used]
places = {order.index(n): i for i, n in enumerate(bones)}


def multiply(a, b):
    return [sum(a[k * 4 + r] * b[c * 4 + k] for k in range(4)) for c in range(4) for r in range(4)]


def undo(m):
    """The inverse of a rotation and a move."""
    turn = [[m[r * 4 + c] for r in range(3)] for c in range(3)]
    move = [-sum(turn[k][r] * m[12 + k] for k in range(3)) for r in range(3)]
    return [*turn[0], 0, *turn[1], 0, *turn[2], 0, *move, 1]


nodes = []
for node in bones:
    above = parents.get(node)
    while above is not None and above not in used:
        above = parents.get(above)
    m = inverse[order.index(node)]
    rest = undo(m)
    assert all(abs(v - (k % 5 == 0)) < 1e-4 for k, v in enumerate(multiply(rest, m))), "a bone has a scale"
    nodes.append({"name": doc["nodes"][node]["name"], "at": rest[12:15], "rest": rest, "inverse": m, "parent": above})
for entry in nodes:
    above = entry["parent"]
    entry["matrix"] = multiply(nodes[bones.index(above)]["inverse"], entry["rest"]) if above is not None else entry["rest"]
out = [{"name": n["name"], "matrix": n["matrix"]} for n in nodes]
for i, n in enumerate(nodes):
    if n["parent"] is not None:
        out[bones.index(n["parent"])].setdefault("children", []).append(i)
roots = [i for i, n in enumerate(nodes) if n["parent"] is None]

binary, views, accessors = b"", [], []


def add(rows, kind, code, shape, **more):
    global binary
    raw = b"".join(struct.pack(f"<{len(r)}{kind}", *r) for r in rows)
    views.append({"buffer": 0, "byteOffset": len(binary), "byteLength": len(raw)})
    binary += raw + b"\0" * (-len(raw) % 4)
    count = len(rows) * (len(rows[0]) if shape == "SCALAR" else 1)
    accessors.append({"bufferView": len(views) - 1, "componentType": code, "count": count, "type": shape, **more})
    return len(accessors) - 1


attributes = {
    "POSITION": add(points, "f", 5126, "VEC3", min=[min(p[k] for p in points) for k in range(3)],
                    max=[max(p[k] for p in points) for k in range(3)]),
    "NORMAL": add([[v / max(sum(c * c for c in n) ** 0.5, 1e-9) for v in n] for n in sums], "f", 5126, "VEC3"),
    "JOINTS_0": add([([places[j] for j, _ in row] + [0] * 4)[:4] for row in skins], "H", 5123, "VEC4"),
    "WEIGHTS_0": add([([w for _, w in row] + [0] * 4)[:4] for row in skins], "f", 5126, "VEC4"),
}
indices = add(faces, "H", 5123, "SCALAR")
binds = add([n["inverse"] for n in nodes], "f", 5126, "MAT4")
out.append({"name": "Body", "mesh": 0, "skin": 0})
text = json.dumps({
    "asset": {"version": "2.0", "generator": "mz2-body.py"}, "scene": 0,
    "scenes": [{"nodes": [*roots, len(out) - 1]}], "nodes": out,
    "meshes": [{"name": "Body", "primitives": [{"attributes": attributes, "indices": indices}]}],
    "skins": [{"joints": list(range(len(nodes))), "inverseBindMatrices": binds}],
    "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": len(binary)}],
}, separators=(",", ":")).encode()
text += b" " * (-len(text) % 4)
length = 12 + 8 + len(text) + 8 + len(binary)
pathlib.Path(sys.argv[2]).write_bytes(
    struct.pack("<4sII", b"glTF", 2, length) + struct.pack("<I4s", len(text), b"JSON") + text
    + struct.pack("<I4s", len(binary), b"BIN\0") + binary)
low, high = zip(*[(min(p[k] for p in points), max(p[k] for p in points)) for k in range(3)])
print(f"{len(points)} points, {len(faces)} faces, {len(nodes)} bones, from {low} to {high}")
print({n["name"]: [round(v, 3) for v in n["at"]] for n in nodes if "_C_" in n["name"] or "_L_" in n["name"]})
