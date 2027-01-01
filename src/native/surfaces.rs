//! The shaders and tables of the surfaces of a program.
use super::layout::Layouts;
use crate::ir::{Engine, Hir, Known, Type};
use crate::surface::{self, Word};
use crate::syntax::ast::DeclId;

#[derive(Default)]
pub struct Plan {
    /// Where the values of each surface start and their number, then the
    /// offset times eight plus the kind of every value.
    pub table: Vec<u32>,
    /// Start and size of each shader in `code`: lighting, then box, then stage.
    pub shaders: Vec<u32>,
    pub code: Vec<u32>,
    /// One row for each surface of a mesh part.
    pub materials: Vec<u32>,
    pub stride: u32,
    pub animated: bool,
    /// The resource fields that surfaces read, and their first word of row zero.
    pub world: Vec<(DeclId, u32)>,
}

/// The vertex shaders, then the templates of the fragment shaders.
macro_rules! shaders {
    ($kind:literal) => {
        (
            [
                shaders!($kind, "_vert_0_0"),
                shaders!($kind, "_vert_1_0"),
                shaders!($kind, "_vert_0_1"),
                shaders!($kind, "_vert_1_1"),
                shaders!($kind, "_vert_4_1"),
                shaders!($kind, "_vert_5_1"),
            ],
            [
                shaders!($kind, "_0"),
                shaders!($kind, "_1"),
                shaders!($kind, "_2"),
                shaders!($kind, "_3"),
                shaders!($kind, "_4"),
                shaders!($kind, "_5"),
                shaders!($kind, "_6"),
                shaders!($kind, "_7"),
            ],
        )
    };
    ($kind:literal, $name:literal) => {
        include_bytes!(concat!("runtime/generated/surfaces/", $kind, $name, ".spv")).as_slice()
    };
}
const KINDS: [([&[u8]; 6], [&[u8]; 8]); 2] = [shaders!("mesh"), shaders!("box")];

impl Plan {
    pub fn new(hir: &Hir, layouts: &Layouts, effects: u16) -> Self {
        let Some(engine) = hir.engine.as_ref().filter(|e| !e.surfaces.is_empty()) else {
            return Self::default();
        };
        let mut plan = Self {
            stride: surface::stride(hir, engine),
            animated: engine.animated,
            ..Self::default()
        };
        let color = engine.id(Known::Color).unwrap();
        let mut values = Vec::new();
        // One range for each surface, then one for each resource field read.
        let entries = 2 * (engine.surfaces.len() + engine.world.len());
        for surface in &engine.surfaces {
            let start = values.len();
            offsets(
                hir,
                layouts,
                color,
                Type::Record(surface.component),
                0,
                &mut values,
            );
            let first = entries + start;
            // The highest bit marks what lets light through.
            let count = (values.len() - start) as u32 | (u32::from(surface.sheer) << 31);
            plan.table.extend([first as u32, count]);
        }
        let mut at = 0;
        for &(id, ty) in &engine.world {
            plan.world.push((id, at));
            let mut words = Vec::new();
            let _ = surface::words(hir, color, ty, &mut words);
            at += words.len() as u32;
            let start = values.len();
            offsets(hir, layouts, color, ty, 0, &mut values);
            plan.table
                .extend([(entries + start) as u32, (values.len() - start) as u32]);
        }
        plan.table.extend(values);
        for (row, (surface, data)) in engine.materials.iter().enumerate() {
            plan.materials.push(*surface as u32);
            let ty = Type::Record(engine.surfaces[*surface].component);
            surface::constant_words(hir, color, ty, data, &mut plan.materials);
            plan.materials.resize((row + 1) * plan.stride as usize, 0);
        }
        for lighting in 0..8 {
            for (vertex, fragment) in KINDS {
                if lighting & !effects != 0 {
                    plan.shaders.extend([0; 4]);
                    continue;
                }
                // Items hold a glow in every program that has one.
                let vertex = match (lighting & 4, effects & Engine::BLOOM) {
                    (0, 0) => vertex[usize::from(lighting & 1)],
                    (0, _) => vertex[usize::from(2 + (lighting & 1))],
                    _ => vertex[usize::from(4 + (lighting & 1))],
                };
                let words = vertex.as_chunks().0.iter().map(|&w| u32::from_le_bytes(w));
                plan.shaders
                    .extend([plan.code.len() as u32, words.len() as u32]);
                plan.code.extend(words);
                let Ok(shader) = surface::translate(hir, engine, fragment[usize::from(lighting)])
                else {
                    unreachable!("the semantic pass translated the surfaces");
                };
                plan.shaders
                    .extend([plan.code.len() as u32, shader.words.len() as u32]);
                plan.code.extend(shader.words);
            }
        }
        plan
    }
}

/// The place and kind of each word of `surface::words`.
fn offsets(hir: &Hir, layouts: &Layouts, color: DeclId, ty: Type, at: u64, out: &mut Vec<u32>) {
    match ty {
        Type::Record(id) if id != color => {
            for field in hir.declarations[id.index()].fields.clone() {
                let ty = hir.fields[field as usize].ty;
                let at = at + layouts.offsets[field as usize];
                offsets(hir, layouts, color, ty, at, out);
            }
        }
        Type::Array(id) => {
            let array = hir.arrays[id.index()];
            let size = layouts.get(array.element).size;
            for index in 0..u64::from(array.length) {
                offsets(hir, layouts, color, array.element, at + index * size, out);
            }
        }
        _ => {
            let mut words = Vec::new();
            let _ = surface::words(hir, color, ty, &mut words);
            for (index, word) in words.into_iter().enumerate() {
                // The cases of `eng_paint` in engine/packet.c.
                let kind = match word {
                    Word::Plain => 0,
                    Word::Small { bytes, signed } => u32::from(bytes) + 2 * u32::from(signed),
                    Word::Channel => 5,
                };
                out.push(((at as u32 + index as u32) << 3) | kind);
            }
        }
    }
}
