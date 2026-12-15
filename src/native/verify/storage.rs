use super::{Result, get, require};
use crate::ir::{DeclarationKind, Flow, Hir, Origin, StaticKey, Type};
use crate::native::{low::Module, lower, world};
use crate::syntax::ast::DeclId;

pub(super) fn verify(hir: &Hir, module: &Module<'_>) -> Result {
    let world = &module.world;
    require(
        module.storage.len() == hir.locals.len()
            && module.stable_locals.len() == hir.locals.len()
            && module.parameter_locals.len() == hir.locals.len()
            && module.local_types.len() == hir.locals.len(),
        "local table sizes",
    )?;
    for (index, local) in hir.locals.iter().enumerate() {
        require(
            module.storage[index] == lower::storage(local)
                && module.stable_locals[index] == lower::stable_local(local)
                && module.parameter_locals[index] == matches!(local.origin, Origin::Parameter(_))
                && module.local_types[index] == local.ty,
            "local storage or stability differs from HIR",
        )?;
    }
    require(
        world.locations.len() == hir.declarations.len()
            && world.tables.len() < (u32::MAX - 2) as usize,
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
        let mut components = 0;
        for entry in entries {
            let entry = hir.initial_entries[entry as usize];
            let StaticKey::Component(key) = entry.key else {
                continue;
            };
            components += 1;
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
        require(
            table.signature.len() == components,
            "archetype signature size",
        )?;
    }
    require(entities.next().is_none(), "unused static entity")?;
    for (table, rows) in world.tables.iter().zip(next_row) {
        require(
            (world.dynamic || rows > 0)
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
                                <= i64::MAX as u64 / u64::from(rows.max(1)),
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
                && scan.pairs == world::pair_terms(hir, query)
                && scan.projections == world::projection_terms(hir, query)
                && scan.pair_driver == world::pair_driver(hir, query, &scan.pairs)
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
        for BlockId(target) in block.exit.targets().into_iter().flatten() {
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

pub(super) fn commands(ecs: &super::ecs::Module<'_>, module: &Module<'_>) -> Result {
    if !module.world.dynamic {
        return require(
            module.commands == crate::native::commands::Plan::default()
                && module.payloads.is_empty(),
            "unused command service",
        );
    }
    let mut sites: Vec<_> = ecs
        .command_sites()
        .filter(|site| module.commands.sites.contains_key(site))
        .collect();
    sites.sort_unstable_by_key(crate::native::commands::site_order);
    sites.dedup();
    require(
        !sites.is_empty(),
        "command service without publication effects",
    )?;
    let hir = ecs.hir;
    let mut bindings = vec![None; hir.locals.len()];
    for node in &hir.flows {
        if let Flow::Bind(local, value, _) = node.kind {
            bindings[local.index()] = Some(value);
        }
    }
    let mut world =
        world::World::plan(hir, &module.layouts, true).map_err(|_| "invalid command world")?;
    let plan =
        crate::native::commands::Plan::bind(ecs, &mut world, &module.layouts, &sites, &bindings)
            .map_err(|_| "invalid command plan")?;
    require(
        world == module.world && plan == module.commands,
        "world or typed command plan",
    )
}
