//! Encode prepared tables in target layout.
use crate::ir::{Constant, ConstantId, Type};
use crate::native::{layout::Layouts, low::Module, world::World};
/// Each worker owns a disjoint range of final rows. Indices and output
/// order are independent of the number of available cores.
pub(super) fn fill_rows(output: &mut [u8], stride: usize, fill: impl Fn(usize, &mut [u8]) + Sync) {
    let rows = output.len() / stride;
    let workers = if output.len() < 1024 * 1024 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(output.len().div_ceil(1024 * 1024))
    };
    if workers == 1 {
        for (row, bytes) in output.chunks_exact_mut(stride).enumerate() {
            fill(row, bytes);
        }
        return;
    }
    let block = rows.div_ceil(workers);
    let fill = &fill;
    std::thread::scope(|scope| {
        for (index, chunk) in output.chunks_mut(block * stride).enumerate() {
            scope.spawn(move || {
                for (offset, bytes) in chunk.chunks_exact_mut(stride).enumerate() {
                    fill(index * block + offset, bytes);
                }
            });
        }
    });
}

/// Only immutable target-layout data crosses worker boundaries.
pub(super) struct Encoder<'a> {
    layouts: &'a Layouts,
    world: &'a World,
    constants: &'a [Constant],
    fields: &'a [ConstantId],
    records: &'a [std::ops::Range<u32>],
    types: &'a [Type],
}

impl<'a> Encoder<'a> {
    pub fn new(module: &'a Module<'_>) -> Self {
        Self {
            layouts: &module.layouts,
            world: &module.world,
            constants: module.constants,
            fields: module.constant_fields,
            records: &module.records,
            types: &module.field_types,
        }
    }

    pub fn column(
        &self,
        output: &mut Vec<u8>,
        ty: Type,
        column: &crate::native::world::Column,
        field: Option<usize>,
    ) -> Option<()> {
        let layout = self.layouts.get(ty);
        if layout.owned {
            return None;
        }
        let stride = layout.size as usize;
        let values = &column.values;
        output.resize(stride.checked_mul(values.len())?, 0);
        let encode = |row: usize, bytes: &mut [u8]| {
            let mut value = values[row];
            if let Some(offset) = field {
                let Constant::Record { ref fields, .. } = self.constants[value.index()] else {
                    unreachable!("prepared field column record");
                };
                value = self.fields[fields.start as usize + offset];
            }
            self.write(bytes, value, ty);
        };
        // Encode the first copy in target layout. Each worker can read that
        // immutable prefix while writing its own range of subsequent copies.
        let mut cursor = 0;
        for &run in &column.copies {
            let first = run.start + run.width;
            fill_rows(
                &mut output[cursor * stride..first * stride],
                stride,
                |i, bytes| encode(cursor + i, bytes),
            );
            let (template, copies) =
                output[run.start * stride..run.end * stride].split_at_mut(run.width * stride);
            fill_rows(copies, stride, |i, bytes| {
                let local = i % run.width;
                if values[first + i] == values[run.start + local] {
                    bytes.copy_from_slice(&template[local * stride..(local + 1) * stride]);
                } else {
                    encode(first + i, bytes);
                }
            });
            cursor = run.end;
        }
        fill_rows(&mut output[cursor * stride..], stride, |i, bytes| {
            encode(cursor + i, bytes)
        });
        Some(())
    }

    /// Match the scalar traversal in semantic::instances, including padding.
    pub(super) fn scalar_layout(
        &self,
        id: ConstantId,
        ty: Type,
        base: usize,
        leaves: &mut Vec<(usize, usize)>,
    ) {
        if let Constant::Record { owner, ref fields } = self.constants[id.index()] {
            for (member, field) in self.records[owner.index()].clone().zip(fields.clone()) {
                let offset = self.layouts.offsets[member as usize] as usize;
                self.scalar_layout(
                    self.fields[field as usize],
                    self.types[member as usize],
                    base + offset,
                    leaves,
                );
            }
        } else {
            leaves.push((base, self.layouts.get(ty).size as usize));
        }
    }

    pub(super) fn write(&self, bytes: &mut [u8], id: ConstantId, ty: Type) {
        match &self.constants[id.index()] {
            Constant::Bool(value) => bytes[0] = u8::from(*value),
            Constant::Int(value) => {
                let size = self.layouts.get(ty).size as usize;
                bytes[..size].copy_from_slice(&value.to_le_bytes()[..size]);
            }
            Constant::F32(value) => bytes[..4].copy_from_slice(&value.to_le_bytes()),
            Constant::F64(value) => bytes[..8].copy_from_slice(&value.to_le_bytes()),
            Constant::Simd4(lanes) => {
                for (i, lane) in lanes.iter().enumerate() {
                    bytes[i * 4..(i + 1) * 4].copy_from_slice(&lane.to_le_bytes());
                }
            }
            Constant::Simd8(lanes) => {
                for (i, lane) in lanes.iter().enumerate() {
                    bytes[i * 4..(i + 1) * 4].copy_from_slice(&lane.to_le_bytes());
                }
            }
            Constant::Duration(value) => bytes[..8].copy_from_slice(&value.to_le_bytes()),
            Constant::Entity(id) => {
                bytes[..8].copy_from_slice(&self.world.location(*id).handle().to_le_bytes())
            }
            Constant::Record { owner, fields } => {
                let members = self.records[owner.index()].clone();
                for (member, field) in members.zip(fields.clone()) {
                    let offset = self.layouts.offsets[member as usize] as usize;
                    self.write(
                        &mut bytes[offset..],
                        self.fields[field as usize],
                        self.types[member as usize],
                    );
                }
            }
            Constant::Array { ty: id, items } => {
                let element = self.layouts.arrays[id.index()].element;
                let stride = self.layouts.get(element).size as usize;
                for (slot, item) in bytes.chunks_exact_mut(stride).zip(items.clone()) {
                    self.write(slot, self.fields[item as usize], element);
                }
            }
            Constant::Unit => bytes[0] = 0,
            Constant::String(_) | Constant::EmptyBuffer => unreachable!("plain column"),
        }
    }
}

pub(super) struct Table {
    pub name: String,
    pub align: u64,
    pub read_only: bool,
    pub bytes: Vec<u8>,
}

/// Keep the input tables until staging so a concurrent cache eviction is harmless.
pub(super) struct DataObject {
    pub key: String,
    tables: Vec<Table>,
}

impl DataObject {
    pub fn prepare(tables: Vec<Table>, clips: &[crate::semantic::audio::Clip]) -> Self {
        use super::{Stage, cache};
        let mut layout = String::from("x86_64-data-1");
        for t in &tables {
            use std::fmt::Write;
            write!(layout, "/{}/{}/{}", t.name, t.align, t.read_only).unwrap();
        }
        let mut parts = vec![layout.as_bytes()];
        parts.extend(tables.iter().map(|t| t.bytes.as_slice()));
        parts.extend(clips.iter().map(|clip| clip.bytes.as_slice()));
        let key = cache::key(&parts) + ".data.o";
        let data = Self { key, tables };
        if let Some(cache) = cache::Cache::open()
            && cache.get(&data.key).is_none()
            && let Ok(stage) = Stage::new(cache.directory())
        {
            let path = stage.0.join("data.o");
            if write(&data.tables, &path).is_ok() {
                let _ = cache.insert(&data.key, &path);
            }
        }
        data
    }

    pub fn stage(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(cache) = super::cache::Cache::open()
            && let Some(src) = cache.get(&self.key)
            && std::fs::hard_link(src, path).is_ok()
        {
            return Ok(());
        }
        write(&self.tables, path)
    }
}

/// Plain target bytes have no relocations. Stream them independently of LLVM.
pub(super) fn write(tables: &[Table], path: &std::path::Path) -> std::io::Result<()> {
    use object::{
        Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope,
        write::{Object, StandardSection, Symbol, SymbolSection},
    };
    let mut elf = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    for table in tables {
        let section = elf.section_id(if table.read_only {
            StandardSection::ReadOnlyData
        } else {
            StandardSection::Data
        });
        let value = elf.append_section_data(section, &table.bytes, table.align);
        elf.add_symbol(Symbol {
            name: table.name.as_bytes().to_vec(),
            value,
            size: table.bytes.len() as u64,
            kind: SymbolKind::Data,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    elf.write_stream(&mut out)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    std::io::Write::flush(&mut out)
}
