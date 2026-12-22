#!/usr/bin/env python3
"""Refresh the built-in Text3d glyphs. Requires fonttools.

Usage: tools/build-text3d.py DejaVuSans-Bold.ttf DejaVu-LICENSE

Each glyph fills a unit box. Records are little endian:
u32 code, f32 advance, centre x, centre y, width, height (in em, y from the
baseline), then two detail levels: u16 rings, u16 triangles, ring lengths (u16),
points (i16 x, y; 32767 is half the box) and triangle indices (u16).
"""

import struct
import sys
from pathlib import Path

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTFont

OUTPUT = Path(__file__).resolve().parents[1] / "src/native/codegen/llvm"
CODES = [*range(0x20, 0x7F), *range(0xA1, 0xAD), *range(0xAE, 0x100)]
CODES += [ord(c) for c in "ŒœŸŠšŽž–—‘’“”„•…‹›€™←↑→↓★☆♥♦♪✓✗■▲▶▼◀●"]
STEPS = (5, 2)


def rings(font, glyphs, name, steps, em):
    pen = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(pen)
    result, ring = [], []
    for op, args in pen.value:
        if op == "moveTo":
            ring = [args[0]]
        elif op == "lineTo":
            ring.append(args[0])
        elif op == "qCurveTo":
            if args[-1] is None:  # A contour without on-curve points.
                points = list(args[:-1])
                a, b = points[-1], points[0]
                start = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
                ring, args = [start], (*points, start)
            for i, control in enumerate(args[:-1]):
                last = i == len(args) - 2
                after = args[i + 1]
                end = after if last else ((control[0] + after[0]) / 2, (control[1] + after[1]) / 2)
                start = ring[-1]
                for k in range(1, steps + 1):
                    t = k / steps
                    ring.append(tuple((1 - t) ** 2 * start[j] + 2 * t * (1 - t) * control[j] + t * t * end[j] for j in (0, 1)))
        elif op in ("closePath", "endPath"):
            points = []
            for x, y in ring:
                p = (x / em, y / em)
                if not points or abs(p[0] - points[-1][0]) + abs(p[1] - points[-1][1]) > 1e-4:
                    points.append(p)
            while len(points) > 1 and abs(points[0][0] - points[-1][0]) + abs(points[0][1] - points[-1][1]) <= 1e-4:
                points.pop()
            if len(points) > 2 and abs(area(points)) > 1e-6:
                result.append(points)
        else:
            raise ValueError(op)
    return result


def area(ring):
    return sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(ring, ring[1:] + ring[:1])) / 2


def inside(p, ring):
    hit = False
    for a, b in zip(ring, ring[1:] + ring[:1]):
        if (a[1] > p[1]) != (b[1] > p[1]) and p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]:
            hit = not hit
    return hit


def side(a, b, c):
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def crosses(a, b, c, d):
    return side(a, b, c) * side(a, b, d) < -1e-14 and side(c, d, a) * side(c, d, b) < -1e-14


def triangulate(points, outer, holes):
    """Bridge every hole into the outer ring, then clip ears."""
    polygon = list(outer)
    holes = sorted(holes, key=lambda h: -max(points[i][0] for i in h))
    while holes:
        hole = holes.pop(0)
        edges = [r for r in [polygon, hole, *holes]]
        best = None
        for hi, h in enumerate(hole):
            for pi, p in enumerate(polygon):
                a, b = points[h], points[p]
                length = (a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2
                if best and length >= best[0]:
                    continue
                if any(crosses(a, b, points[u], points[v]) for r in edges for u, v in zip(r, r[1:] + r[:1])):
                    continue
                # A bridge must leave through the interior angle of a repeated vertex.
                q, n = points[polygon[pi - 1]], points[polygon[(pi + 1) % len(polygon)]]
                if side(q, b, n) >= 0:
                    fits = side(q, b, a) >= 0 and side(b, n, a) >= 0
                else:
                    fits = side(q, b, a) >= 0 or side(b, n, a) >= 0
                if fits:
                    best = (length, hi, pi)
        _, hi, pi = best
        polygon = polygon[: pi + 1] + hole[hi:] + hole[: hi + 1] + polygon[pi:]
    triangles = []
    while len(polygon) > 3:
        ear = None
        for i in range(len(polygon)):
            ia, ib, ic = polygon[i - 1], polygon[i], polygon[(i + 1) % len(polygon)]
            a, b, c = points[ia], points[ib], points[ic]
            turn = side(a, b, c)
            if turn <= 1e-12:
                continue
            if any(
                side(a, b, points[k]) >= -1e-12 and side(b, c, points[k]) >= -1e-12 and side(c, a, points[k]) >= -1e-12
                for k in polygon
                if points[k] not in (a, b, c)
            ):
                continue
            # Prefer compact ears over slivers.
            edges = [(u[0] - v[0]) ** 2 + (u[1] - v[1]) ** 2 for u, v in ((a, b), (b, c), (c, a))]
            quality = turn / max(edges)
            if ear is None or quality > ear[0]:
                ear = (quality, i)
        if ear is None:  # Only degenerate corners remain.
            i = min(range(len(polygon)), key=lambda i: abs(side(points[polygon[i - 1]], points[polygon[i]], points[polygon[(i + 1) % len(polygon)]])))
            polygon.pop(i)
            continue
        i = ear[1]
        triangles.append((polygon[i - 1], polygon[i], polygon[(i + 1) % len(polygon)]))
        polygon.pop(i)
    triangles.append(tuple(polygon))
    return triangles


def level(contours, centre, size):
    """TrueType outer rings turn clockwise. Reverse all: holes end up clockwise."""
    ordered = [ring[::-1] for ring in contours]
    points, indexed = [], []
    for ring in ordered:
        indexed.append(list(range(len(points), len(points) + len(ring))))
        points += ring
    triangles, total = [], 0
    for ring, ids in zip(ordered, indexed):
        total += area(ring)
        if area(ring) < 0:
            continue
        holes = []
        for other, other_ids in zip(ordered, indexed):
            if area(other) < 0 and inside(other[0], ring):
                # The smallest enclosing outer ring owns a hole.
                owners = [r for r in ordered if area(r) > 0 and inside(other[0], r)]
                if min(owners, key=area) is ring:
                    holes.append(other_ids)
        triangles += triangulate(points, ids, holes)
    covered = sum(side(*(points[i] for i in t)) / 2 for t in triangles)
    if abs(covered - total) > 1e-3:
        raise ValueError(f"triangulation covers {covered}, not {total}")
    data = struct.pack("<HH", len(ordered), len(triangles))
    data += b"".join(struct.pack("<H", len(r)) for r in ordered)
    for x, y in points:
        unit = ((x - centre[0]) / size[0], (y - centre[1]) / size[1])
        data += struct.pack("<hh", *(round(max(-1, min(1, 2 * v)) * 32767) for v in unit))
    return data + b"".join(struct.pack("<HHH", *t) for t in triangles)


def main(path, license_path):
    font = TTFont(path)
    glyphs, cmap, em = font.getGlyphSet(), font.getBestCmap(), font["head"].unitsPerEm
    data, count = b"", 0
    for code in sorted(CODES):
        name = cmap.get(code)
        if name is None:
            raise ValueError(f"the font lacks U+{code:04X}")
        advance = glyphs[name].width / em
        fine = rings(font, glyphs, name, STEPS[0], em)
        if not fine:
            data += struct.pack("<I5f", code, advance, 0, 0, 0, 0) + struct.pack("<HHHH", 0, 0, 0, 0)
        else:
            xs = [p[0] for r in fine for p in r]
            ys = [p[1] for r in fine for p in r]
            centre = ((min(xs) + max(xs)) / 2, (min(ys) + max(ys)) / 2)
            size = (max(xs) - min(xs), max(ys) - min(ys))
            data += struct.pack("<I5f", code, advance, *centre, *size)
            try:
                data += level(fine, centre, size) + level(rings(font, glyphs, name, STEPS[1], em), centre, size)
            except ValueError as error:
                raise ValueError(f"U+{code:04X}: {error}") from error
        count += 1
    (OUTPUT / "text3d.bin").write_bytes(struct.pack("<I", count) + data)
    (OUTPUT / "text3d.LICENSE").write_bytes(Path(license_path).read_bytes())
    print(f"{count} glyphs, {len(data)} bytes")


if __name__ == "__main__":
    main(*sys.argv[1:])
