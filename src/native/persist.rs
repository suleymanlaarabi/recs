//! A single field layout description shared by the executable and schema tools.
use super::layout::Layouts;
use crate::ir::{Hir, Type};
use serde_json::{Value, json};

fn describe(m: &Hir, layouts: &Layouts, ty: Type) -> String {
    match ty {
        Type::Int { bits, signed } => format!("{}{bits}", if signed { 'i' } else { 'u' }),
        Type::Duration => "d".into(),
        Type::Float { bits } => format!("f{bits}"),
        Type::String => "s".into(),
        Type::Enum(id) => format!("e({})", m.persist.variants[&id.index()]),
        Type::Bool => "b".into(),
        // The number of a saved instance.
        Type::Entity => "u64".into(),
        Type::Record(id) => {
            let mut out = String::from("{");
            for n in m.declarations[id.index()].fields.clone() {
                let i = n as usize;
                // Stored on their own, see `Plan::split`.
                if matches!(m.fields[i].ty, Type::String | Type::Buffer(_)) {
                    continue;
                }
                out.push_str(&format!(
                    "{}:{}:{};",
                    m.persist.member_names[&i],
                    layouts.offsets[i],
                    describe(m, layouts, m.fields[i].ty)
                ));
            }
            out.push('}');
            out
        }
        Type::Buffer(id) => describe(m, layouts, layouts.arrays[id.index()].element),
        Type::Array(id) => {
            let a = layouts.arrays[id.index()];
            format!(
                "[{},{}:{}]",
                a.length,
                layouts.get(a.element).size,
                describe(m, layouts, a.element)
            )
        }
        _ => unreachable!("verified persistence type"),
    }
}

pub(super) fn descriptors(hir: &Hir, layouts: &Layouts) -> Vec<String> {
    hir.persist
        .fields
        .iter()
        .map(|f| hir.persist.ty(hir, f))
        .chain(
            hir.persist
                .world
                .iter()
                .map(|w| hir.fields[w.member as usize].ty),
        )
        .map(|ty| describe(hir, layouts, ty))
        .collect()
}

pub fn persistence_schema(hir: &Hir) -> Result<Value, String> {
    let p = &hir.persist;
    if p.game.is_empty() {
        return Err("program does not import persist".into());
    }
    let layouts = Layouts::compute(hir).map_err(|e| format!("cannot compute layout: {e:?}"))?;
    let types = descriptors(hir, &layouts);
    let mut fields = std::collections::BTreeMap::new();
    for (f, ty) in p.fields.iter().zip(&types) {
        let buffer = matches!(p.ty(hir, f), Type::Buffer(_));
        fields.insert(&f.storage_key,json!({"name":f.key,"scope":(["settings","profile","save"][f.scope as usize]),"type":ty,"buffer":buffer,"range":f.range}));
    }
    for (f, ty) in p.world.iter().zip(&types[p.fields.len()..]) {
        fields.insert(&f.key, json!({"scope":"world","type":ty}));
    }
    Ok(json!({"game":p.game,"format":1,"fields":fields}))
}
