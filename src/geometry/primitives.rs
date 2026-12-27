//! Unit shapes of the engine and the outlines of `Text3d`.
use super::{Mesh, Vertex};
use std::f32::consts::{PI, TAU};

type Vec3 = [f32; 3];

#[derive(Default)]
pub(crate) struct Builder {
    vertices: Vec<(Vec3, Vec3)>,
    indices: Vec<u16>,
}

impl Builder {
    fn vertex(&mut self, position: Vec3, normal: Vec3) -> u16 {
        let index = u16::try_from(self.vertices.len()).unwrap();
        self.vertices.push((position, normal));
        index
    }

    fn flat_face(&mut self, positions: &[Vec3], normal: Vec3) {
        let start = self.vertex(positions[0], normal);
        for &position in &positions[1..] {
            self.vertex(position, normal);
        }
        for i in 1..positions.len() as u16 - 1 {
            self.indices.extend([start, start + i, start + i + 1]);
        }
    }

    fn grid(
        &mut self,
        rows: usize,
        columns: usize,
        closed: bool,
        poles: bool,
        vertex: impl Fn(usize, usize) -> (Vec3, Vec3),
    ) {
        let start = u16::try_from(self.vertices.len()).unwrap();
        let stride = columns as u16;
        let ring_count = rows + usize::from(!closed);
        for row in 0..ring_count {
            for column in 0..columns {
                let (position, normal) = vertex(row, column);
                self.vertex(position, normal);
            }
        }
        for row in 0..rows {
            let lower = start + stride * row as u16;
            let upper = start + stride * ((row + 1) % ring_count) as u16;
            for column in 0..stride {
                let next = (column + 1) % stride;
                if !poles || row != 0 {
                    self.indices
                        .extend([lower + column, upper + column, lower + next]);
                }
                if !poles || row + 1 != rows {
                    self.indices
                        .extend([lower + next, upper + column, upper + next]);
                }
            }
        }
    }

    fn cube(&mut self, _: usize) {
        let axes = [
            [1., 0., 0.],
            [-1., 0., 0.],
            [0., 1., 0.],
            [0., -1., 0.],
            [0., 0., 1.],
            [0., 0., -1.],
        ];
        // The camera pass can use the first three faces and select signs per instance.
        for face in [0, 2, 4, 1, 3, 5] {
            let normal = axes[face];
            let a = axes[(face + 2) % 6];
            let b = [
                normal[1] * a[2] - normal[2] * a[1],
                normal[2] * a[0] - normal[0] * a[2],
                normal[0] * a[1] - normal[1] * a[0],
            ];
            let positions = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                .map(|(x, y)| std::array::from_fn(|i| (normal[i] + a[i] * x + b[i] * y) * 0.5));
            self.flat_face(&positions, normal);
        }
    }

    fn cylinder(&mut self, segments: usize) {
        let ring: Vec<_> = (0..segments).map(|i| bearing(i, segments)).collect();
        cap(self, &ring, -0.5);
        cap(self, &ring, 0.5);
        self.grid(1, segments, false, false, |row, column| {
            let [x, z] = ring[column];
            ([0.5 * x, row as f32 - 0.5, 0.5 * z], [x, 0., z])
        });
    }

    fn sphere(&mut self, segments: usize) {
        let stacks = segments / 2;
        self.grid(stacks, segments, false, true, |row, column| {
            let (y, radius) = match row {
                0 => (-1., 0.),
                _ if row == stacks => (1., 0.),
                _ => (PI * (row as f32 / stacks as f32 - 0.5)).sin_cos(),
            };
            let [x, z] = bearing(column, segments);
            let normal = [radius * x, y, radius * z];
            (normal.map(|axis| axis * 0.5), normal)
        });
    }

    fn torus(&mut self, segments: usize) {
        let sides = segments / 2;
        self.grid(sides, segments, true, false, |row, column| {
            let (y, radial) = (TAU * row as f32 / sides as f32).sin_cos();
            let [x, z] = bearing(column, segments);
            let radius = 0.375 + 0.125 * radial;
            (
                [radius * x, 0.125 * y, radius * z],
                [radial * x, y, radial * z],
            )
        });
    }

    fn cone(&mut self, segments: usize) {
        let ring: Vec<_> = (0..segments).map(|i| bearing(i, segments)).collect();
        cap(self, &ring, -0.5);
        let normal = |[x, z]: [f32; 2]| [x * 0.8944272, 0.4472136, z * 0.8944272];
        let base: Vec<_> = ring
            .iter()
            .map(|&(point @ [x, z])| self.vertex([x * 0.5, -0.5, z * 0.5], normal(point)))
            .collect();
        for column in 0..segments {
            let (z, x) = (TAU * (column as f32 + 0.5) / segments as f32).sin_cos();
            let tip = self.vertex([0., 0.5, 0.], normal([x, z]));
            self.indices
                .extend([base[column], tip, base[(column + 1) % segments]]);
        }
    }

    fn prism(&mut self, _: usize) {
        let ring = [[-1., -1.], [1., -1.], [0., 1.]];
        cap(self, &ring, -0.5);
        cap(self, &ring, 0.5);
        for (&[x, z], &[next_x, next_z]) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let dx: f32 = next_x - x;
            let dz: f32 = next_z - z;
            let length = dx.hypot(dz);
            self.flat_face(
                &[
                    [x * 0.5, -0.5, z * 0.5],
                    [x * 0.5, 0.5, z * 0.5],
                    [next_x * 0.5, 0.5, next_z * 0.5],
                    [next_x * 0.5, -0.5, next_z * 0.5],
                ],
                [dz / length, 0., -dx / length],
            );
        }
    }
}

fn bearing(index: usize, segments: usize) -> [f32; 2] {
    let (z, x) = (TAU * index as f32 / segments as f32).sin_cos();
    [x, z]
}

fn cap(mesh: &mut Builder, ring: &[[f32; 2]], y: f32) {
    let mut positions: Vec<_> = ring.iter().map(|&[x, z]| [x * 0.5, y, z * 0.5]).collect();
    if y > 0. {
        positions.reverse();
    }
    mesh.flat_face(&positions, [0., y.signum(), 0.]);
}

/// Outlines from tools/build-text3d.py, sorted by code point.
const GLYPHS: &[u8] = include_bytes!("../native/codegen/llvm/text3d.bin");

pub(crate) struct Glyph {
    pub code: u32,
    /// Advance, centre and size in line heights, from the baseline.
    pub metrics: [f32; 5],
    levels: [Outline; 2],
}

struct Outline {
    rings: Vec<Vec<[f32; 2]>>,
    triangles: Vec<[u16; 3]>,
}

pub(crate) fn glyphs() -> impl Iterator<Item = Glyph> {
    fn take<const N: usize>(data: &mut &[u8]) -> [u8; N] {
        let (head, tail) = data.split_first_chunk().unwrap();
        *data = tail;
        *head
    }
    fn outline(data: &mut &[u8]) -> Outline {
        let mut short = || u16::from_le_bytes(take(data));
        let (rings, triangles) = (short(), short());
        let lengths: Vec<_> = (0..rings).map(|_| short()).collect();
        let mut coordinate = || f32::from(short() as i16) / 32767. * 0.5;
        let rings = lengths
            .into_iter()
            .map(|n| (0..n).map(|_| [coordinate(), coordinate()]).collect())
            .collect();
        let triangles = (0..triangles)
            .map(|_| std::array::from_fn(|_| short()))
            .collect();
        Outline { rings, triangles }
    }
    let mut data = GLYPHS;
    let count = u32::from_le_bytes(take(&mut data));
    (0..count).map(move |_| Glyph {
        code: u32::from_le_bytes(take(&mut data)),
        metrics: std::array::from_fn(|_| f32::from_le_bytes(take(&mut data))),
        levels: std::array::from_fn(|_| outline(&mut data)),
    })
}

impl Builder {
    /// Extrude an outline through the unit box. Rings turn counterclockwise
    /// around their ink, so the right of an edge faces outside.
    fn extrude(&mut self, outline: &Outline) {
        for (z, order) in [(0.5, [0, 1, 2]), (-0.5, [0, 2, 1])] {
            let start = self.vertices.len() as u16;
            for &[x, y] in outline.rings.iter().flatten() {
                self.vertex([x, y, z], [0., 0., 2. * z]);
            }
            for triangle in &outline.triangles {
                self.indices.extend(order.map(|i| start + triangle[i]));
            }
        }
        for ring in &outline.rings {
            let n = ring.len();
            let edge = |i: usize| {
                let ([ax, ay], [bx, by]) = (ring[i % n], ring[(i + 1) % n]);
                let (x, y) = (by - ay, ax - bx);
                let length = x.hypot(y).max(1e-9);
                [x / length, y / length]
            };
            let mut previous: Option<[u16; 2]> = None;
            let mut first = [0; 2];
            for i in 0..=n {
                let ([ax, ay], [bx, by]) = (edge(i + n - 1), edge(i));
                let smooth = ax * bx + ay * by > 0.8;
                let [x, y] = ring[i % n];
                let pair = |mesh: &mut Self, [nx, ny]: [f32; 2]| {
                    [0.5, -0.5].map(|z| mesh.vertex([x, y, z], [nx, ny, 0.]))
                };
                let joint = [ax + bx, ay + by];
                let length = joint[0].hypot(joint[1]).max(1e-9);
                let blended = joint.map(|v| v / length);
                let end = if i == n && smooth {
                    first
                } else if i > 0 || smooth {
                    pair(self, if smooth { blended } else { [ax, ay] })
                } else {
                    first
                };
                if let Some([front, back]) = previous {
                    self.indices
                        .extend([front, back, end[0], end[0], back, end[1]]);
                }
                if i < n {
                    let start = if smooth { end } else { pair(self, [bx, by]) };
                    if i == 0 {
                        first = start;
                    }
                    previous = Some(start);
                }
            }
        }
    }
}

impl Builder {
    fn finish(self) -> Mesh {
        Mesh {
            vertices: self
                .vertices
                .into_iter()
                .map(|(position, normal)| Vertex {
                    position,
                    normal,
                    color: None,
                    material: 0,
                })
                .collect(),
            indices: self.indices,
        }
    }
}

impl Glyph {
    /// Spaces advance without a mesh.
    pub fn visible(&self) -> bool {
        !self.levels[0].triangles.is_empty()
    }

    /// The outline for close views, or the one for distant text.
    pub fn mesh(&self, coarse: bool) -> Mesh {
        let mut mesh = Builder::default();
        mesh.extrude(&self.levels[usize::from(coarse)]);
        mesh.finish()
    }
}

/// A primitive of `Engine::PRIMITIVES` in its unit box. Shapes without a
/// curve have one level.
pub(crate) fn primitive(shape: usize, segments: usize) -> Option<Mesh> {
    let build = [
        Builder::cube,
        Builder::cylinder,
        Builder::sphere,
        Builder::torus,
        Builder::cone,
        Builder::prism,
    ][shape];
    if matches!(shape, 0 | 5) && segments != super::LEVELS[0] {
        return None;
    }
    let mut mesh = Builder::default();
    build(&mut mesh, segments);
    Some(mesh.finish())
}

#[cfg(test)]
#[test]
fn every_glyph_is_a_closed_mesh() {
    let mut codes = Vec::new();
    for glyph in glyphs() {
        codes.push(glyph.code);
        for outline in &glyph.levels {
            let mut mesh = Builder::default();
            mesh.extrude(outline);
            // The faces of a closed surface have opposite total areas, and
            // every winding agrees with its normal.
            let mut total = [0f32; 3];
            for t in mesh.indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.vertices[i as usize]);
                let u: Vec3 = std::array::from_fn(|i| b.0[i] - a.0[i]);
                let v: Vec3 = std::array::from_fn(|i| c.0[i] - a.0[i]);
                let n: Vec3 = std::array::from_fn(|i| {
                    let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                    u[j] * v[k] - u[k] * v[j]
                });
                let facing: f32 = (0..3).map(|i| n[i] * a.1[i]).sum();
                assert!(facing >= -1e-4, "U+{:04X} winding {facing}", glyph.code);
                for i in 0..3 {
                    total[i] += n[i];
                }
            }
            assert!(
                total.iter().all(|v| v.abs() < 1e-3),
                "U+{:04X} is open: {total:?}",
                glyph.code
            );
        }
    }
    assert!(codes.is_sorted());
}
