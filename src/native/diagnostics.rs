//! Shared source identities for the native diagnostics.
use super::{low::Module, verify::Verified};
use crate::{
    ir::Hir,
    source::{Source, Span},
    syntax::ast::DeclId,
};
use std::fmt::Write;
use std::path::{Component, Path};

use super::execution::system_graph::{self, Graph, Part};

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

/// The runs of isolated systems of the frame, with their waits.
fn graphs(module: &super::low::Module<'_>) -> Vec<(Vec<DeclId>, Graph)> {
    let mut graphs = Vec::new();
    for part in system_graph::frame(module) {
        let (Part::Slots(slots) | Part::Cadence { slots, .. }) = part;
        for (slots, _) in module.schedule.facts.pieces(slots) {
            let mut rank = slots.start;
            while rank < slots.end {
                let works = system_graph::run(module, rank, slots.end);
                rank += works.len().max(1) as u32;
                if works.len() > 1 {
                    let graph = Graph::new(module, &works);
                    // Chains are listed too: their causes tell what to separate.
                    graphs.push((works, graph));
                }
            }
        }
    }
    graphs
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
        let beside = super::execution::system_reason(module, work);
        write!(
            json,
            r#"{separator}{{"source":{source},"kernels":{kernels:?},"reason":{},"beside":{}}}"#,
            quote(reason),
            quote(beside)
        )
        .unwrap();
        separator = ",";
    }
    // Systems that run at the same time, and what each one waits for.
    json.push_str("],\"systems\":[");
    let mut separator = "";
    for graph in graphs(module) {
        json.push_str(separator);
        json.push('[');
        let (works, graph) = graph;
        for (index, work) in works.iter().enumerate() {
            let mut waits = String::new();
            for &(earlier, data) in &graph.causes[index] {
                if !waits.is_empty() {
                    waits.push(',');
                }
                write!(
                    waits,
                    r#"{{"work":{},"data":{}}}"#,
                    declaration(source, hir, works[earlier]),
                    declaration(source, hir, data)
                )
                .unwrap();
            }
            let comma = if index == 0 { "" } else { "," };
            write!(
                json,
                r#"{comma}{{"source":{},"waits":[{waits}]}}"#,
                declaration(source, hir, *work)
            )
            .unwrap();
        }
        json.push(']');
        separator = ",";
    }
    json.push_str("],\"functions\":[");
    let mut separator = "";
    for (id, function) in module.functions.iter().enumerate() {
        let Some(function) = function else { continue };

        let source = declaration(source, hir, DeclId::from_index(id));
        let mut indexed_writes = 0;
        let mut claims = 0;
        for block in &module.blocks[function.blocks.clone()] {
            for step in &module.steps[block.code.clone()] {
                use super::low::{Address, Op};
                match step.op {
                    Op::ParallelClaim { .. } => claims += 1,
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
        write!(json, r#"{separator}{{"source":{source},"symbol":"f{id}","inline":{},"indexed_stores":{indexed_writes},"parallel_claims":{claims}}}"#, function.inline).unwrap();
        separator = ",";
    }
    json.push_str("],\"meshes\":[");
    let shapes = module.engine.map_or(&[][..], |engine| &engine.shapes);
    let mut separator = "";
    for (shape, coarse) in shapes.iter().zip(crate::geometry::coarse_all(shapes)) {
        let levels =
            std::iter::once(Some(&shape.fine.mesh)).chain(coarse.iter().map(Option::as_ref));
        // A missing level reuses the one before it.
        let triangles: Vec<_> = levels
            .clone()
            .map(|mesh| mesh.map_or(0, |m| m.triangles()))
            .collect();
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
