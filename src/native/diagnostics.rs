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

pub(super) fn site(source: &Source<'_>, span: Span) -> String {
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
    let name = match hir.library_names.get(&id.index()) {
        Some(name) => name,
        None => decl.name.map_or("", |name| &source.text()[name.range()]),
    };
    let position = site(source, span);
    format!(r#"{{{position},"declaration":{}}}"#, quote(name))
}

pub(super) fn explain(source: &Source<'_>, verified: Verified<'_>, level: &str) -> String {
    let module = verified.module();
    let hir = verified.hir();
    let mut json = format!(
        r#"{{"version":1,"optimization":{},"storage":{{"selected":"{}","entity_locations":{},"table_count":{}}},"queries":["#,
        quote(level),
        "dynamic_archetypes",
        module.world_use.locations,
        module.world.tables.len(),
    );
    let mut separator = "";
    for (id, scan) in module.scans.iter().enumerate() {
        let source = site(source, hir.flows[scan.next.index()].span);
        let selected = scan_layout(module, id);
        let tables = &scan.tables;
        write!(json, r#"{separator}{{"source":{{{source}}},"plan_index":{id},"selected":"{selected}","initial_tables":{tables:?}}}"#).unwrap();
        separator = ",";
    }
    // A write that reaches many rows keeps them out of the baked tree.
    json.push_str("],\"transform_writes\":[");
    let rows = |tables: &[bool]| -> (usize, usize) {
        let reached = tables.iter().zip(&module.world.tables).filter(|(t, _)| **t);
        reached.fold((0, 0), |(n, rows), (_, table)| {
            (n + 1, rows + table.entities.len())
        })
    };
    let mut writes: Vec<_> = module
        .pose_writes
        .iter()
        .map(|write| (rows(&write.tables), write))
        .collect();
    writes.sort_by_key(|&((_, rows), _)| std::cmp::Reverse(rows));
    let mut separator = "";
    for ((tables, rows), write) in writes {
        let work = declaration(source, hir, write.work);
        let position = site(source, write.span);
        write!(json, r#"{separator}{{"source":{{{position}}},"work":{work},"tables":{tables},"initial_rows":{rows}}}"#).unwrap();
        separator = ",";
    }
    json.push_str("],\"parallel\":[");
    let mut separator = "";
    for work in module.schedule.work() {
        let id = work.index();
        if module.functions[id].is_none() {
            continue;
        }
        let source = declaration(source, hir, work);
        let kernels: Vec<_> = (module.execution.parallel.contains_key(&id))
            .then(|| format!("recs_rows_{id}"))
            .into_iter()
            .collect();
        let reason = super::execution::serial_reason(module, work);
        write!(
            json,
            r#"{separator}{{"source":{source},"kernels":{kernels:?},"reason":{}}}"#,
            quote(reason)
        )
        .unwrap();
        separator = ",";
    }
    json.push_str("],\"functions\":[");
    let mut separator = "";
    for (id, function) in module.functions.iter().enumerate() {
        let Some(function) = function else { continue };

        let source = declaration(source, hir, DeclId::from_index(id));
        let mut checks = 0;
        let mut proved = 0;
        let mut indexed_writes = 0;
        let mut claims = 0;
        for block in &module.blocks[function.blocks.clone()] {
            for step in &module.steps[block.code.clone()] {
                use super::low::{Address, Op};
                match step.op {
                    Op::ParallelClaim { .. } => claims += 1,
                    Op::BufferSubscript(base, index) => {
                        let Address::Global(buffer) = module.places[base.0].address else {
                            continue;
                        };
                        if module.buffers.proves_index(buffer, index) {
                            proved += 1;
                        } else {
                            checks += 1;
                        }
                    }
                    Op::Buffer {
                        op: crate::ir::BufferOp::CheckedEnd,
                        ..
                    } => checks += 1,
                    Op::Store(mut place, _) => loop {
                        match module.places[place.0].address {
                            Address::Field(base, _) => place = base,
                            Address::Index(..) => {
                                indexed_writes += 1;
                                break;
                            }
                            _ => break,
                        }
                    },
                    _ => {}
                }
            }
        }
        write!(json, r#"{separator}{{"source":{source},"symbol":"f{id}","inline":{},"lowered_buffer_checks":{checks},"proved_buffer_indices":{proved},"indexed_stores":{indexed_writes},"parallel_claims":{claims}}}"#, function.inline).unwrap();
        separator = ",";
    }
    json.push_str("],\"meshes\":[");
    let shapes = module.engine.map_or(&[][..], |engine| &engine.shapes);
    let mut separator = "";
    for (shape, coarse) in shapes.iter().zip(crate::geometry::coarse_all(shapes)) {
        let levels = std::iter::once(Some(&shape.fine.mesh)).chain(coarse.iter().map(Option::as_ref));
        // A missing level reuses the one before it.
        let triangles: Vec<_> = levels.clone().map(|mesh| mesh.map_or(0, |m| m.triangles())).collect();
        let bytes: usize = levels.flatten().map(|mesh| mesh.bytes()).sum();
        write!(json, r#"{separator}{{"name":{},"triangles":{triangles:?},"bytes":{bytes},"constant_steps":{}}}"#, quote(&shape.name), shape.steps).unwrap();
        separator = ",";
    }
    json.push(']');
    if !module.persist.api.is_empty() {
        let p = module.persist;
        let fields = p
            .fields
            .iter()
            .map(|f| quote(&f.key))
            .collect::<Vec<_>>()
            .join(",");
        let world = p
            .world
            .iter()
            .map(|f| quote(&f.key))
            .collect::<Vec<_>>()
            .join(",");
        write!(json,r#","persistence":{{"game":{},"fields":[{fields}],"world":[{world}],"tracked_stores":{},"block_bytes":4096}}"#,quote(&p.game),module.host.persist_writes.len()).unwrap();
    }
    json
}

fn scan_layout(module: &Module<'_>, id: usize) -> &'static str {
    let scan = &module.scans[id];
    let usage = &module.world_use.scans[id];
    if module.host.scans[id].tracked() {
        "change_window"
    } else if scan.pair_driver {
        "pair_driven"
    } else if usage.virtual_sources {
        "virtual_sources"
    } else {
        "dynamic_archetypes"
    }
}
