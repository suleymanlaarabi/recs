//! Shared source identities for the native diagnostics.
use super::{low::Module, verify::Verified};
use crate::{
    ir::Hir,
    source::{Source, Span},
    syntax::ast::DeclId,
};
use std::fmt::Write;
use std::path::{Component, Path};

pub(super) fn quote(text: &str) -> String {
    let mut json = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' | '\\' => {
                json.push('\\');
                json.push(ch);
            }
            '\0'..='\u{1f}' => write!(json, "\\u{:04x}", u32::from(ch)).unwrap(),
            _ => json.push(ch),
        }
    }
    json.push('"');
    json
}

fn components(path: &Path) -> Vec<Component<'_>> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts
}

fn relative_name(entry: &str, name: &str) -> String {
    let entry = components(Path::new(entry));
    let name = components(Path::new(name));
    let parent = &entry[..entry.len().saturating_sub(1)];
    let common = parent.iter().zip(&name).take_while(|(a, b)| a == b).count();
    let mut path = std::path::PathBuf::new();
    for _ in common..parent.len() {
        path.push("..");
    }
    path.extend(&name[common..]);
    path.to_string_lossy().into_owned()
}

fn site(source: &Source<'_>, span: Span) -> String {
    let index = source
        .files
        .partition_point(|file| file.start <= span.start as usize);
    let (name, start) = index.checked_sub(1).map_or((source.name(), 0), |i| {
        let file = &source.files[i];
        (&*file.name, file.start)
    });
    let name = quote(&relative_name(source.name(), name));
    let start_byte = span.start as usize - start;
    let end_byte = span.end as usize - start;
    format!(r#""file":{name},"start_byte":{start_byte},"end_byte":{end_byte}"#)
}

pub(super) fn declaration(source: &Source<'_>, hir: &Hir, id: DeclId) -> String {
    let decl = &hir.declarations[id.index()];
    let span = decl.name.unwrap_or(hir.declaration_info[id.index()].span);
    let name = decl.name.map_or("", |name| &source.text()[name.range()]);
    let position = site(source, span);
    format!(r#"{{{position},"declaration":{}}}"#, quote(name))
}

pub(super) fn explain(source: &Source<'_>, verified: Verified<'_>, level: &str) -> String {
    let module = verified.module();
    let hir = verified.hir();
    let mut json = format!(
        r#"{{"version":1,"optimization":{},"storage":{{"selected":"{}","entity_locations":{},"table_count":{}}},"fusion":["#,
        quote(level),
        if module.world.dynamic {
            "dynamic_archetypes"
        } else {
            "fixed_archetypes"
        },
        module.world_use.locations,
        module.world.tables.len(),
    );
    let mut separator = "";
    for work in module.schedule.work() {
        let id = work.index();
        if module.functions[id].is_none() {
            continue;
        }
        let name = declaration(source, hir, work);
        let group = module
            .execution
            .fusions
            .groups
            .values()
            .find(|f| f.first.work == work || f.second.work == work);
        if let Some(group) = group {
            write!(json, r#"{separator}{{"source":{name},"decision":"fused","kernel":"recs_fused_{}","tables":{}}}"#,
                group.first.work.index(), group.tables.len()).unwrap();
        } else {
            let reason = super::execution::fusion::Fusions::unfused_reason(module, work);
            write!(json, r#"{separator}{{"source":{name},"decision":"separate","kernel":"f{id}","reason":{}}}"#, quote(reason)).unwrap();
        }
        separator = ",";
    }
    json.push_str("],\"queries\":[");
    let mut separator = "";
    for (id, scan) in module.scans.iter().enumerate() {
        let source = site(source, hir.flows[scan.next.index()].span);
        let selected = scan_layout(module, id);
        let tables = &scan.tables;
        write!(json, r#"{separator}{{"source":{{{source}}},"plan_index":{id},"selected":"{selected}","initial_tables":{tables:?}}}"#).unwrap();
        separator = ",";
    }
    json.push_str("],\"functions\":[");
    let mut separator = "";
    for (id, function) in module.functions.iter().enumerate() {
        if function.is_none() || module.execution.fusions.contains(id) {
            continue;
        }
        let source = declaration(source, hir, DeclId::from_index(id));
        write!(json, r#"{separator}{{"source":{source},"symbol":"f{id}"}}"#).unwrap();
        separator = ",";
    }
    json.push(']');
    json
}

fn scan_layout(module: &Module<'_>, id: usize) -> &'static str {
    let scan = &module.scans[id];
    let usage = &module.world_use.scans[id];
    if module
        .host
        .row_reaction_scans
        .get(&id)
        .is_some_and(|work| module.host.sparse_row_reactions.contains_key(work))
    {
        "sparse_reaction"
    } else if module.host.changed_scans.contains_key(&id) {
        "change_window"
    } else if scan.pair_driver {
        "pair_driven"
    } else if usage.cardinality.is_some() {
        "static_cardinality"
    } else if usage.small.is_some() {
        "small_scan_candidate"
    } else if usage.virtual_sources {
        "virtual_sources"
    } else if module.world.dynamic {
        "dynamic_archetypes"
    } else {
        "fixed_archetypes"
    }
}
