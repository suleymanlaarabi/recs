use super::{Result, get, require};
use crate::ir::{DeclarationKind, Flow, Hir, Origin, StaticKey, Type};
use crate::native::{low::Module, lower, world};

pub(super) fn verify(ecs: &super::ecs::Module<'_>, module: &Module<'_>) -> Result {
    verify_cells(module)?;
    require(ecs.valid_batches(), "retained template ranks")?;
    let hir = ecs.hir;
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
        world.locations.len() == ecs.world_slots() && world.tables.len() < (u32::MAX - 2) as usize,
        "static location table size",
    )?;
    let mut entities = world.entities.iter();
    let mut next_row = vec![0; world.tables.len()];
    let mut segment = vec![0; world.tables.len()];
    for (index, node) in hir.declaration_info.iter().enumerate() {
        require(
            world.locations[index].is_some() == matches!(node.kind, DeclarationKind::Entity),
            "initial entity location",
        )?;
    }
    let mut expected = Vec::new();
    for instance in ecs.rows() {
        let decl = instance.id;
        let at = world.locations[decl.index()].ok_or("missing initial entity")?;
        require(
            world.entities.get(at.index as usize) == Some(&decl) && entities.next() == Some(&decl),
            "static handle assignment",
        )?;
        let table = get(&world.tables, at.table)?;
        require(
            at.row == next_row[at.table] && table.entities.get(at.row as usize) == Some(&decl),
            "static row assignment",
        )?;
        next_row[at.table] += 1;
        if let Some(segments) = &table.identity {
            let cursor = &mut segment[at.table];
            while segments
                .get(*cursor)
                .is_some_and(|s| u64::from(at.row) >= s.end())
            {
                *cursor += 1;
            }
            let s = get(segments, *cursor)?;
            let local = u64::from(at.row)
                .checked_sub(u64::from(s.row))
                .ok_or("static row identity")?;
            require(
                s.slot_of(local) == u64::from(at.index)
                    && s.row_of(u64::from(at.index)) == Some(u64::from(at.row)),
                "static row identity",
            )?;
        }
        if instance.id != instance.template {
            // The first row proved the signature and tag membership. Check
            // only the table assignment and the copied or remapped payloads.
            let template = world.location(instance.template);
            require(template.table == at.table, "template table assignment")?;
            expected.clear();
            for col in &table.columns {
                expected.push(*get(&col.values, template.row as usize)?);
            }
            for (entry, value) in instance.patches() {
                if let StaticKey::Component(key) = hir.initial_entries[entry as usize].key {
                    let index = table
                        .columns
                        .binary_search_by_key(&key.index(), |c| c.component.index())
                        .map_err(|_| "missing patched column")?;
                    expected[index] = value;
                }
            }
            require(
                table
                    .columns
                    .iter()
                    .zip(&expected)
                    .all(|(col, value)| col.values.get(at.row as usize) == Some(value)),
                "column differs from repeated template",
            )?;
            continue;
        }
        let entries = instance.entries.clone();
        let mut components = 0;
        for entry in entries {
            let entry = instance.entry(hir, entry);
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
        if let Some(segments) = &table.identity {
            let mut row = 0;
            for s in segments {
                require(
                    s.valid() && u64::from(s.row) == row,
                    "static identity segment",
                )?;
                row = s.end();
            }
            require(row == rows as u64, "static identity coverage")?;
        }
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
                    let mut end = 0;
                    for run in &col.copies {
                        require(
                            run.start >= end
                                && run.start < run.end
                                && run.end <= col.values.len()
                                && run.width > 0
                                && (run.end - run.start).is_multiple_of(run.width),
                            "invalid repeated column range",
                        )?;
                        end = run.end;
                    }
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
        world::World::plan(ecs, &module.layouts, true).map_err(|_| "invalid command world")?;
    let plan =
        crate::native::commands::Plan::bind(ecs, &mut world, &module.layouts, &sites, &bindings)
            .map_err(|_| "invalid command plan")?;
    require(
        world == module.world && plan == module.commands,
        "world or typed command plan",
    )
}

fn verify_cells(module: &Module<'_>) -> Result {
    use crate::ir::Engine;
    let plan = &module.engine_cells;
    let mut leaves = 1usize; // GPU identity item
    for template in &plan.templates {
        leaves = leaves.checked_add(template.len()).ok_or("template size")?;
        for leaf in template {
            require(
                module.engine_meshes.get(leaf.mesh) == Some(&true)
                    && (leaf.bloom.intensity == 0. || module.engine_effects & Engine::BLOOM != 0),
                "template mesh or bloom feature",
            )?;
        }
    }
    let stride = if module.engine_effects & Engine::BLOOM != 0 {
        64
    } else {
        48
    };
    require(
        leaves <= u32::MAX as usize / stride && plan.sets.len() <= u32::MAX as usize,
        "template buffer size",
    )?;
    let mut lights = 0usize;
    for (&index, tree) in &plan.trees {
        let set = get(&plan.sets, index)?;
        require(
            set.irregular()
                && set.anchors.is_empty()
                && set.lights.is_empty()
                && tree.valid(set.count),
            "static placement tree",
        )?;
    }
    let mut anchors = std::collections::HashSet::new();
    for set in &plan.sets {
        if !set.anchors.is_empty() {
            require(
                set.anchors.len() == set.count as usize
                    && set.lights.is_empty()
                    && set.ranges.is_empty()
                    && set.columns.iter().all(Option::is_none)
                    && module.engine.is_some_and(|e| e.hierarchy()),
                "anchor set",
            )?;
            for &id in &set.anchors {
                let slot = get(&module.world.locations, id.index())?.ok_or("missing anchor")?;
                require(
                    anchors.insert(id)
                        && module.world.entities.get(slot.index as usize) == Some(&id),
                    "anchor slot",
                )?;
            }
        }
        let template = get(&plan.templates, set.leaves)?;
        require(
            set.count > 0
                && set
                    .columns
                    .iter()
                    .flatten()
                    .all(|c| c.len() == set.count as usize)
                && if set.irregular() {
                    set.expressions.iter().all(Option::is_none)
                } else {
                    set.ranges.len() <= 32
                        && set
                            .ranges
                            .iter()
                            .try_fold(1u32, |n, &(lo, hi)| n.checked_mul(hi.checked_sub(lo)?))
                            == Some(set.count)
                },
            "render placement domain",
        )?;
        require(set.validate(template).is_some(), "invalid template bounds")?;
        lights = lights.checked_add(set.lights.len()).ok_or("light range")?;
        require(
            lights <= u32::MAX as usize
                && (lights == 0 || module.engine_effects & Engine::LOCAL_LIGHTS != 0)
                && (!set.lights.iter().any(|light| light.shadows)
                    || module.engine_effects & Engine::SHADOWS != 0),
            "template light features",
        )?;
    }
    Ok(())
}
