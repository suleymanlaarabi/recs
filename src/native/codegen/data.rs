//! Prepared tables as C string literals. GCC reads them much faster than
//! brace initializers, whose every element becomes an expression.
use super::c::C;
use crate::ir::{Constant, ConstantId, Type};
use std::fmt::Write;

/// Shorter tables stay readable in the generated source.
const MINIMUM: usize = 64;

/// Define an array of `count` values from its bytes. Return false for a short
/// table and leave its definition to the caller.
pub(super) fn array(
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
    table(output, qualifier, ty, name, count, &data);
    true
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

impl C<'_, '_> {
    /// Append one value with the target layout. Strings need an address.
    pub(super) fn constant_bytes(
        &self,
        output: &mut Vec<u8>,
        id: ConstantId,
        ty: Type,
    ) -> Option<()> {
        let layout = self.module.layouts.get(ty);
        let start = output.len();
        match &self.module.constants[id.index()] {
            Constant::Bool(value) => output.push(u8::from(*value)),
            Constant::Int(value) => {
                output.extend(&value.to_le_bytes()[..layout.size as usize]);
            }
            Constant::F32(value) => output.extend(value.to_le_bytes()),
            Constant::F64(value) => output.extend(value.to_le_bytes()),
            Constant::Duration(value) => word(output, *value),
            Constant::Entity(id) => word(output, self.module.world.location(*id).handle()),
            Constant::Record { owner, fields } => {
                let members = self.module.records[owner.index()].clone();
                for (member, field) in members.zip(fields.clone()) {
                    let offset = self.module.layouts.offsets[member as usize] as usize;
                    output.resize(start + offset, 0);
                    let value = self.module.constant_fields[field as usize];
                    self.constant_bytes(output, value, self.module.field_types[member as usize])?;
                }
            }
            Constant::Array { ty: id, items } => {
                let element = self.module.layouts.arrays[id.index()].element;
                for item in items.clone() {
                    let value = self.module.constant_fields[item as usize];
                    self.constant_bytes(output, value, element)?;
                }
            }
            Constant::Unit | Constant::String(_) => return None,
        }
        output.resize(start + layout.size as usize, 0);
        Some(())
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
