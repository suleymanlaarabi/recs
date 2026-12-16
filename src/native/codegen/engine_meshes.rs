use std::f32::consts::{PI, TAU};
use std::fmt::Write;

const SEGMENTS: usize = 32;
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

    fn cube(&mut self) {
        let axes = [
            [1., 0., 0.],
            [-1., 0., 0.],
            [0., 1., 0.],
            [0., -1., 0.],
            [0., 0., 1.],
            [0., 0., -1.],
        ];
        for (face, normal) in axes.into_iter().enumerate() {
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

    fn cylinder(&mut self) {
        let ring: Vec<_> = (0..SEGMENTS).map(bearing).collect();
        cap(self, &ring, -0.5);
        cap(self, &ring, 0.5);
        self.grid(1, SEGMENTS, false, false, |row, column| {
            let [x, z] = ring[column];
            ([0.5 * x, row as f32 - 0.5, 0.5 * z], [x, 0., z])
        });
    }

    fn sphere(&mut self) {
        const STACKS: usize = 16;
        self.grid(STACKS, SEGMENTS, false, true, |row, column| {
            let (y, radius) = match row {
                0 => (-1., 0.),
                STACKS => (1., 0.),
                _ => (PI * (row as f32 / STACKS as f32 - 0.5)).sin_cos(),
            };
            let [x, z] = bearing(column);
            let normal = [radius * x, y, radius * z];
            (normal.map(|axis| axis * 0.5), normal)
        });
    }

    fn torus(&mut self) {
        const SIDES: usize = 16;
        self.grid(SIDES, SEGMENTS, true, false, |row, column| {
            let (y, radial) = (TAU * row as f32 / SIDES as f32).sin_cos();
            let [x, z] = bearing(column);
            let radius = 0.375 + 0.125 * radial;
            (
                [radius * x, 0.125 * y, radius * z],
                [radial * x, y, radial * z],
            )
        });
    }

    fn cone(&mut self) {
        let ring: Vec<_> = (0..SEGMENTS).map(bearing).collect();
        cap(self, &ring, -0.5);
        let normal = |[x, z]: [f32; 2]| [x * 0.8944272, 0.4472136, z * 0.8944272];
        let base: Vec<_> = ring
            .iter()
            .map(|&(point @ [x, z])| self.vertex([x * 0.5, -0.5, z * 0.5], normal(point)))
            .collect();
        for column in 0..SEGMENTS {
            let (z, x) = (TAU * (column as f32 + 0.5) / SEGMENTS as f32).sin_cos();
            let tip = self.vertex([0., 0.5, 0.], normal([x, z]));
            self.indices
                .extend([base[column], tip, base[(column + 1) % SEGMENTS]]);
        }
    }

    fn prism(&mut self) {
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

fn bearing(index: usize) -> [f32; 2] {
    let (z, x) = (TAU * index as f32 / SEGMENTS as f32).sin_cos();
    [x, z]
}

fn cap(mesh: &mut Mesh, ring: &[[f32; 2]], y: f32) {
    let mut positions: Vec<_> = ring.iter().map(|&[x, z]| [x * 0.5, y, z * 0.5]).collect();
    if y > 0. {
        positions.reverse();
    }
    mesh.flat_face(&positions, [0., y.signum(), 0.]);
}

pub(super) fn emit(output: &mut String, enabled: [bool; crate::ir::Engine::PRIMITIVES.len()]) {
    let mut mesh = Mesh::default();
    let mut ranges = [(0, 0); crate::ir::Engine::PRIMITIVES.len()];
    let build = [
        Mesh::cube,
        Mesh::cylinder,
        Mesh::sphere,
        Mesh::torus,
        Mesh::cone,
        Mesh::prism,
    ];
    for ((enabled, range), build) in enabled.into_iter().zip(&mut ranges).zip(build) {
        if enabled {
            let start = mesh.indices.len();
            build(&mut mesh);
            *range = (start, mesh.indices.len() - start);
        }
    }
    mesh.vertices
        .resize(mesh.vertices.len().max(3), ([0.; 3], [0.; 3]));
    output.push_str("static const float eng_vertices[][6] = {\n");
    for ([x, y, z], [nx, ny, nz]) in mesh.vertices {
        writeln!(
            output,
            "    {{{x:e}f, {y:e}f, {z:e}f, {nx:e}f, {ny:e}f, {nz:e}f}},"
        )
        .unwrap();
    }
    output.push_str("};\nstatic const uint16_t eng_indices[] = {\n");
    mesh.indices.resize(mesh.indices.len().max(2), 0);
    for line in mesh.indices.chunks(18) {
        output.push_str("    ");
        for index in line {
            write!(output, "{index}, ").unwrap();
        }
        output.push('\n');
    }
    output.push_str("};\nstatic const struct { uint32_t first, count; } eng_mesh_ranges[] = {\n");
    for (first, count) in ranges {
        writeln!(output, "    {{{first}, {count}}},").unwrap();
    }
    output.push_str("};\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_triangles_face_their_normals() {
        let build = [
            Mesh::cube,
            Mesh::cylinder,
            Mesh::sphere,
            Mesh::torus,
            Mesh::cone,
            Mesh::prism,
        ];
        for ((name, _), build) in crate::ir::Engine::PRIMITIVES.into_iter().zip(build) {
            let mut mesh = Mesh::default();
            build(&mut mesh);
            assert!(!mesh.indices.is_empty(), "{name}");
            assert_eq!(mesh.indices.len() % 3, 0, "{name}");
            for triangle in mesh.indices.chunks_exact(3) {
                let (a, na) = mesh.vertices[triangle[0] as usize];
                let (b, nb) = mesh.vertices[triangle[1] as usize];
                let (c, nc) = mesh.vertices[triangle[2] as usize];
                let [ux, uy, uz] = std::array::from_fn(|i| b[i] - a[i]);
                let [vx, vy, vz] = std::array::from_fn(|i| c[i] - a[i]);
                let cross = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
                let alignment: f32 = (0..3).map(|i| cross[i] * (na[i] + nb[i] + nc[i])).sum();
                assert!(alignment > 0., "{name}: {triangle:?}");
            }
        }
    }
}
