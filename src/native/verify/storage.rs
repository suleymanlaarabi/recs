use super::{Result, get, require};
use crate::ir::{DeclarationKind, Flow, Hir, Origin, StaticKey, Type};
use crate::native::{low::Module, lower, world};
use crate::syntax::ast::DeclId;

pub(super) fn verify(hir: &Hir, module: &Module<'_>) -> Result {
    let world = &module.world;
    require(
        module.storage.len() == hir.locals.len()
            && module.stable_locals.len() == hir.locals.len()
            && module.local_types.len() == hir.locals.len(),
        "local table sizes",
    )?;
    for (index, local) in hir.locals.iter().enumerate() {
        require(
            module.storage[index] == lower::storage(local)
                && module.stable_locals[index] == lower::stable_local(local)
                && module.local_types[index] == local.ty,
            "local storage or stability differs from HIR",
        )?;
    }
    require(
        world.locations.len() == hir.declarations.len(),
        "static location table size",
    )?;
    let mut entities = world.entities.iter();
    let mut next_row = vec![0; world.tables.len()];
    for (index, node) in hir.declaration_info.iter().enumerate() {
        let decl = DeclId::from_index(index);
        let Some(at) = world.locations[index] else {
            require(
                !matches!(node.kind, DeclarationKind::Entity),
                "missing initial entity",
            )?;
            continue;
        };
        require(
            matches!(node.kind, DeclarationKind::Entity)
                && world.entities.get(at.index as usize) == Some(&decl)
                && entities.next() == Some(&decl),
            "static handle assignment",
        )?;
        let table = get(&world.tables, at.table)?;
        require(
            at.row == next_row[at.table] && table.entities.get(at.row as usize) == Some(&decl),
            "static row assignment",
        )?;
        next_row[at.table] += 1;
        let entries = hir.declarations[index].initial_entries.clone();
        require(
            table.signature.len() == entries.len(),
            "archetype signature size",
        )?;
        for entry in entries {
            let entry = hir.initial_entries[entry as usize];
            let StaticKey::Component(key) = entry.key else {
                return Err("relation in static world".into());
            };
            require(
                table
                    .signature
                    .binary_search_by_key(&key.index(), |id| id.index())
                    .is_ok(),
                "archetype signature differs from HIR",
            )?;
            require(
                table
                    .column(key)
                    .and_then(|col| col.values.get(at.row as usize))
                    .copied()
                    == entry.value,
                "column initial value differs from HIR",
            )?;
        }
    }
    require(entities.next().is_none(), "unused static entity")?;
    for (table, rows) in world.tables.iter().zip(next_row) {
        require(
            rows > 0
                && rows as usize == table.entities.len()
                && table
                    .signature
                    .windows(2)
                    .all(|keys| keys[0].index() < keys[1].index())
                && table
                    .columns
                    .windows(2)
                    .all(|cols| cols[0].component.index() < cols[1].component.index()),
            "invalid static archetype",
        )?;
        let mut columns = table.columns.iter();
        for &key in &table.signature {
            match get(&hir.declaration_info, key.index())?.kind {
                DeclarationKind::Tag => {}
                DeclarationKind::Component => {
                    let col = columns.next().ok_or("missing component column")?;
                    require(
                        col.component == key
                            && col.values.len() == rows as usize
                            && module.layouts.get(Type::Record(key)).size
                                <= i64::MAX as u64 / u64::from(rows),
                        "invalid component column",
                    )?;
                }
                _ => return Err("invalid archetype key".into()),
            }
        }
        require(columns.next().is_none(), "column outside archetype")?;
    }
    let mut matches = vec![None; hir.queries.len()];
    for scan in &module.scans {
        let Flow::QueryNext {
            query, ref locals, ..
        } = get(&hir.flows, scan.next.index())?.kind
        else {
            return Err("scan iterator origin".into());
        };
        require(
            query == scan.query
                && scan.tables.as_ref()
                    == matches[query.index()]
                        .get_or_insert_with(|| world.matches(hir, query))
                        .as_slice()
                && scan.bindings.len() == locals.len(),
            "query plan differs from HIR",
        )?;
        for (&local, &(bound, binding)) in hir.local_lists
            [locals.start as usize..locals.end as usize]
            .iter()
            .zip(&scan.bindings)
        {
            let Origin::Query(id, desc) = hir.locals[local.index()].origin else {
                return Err("invalid row binding origin".into());
            };
            require(
                local == bound && id == query && binding == world::Binding::of(hir, desc),
                "row binding differs from HIR",
            )?;
        }
    }
    Ok(())
}

pub(super) fn plans(hir: &Hir, module: &Module<'_>) -> Result {
    use crate::native::low::{BlockId, Exit};
    require(
        world::WorldUse::plan(hir, module) == module.world_use,
        "world emission plan",
    )?;
    if !module
        .world_use
        .scans
        .iter()
        .any(|scan| scan.small.is_some())
    {
        return Ok(());
    }
    let mut clones = vec![None; module.blocks.len()];
    for (id, scan) in module.world_use.scans.iter().enumerate() {
        if let Some(small) = &scan.small {
            for block in &small.blocks {
                require(
                    clones[block.0].replace((id, small.next.0)).is_none(),
                    "overlapping specialized scans",
                )?;
            }
        }
    }
    for (index, block) in module.blocks.iter().enumerate() {
        let targets = match block.exit {
            Exit::Jump(target) | Exit::ScanStart { next: target, .. } => [Some(target), None],
            Exit::Branch(_, yes, no)
            | Exit::Present { yes, no, .. }
            | Exit::ScanNext {
                row: yes, end: no, ..
            } => [Some(yes), Some(no)],
            Exit::Return(_) => [None, None],
        };
        for BlockId(target) in targets.into_iter().flatten() {
            if let Some((scan, next)) = clones[target] {
                require(
                    clones[index] == Some((scan, next))
                        || (index == next
                            && matches!(block.exit, Exit::ScanNext { row, .. } if row.0 == target)),
                    "control flow enters a specialized scan body",
                )?;
            }
        }
    }
    Ok(())
}
