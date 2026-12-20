//! Emit the shared primitive meshes as read-only vertex and index data.
use super::Gen;
use super::cg::*;
use std::f32::consts::{PI, TAU};

/// Segments around each curved shape. The engine picks a level from the
/// projected radius. The runtime's `ENG_LODS` and limits match.
pub(super) const LEVELS: [usize; 4] = [32, 16, 8, 6];
type Vec3 = [f32; 3];

#[derive(Default)]
struct Mesh {
    vertices: Vec<(Vec3, Vec3)>,
    indices: Vec<u16>,
}

impl Mesh {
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

fn cap(mesh: &mut Mesh, ring: &[[f32; 2]], y: f32) {
    let mut positions: Vec<_> = ring.iter().map(|&[x, z]| [x * 0.5, y, z * 0.5]).collect();
    if y > 0. {
        positions.reverse();
    }
    mesh.flat_face(&positions, [0., y.signum(), 0.]);
}

const BUILDERS: [fn(&mut Mesh, usize); crate::ir::Engine::PRIMITIVES.len()] = [
    Mesh::cube,
    Mesh::cylinder,
    Mesh::sphere,
    Mesh::torus,
    Mesh::cone,
    Mesh::prism,
];

/// Emit each vertex as eight signed normalized shorts. Positions are doubled
impl Gen<'_> {
    /// Define `eng_vertices`, `eng_indices` and `eng_mesh_ranges`. Each
    /// vertex is eight signed normalized shorts. Positions are doubled so the
    /// faces of a unit shape are exact. Returns the byte sizes.
    pub(super) fn engine_meshes(&mut self) -> (usize, usize) {
        let enabled = self.module.engine_meshes;
        let mut mesh = Mesh::default();
        let mut ranges = [[(0u32, 0u32); LEVELS.len()]; BUILDERS.len()];
        for (shape, build) in BUILDERS.into_iter().enumerate() {
            if !enabled[shape] {
                continue;
            }
            let curved = !matches!(shape, 0 | 5);
            for level in 0..LEVELS.len() {
                ranges[shape][level] = if curved || level == 0 {
                    let start = mesh.indices.len();
                    build(&mut mesh, LEVELS[level]);
                    (start as u32, (mesh.indices.len() - start) as u32)
                } else {
                    ranges[shape][0]
                };
            }
        }
        mesh.vertices
            .resize(mesh.vertices.len().max(3), ([0.; 3], [0.; 3]));
        mesh.indices.resize(mesh.indices.len().max(2), 0);
        let short = |value: f32| (value.clamp(-1., 1.) * 32767.).round() as i16;
        let vertices: Vec<u8> = mesh
            .vertices
            .iter()
            .flat_map(|([x, y, z], [nx, ny, nz])| {
                [x * 2., y * 2., z * 2., 0., *nx, *ny, *nz, 0.].map(|v| short(v).to_le_bytes())
            })
            .flatten()
            .collect();
        let indices: Vec<u8> = mesh
            .indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect();
        let sizes = (vertices.len(), indices.len());
        self.table_global("eng_vertices", I16, &vertices, true);
        self.table_global("eng_indices", U16, &indices, true);
        let range: Vec<u8> = ranges
            .into_iter()
            .flatten()
            .flat_map(|(first, count)| [first, count])
            .flat_map(u32::to_le_bytes)
            .collect();
        let range_ty = self.named("eng_range");
        self.table_global("eng_mesh_ranges", range_ty, &range, true);
        sizes
    }
}
