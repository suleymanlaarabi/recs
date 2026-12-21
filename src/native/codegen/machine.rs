//! Inspect only linked RECS functions. Decode instruction boundaries with
//! LLVM so immediate data that happens to contain 0xe8 isn't counted.
use llvm_sys::disassembler::*;
use object::{Object, ObjectSection, ObjectSymbol, read::elf::ElfFile64};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::ptr::null_mut;

struct Decoder(LLVMDisasmContextRef);
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { LLVMDisasmDispose(self.0) }
    }
}

fn function(name: &str) -> Option<usize> {
    name.split('.').next()?.strip_prefix('f')?.parse().ok()
}

pub(super) fn report(bytes: &[u8], inline: &[bool]) -> Option<String> {
    let elf = ElfFile64::<object::LittleEndian>::parse(bytes).ok()?;
    let text = elf.section_by_name(".text")?;
    let symbols: BTreeMap<_, _> = elf
        .symbols()
        .filter(|s| s.section_index() == Some(text.index()) && s.kind() == object::SymbolKind::Text)
        .filter_map(|s| Some((s.address(), (s.name().ok()?, s.size()))))
        .collect();
    let raw =
        unsafe { LLVMCreateDisasm(c"x86_64-pc-linux-gnu".as_ptr(), null_mut(), 0, None, None) };
    if raw.is_null() {
        return None;
    }
    let decoder = Decoder(raw);
    let mut json = String::from("[");
    let mut separator = "";
    for (&address, &(name, size)) in &symbols {
        if size == 0
            || !(function(name).is_some_and(|id| id < inline.len())
                || name.starts_with("recs_rows_")
                || name.starts_with("recs_fused_"))
        {
            continue;
        }
        let mut code = text.data_range(address, size).ok()??;
        let mut pc = address;
        let mut calls = 0;
        let mut failures = 0;
        let mut packed = 0;
        let mut complete = true;
        while !code.is_empty() {
            let mut output = [0; 256];
            let length = unsafe {
                LLVMDisasmInstruction(
                    decoder.0,
                    code.as_ptr().cast_mut(),
                    code.len() as u64,
                    pc,
                    output.as_mut_ptr(),
                    output.len(),
                )
            };
            if length == 0 {
                complete = false;
                break;
            }
            let mnemonic = unsafe { std::ffi::CStr::from_ptr(output.as_ptr()) }
                .to_bytes()
                .split(|c| c.is_ascii_whitespace())
                .find(|word| !word.is_empty())
                .unwrap_or_default();
            if matches!(
                mnemonic,
                b"addps"
                    | b"addpd"
                    | b"mulps"
                    | b"mulpd"
                    | b"subps"
                    | b"subpd"
                    | b"divps"
                    | b"divpd"
                    | b"vaddps"
                    | b"vaddpd"
                    | b"vmulps"
                    | b"vmulpd"
                    | b"vsubps"
                    | b"vsubpd"
                    | b"vdivps"
                    | b"vdivpd"
                    | b"vfmadd132ps"
                    | b"vfmadd213ps"
                    | b"vfmadd231ps"
                    | b"vfmadd132pd"
                    | b"vfmadd213pd"
                    | b"vfmadd231pd"
                    | b"vfmsub132ps"
                    | b"vfmsub213ps"
                    | b"vfmsub231ps"
                    | b"vfnmadd132ps"
                    | b"vfnmadd213ps"
                    | b"vfnmadd231ps"
            ) {
                packed += 1;
            }
            pc += length as u64;
            let displacement = match &code[..length] {
                [0xe8 | 0xe9, a, b, c, d] => Some(i32::from_le_bytes([*a, *b, *c, *d])),
                [0xeb, d] => Some(*d as i8 as i32),
                _ => None,
            };
            if let Some(delta) = displacement
                && let Some(&(target, _)) = symbols.get(&pc.wrapping_add_signed(delta.into()))
            {
                if function(target).and_then(|i| inline.get(i)) == Some(&true) {
                    calls += 1;
                }
                if target == "recs_fail" {
                    failures += 1;
                }
            }
            code = &code[length..];
        }
        let symbol = crate::native::diagnostics::quote(name);
        write!(json, r#"{separator}{{"symbol":{symbol},"address":{address},"bytes":{size},"decoded":{complete},"direct_inline_calls":{calls},"failure_sites":{failures},"packed_fp_arithmetic":{packed}}}"#).unwrap();
        separator = ",";
    }
    json.push(']');
    Some(json)
}
