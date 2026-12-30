//! Emit every mesh of the program as read-only vertex and index data.
use super::super::Gen;
use super::super::cg::*;
use crate::geometry::{self, LEVELS, Mesh};

/// The vertices and indices of every mesh level, end to end. Indices count
/// from the first vertex of their own level.
#[derive(Default)]
struct Catalog {
    vertices: Vec<u8>,
    indices: Vec<u8>,
}

/// First index, index count and first vertex.
type Range = [u32; 3];

impl Catalog {
    fn add(&mut self, mesh: &Mesh) -> Range {
        let range = [
            self.indices.len() / 2,
            mesh.indices.len(),
            self.vertices.len() / geometry::VERTEX_BYTES,
        ];
        self.vertices
            .extend(mesh.vertices.iter().flat_map(|v| v.encode()));
        self.indices
            .extend(mesh.indices.iter().flat_map(|i| i.to_le_bytes()));
        range.map(|value| u32::try_from(value).expect("mesh catalog fits in 32 bits"))
    }

    /// An absent level repeats the finer one.
    fn levels(&mut self, levels: impl IntoIterator<Item = Option<Mesh>>) -> [Range; LEVELS.len()] {
        let mut out = [Range::default(); LEVELS.len()];
        let mut last = Range::default();
        for (slot, mesh) in out.iter_mut().zip(levels) {
            if let Some(mesh) = mesh {
                last = self.add(&mesh);
            }
            *slot = last;
        }
        out
    }
}

pub(in super::super) struct Meshes {
    pub vertex_bytes: usize,
    pub index_bytes: usize,
    pub count: usize,
    pub glyphs: usize,
    /// Some part has its own color.
    pub painted: bool,
}

impl Gen<'_> {
    /// Define `eng_vertices`, `eng_indices`, `eng_mesh_ranges` and
    /// `eng_shapes`. The table holds the primitives, the meshes of the
    /// program, then the glyphs that `eng_glyphs` places.
    pub(in super::super) fn engine_meshes(&mut self) -> Meshes {
        let primitives = crate::ir::Engine::PRIMITIVES.len();
        let enabled = &self.module.engine_meshes;
        let mut catalog = Catalog::default();
        let mut ranges = Vec::new();
        // eng_shape: a bounding sphere, zero for unit boxes, then a box.
        let mut shapes: Vec<[f32; 10]> = Vec::new();
        const UNIT: [f32; 10] = [0., 0., 0., 0., -0.5, -0.5, -0.5, 0.5, 0.5, 0.5];
        for shape in 0..primitives {
            ranges.push(catalog.levels(LEVELS.iter().map(|&segments| {
                enabled[shape]
                    .then(|| geometry::primitive(shape, segments))
                    .flatten()
            })));
            shapes.push(UNIT);
        }
        let custom = self.module.engine.map_or(&[][..], |engine| &engine.shapes);
        let coarse = geometry::coarse_all(custom);
        for (shape, coarse) in custom.iter().zip(coarse) {
            ranges
                .push(catalog.levels(std::iter::once(Some(shape.fine.mesh.clone())).chain(coarse)));
            let fine = &shape.fine;
            let values = fine
                .center
                .iter()
                .chain([&fine.radius])
                .chain(&fine.min)
                .chain(&fine.max);
            let mut row = UNIT;
            row.iter_mut().zip(values).for_each(|(slot, &v)| *slot = v);
            shapes.push(row);
        }
        let used = &self.module.text_glyphs;
        let mut table = Vec::new();
        let mut glyphs = 0;
        for glyph in geometry::glyphs().filter(|g| used.iter().any(|&c| c as u32 == g.code)) {
            glyphs += 1;
            // Spaces advance without a mesh.
            let mut shape = 0;
            if glyph.visible() {
                shape = ranges.len() as u32;
                ranges.push(catalog.levels([
                    Some(glyph.mesh(false)),
                    None,
                    Some(glyph.mesh(true)),
                    None,
                    None,
                ]));
                shapes.push(UNIT);
            }
            table.extend(glyph.code.to_le_bytes());
            table.extend(shape.to_le_bytes());
            table.extend(glyph.metrics.iter().flat_map(|v| v.to_le_bytes()));
        }
        if glyphs != 0 {
            self.table_global("eng_glyphs", U32, &table, true);
        }
        assert!(ranges.len() <= 1 << 16, "mesh indices fit in a short");
        let least = 3 * geometry::VERTEX_BYTES;
        catalog
            .vertices
            .resize(catalog.vertices.len().max(least), 0);
        catalog.indices.resize(catalog.indices.len().max(4), 0);
        let meshes = Meshes {
            vertex_bytes: catalog.vertices.len(),
            index_bytes: catalog.indices.len(),
            count: ranges.len(),
            glyphs,
            painted: custom.iter().any(|m| m.parts.iter().any(|p| p.painted())),
        };
        self.table_global("eng_vertices", U32, &catalog.vertices, true);
        self.table_global("eng_indices", U16, &catalog.indices, true);
        let range: Vec<u8> = ranges
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(u32::to_le_bytes)
            .collect();
        let range_ty = self.named("eng_range");
        self.table_global("eng_mesh_ranges", range_ty, &range, true);
        let shapes: Vec<u8> = shapes
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect();
        self.table_global("eng_shapes", F32, &shapes, true);
        meshes
    }
}
