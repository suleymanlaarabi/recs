//! Prepared tables use target bytes, either embedded in standalone C or linked as objects.
use crate::ir::{Constant, ConstantId, Type};
use crate::native::{layout::Layouts, low::Module, world::World};
use std::fmt::Write;
use std::sync::LazyLock;

/// Shorter tables stay readable in the generated source.
const MINIMUM: usize = 64;

pub(super) struct Image {
    pub name: String,
    pub read_only: bool,
    pub bytes: LazyLock<Vec<u8>, Box<dyn FnOnce() -> Vec<u8> + Send + Sync>>,
}

#[derive(Default)]
pub(super) struct Images {
    separate: bool,
    pub tables: Vec<Image>,
}

impl Images {
    pub fn new(artifact: super::Artifact) -> Self {
        Self {
            separate: !matches!(artifact, super::Artifact::C),
            tables: Vec::new(),
        }
    }

    /// Define an array of `count` values from its bytes. Return false for a short
    /// table and leave its definition to the caller.
    pub(super) fn array(
        &mut self,
        output: &mut String,
        qualifier: &str,
        ty: &str,
        name: &str,
        count: usize,
        fill: impl FnOnce(&mut Vec<u8>) -> Option<()>,
    ) -> bool {
        if count < MINIMUM {
            return false;
        }
        let mut data = Vec::new();
        if fill(&mut data).is_none() {
            return false;
        }
        self.table(output, qualifier, ty, name, count, data);
        true
    }

    pub fn table(
        &mut self,
        output: &mut String,
        qualifier: &str,
        ty: &str,
        name: &str,
        count: usize,
        data: Vec<u8>,
    ) {
        self.generate(output, qualifier, ty, name, count, data.len(), move || data);
    }

    /// The C declaration needs only the target size. Large tables can be
    /// filled while GCC is compiling the program.
    pub fn generate(
        &mut self,
        output: &mut String,
        qualifier: &str,
        ty: &str,
        name: &str,
        count: usize,
        size: usize,
        fill: impl FnOnce() -> Vec<u8> + Send + Sync + 'static,
    ) {
        if self.separate && size >= 4096 {
            writeln!(output, "extern {qualifier}{ty} {name}[{count}];").unwrap();
            writeln!(
                output,
                "_Static_assert(sizeof({name}) == {size}, \"table layout\");"
            )
            .unwrap();
            self.tables.push(Image {
                name: name.into(),
                read_only: qualifier == "const ",
                bytes: LazyLock::new(Box::new(move || {
                    let bytes = fill();
                    assert_eq!(bytes.len(), size);
                    bytes
                })),
            });
        } else {
            table(output, qualifier, ty, name, count, &fill());
        }
    }

    pub fn bytes(&mut self, output: &mut String, name: &str, mut data: Vec<u8>) {
        if self.separate && data.len() >= 4096 {
            data.push(0);
            writeln!(
                output,
                "extern const _Alignas(16) char {name}[{}];",
                data.len()
            )
            .unwrap();
            self.tables.push(Image {
                name: name.into(),
                read_only: true,
                bytes: LazyLock::new(Box::new(move || data)),
            });
        } else {
            bytes(output, name, &data);
        }
    }
}

/// Define an array of any length from bytes in the target layout.
pub(super) fn table(
    output: &mut String,
    qualifier: &str,
    ty: &str,
    name: &str,
    count: usize,
    data: &[u8],
) {
    write!(
        output,
        "static {qualifier}union {{ char bytes[{}]; {ty} values[{count}]; }} {name}_image = {{",
        data.len() + 1
    )
    .unwrap();
    lines(output, data);
    writeln!(output, "}};\n#define {name} {name}_image.values").unwrap();
}

/// Append a little-endian handle or integer.
pub(super) fn word(output: &mut Vec<u8>, value: u64) {
    output.extend(value.to_le_bytes());
}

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
        values: &[ConstantId],
        field: Option<usize>,
    ) -> Option<()> {
        let layout = self.layouts.get(ty);
        if layout.owned {
            return None;
        }
        let stride = layout.size as usize;
        output.resize(stride.checked_mul(values.len())?, 0);
        fill_rows(output, stride, |row, bytes| {
            let mut value = values[row];
            if let Some(offset) = field {
                let Constant::Record { ref fields, .. } = self.constants[value.index()] else {
                    unreachable!("prepared field column record");
                };
                value = self.fields[fields.start as usize + offset];
            }
            self.write(bytes, value, ty);
        });
        Some(())
    }

    fn write(&self, bytes: &mut [u8], id: ConstantId, ty: Type) {
        match &self.constants[id.index()] {
            Constant::Bool(value) => bytes[0] = u8::from(*value),
            Constant::Int(value) => {
                let size = self.layouts.get(ty).size as usize;
                bytes[..size].copy_from_slice(&value.to_le_bytes()[..size]);
            }
            Constant::F32(value) => bytes[..4].copy_from_slice(&value.to_le_bytes()),
            Constant::F64(value) => bytes[..8].copy_from_slice(&value.to_le_bytes()),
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
            Constant::String(_) => unreachable!("plain column"),
        }
    }
}

/// Define a byte array aligned for any scalar. It ends with one extra NUL.
pub(super) fn bytes(output: &mut String, name: &str, data: &[u8]) {
    output.reserve(data.len() * 3 + data.len() / 32 + 80);
    write!(output, "static const _Alignas(16) char {name}[] =").unwrap();
    lines(output, data);
    output.push_str(";\n");
}

fn lines(output: &mut String, data: &[u8]) {
    for line in data.chunks(64) {
        output.push_str("\n    \"");
        literal(output, line);
        output.push('"');
    }
}

// A short octal escape must not absorb a digit that follows it.
fn literal(output: &mut String, data: &[u8]) {
    let mut data = data.iter().copied().peekable();
    while let Some(byte) = data.next() {
        match byte {
            b'"' | b'\\' | b'?' => {
                output.push('\\');
                output.push(byte.into());
            }
            b' '..=b'~' => output.push(byte.into()),
            _ if data.peek().is_some_and(u8::is_ascii_digit) => {
                write!(output, "\\{byte:03o}").unwrap();
            }
            _ => write!(output, "\\{byte:o}").unwrap(),
        }
    }
}
