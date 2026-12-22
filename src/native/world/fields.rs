use super::{Availability, Binding, WorldUse};
use crate::ir::{FieldId, Hir, LocalId, Origin, Site, Type};
use crate::native::low::{Address, Module, Op, PlaceId};
use crate::syntax::ast::DeclId;
use std::collections::HashMap;

pub(super) fn plan(hir: &Hir, module: &Module<'_>, used: &mut WorldUse) {
    // Field columns have independent addresses. Keep the record ABI wherever a
    // whole value, a loan, or an address-based observer can see the storage.
    if module.world.dynamic
        || !module.projections.is_empty()
        || !module.host.derives.is_empty()
        || !module.host.row_reactions.is_empty()
    {
        return;
    }

    let mut fields = HashMap::<DeclId, Vec<FieldId>>::new();
    for (table, uses) in module.world.tables.iter().zip(&used.columns) {
        if table.entities.len() < 32 {
            continue;
        }
        for (col, &usage) in table.columns.iter().zip(uses) {
            let id = col.component;
            if usage == super::ColumnUse::Scan
                && module.records[id.index()].len() > 1
                && !module.host.versioned.contains(&id.index())
                && !used.routes[id.index()]
                    .as_ref()
                    .is_some_and(|(route, address)| {
                        *address && !matches!(route, super::Route::Regular(_))
                    })
            {
                fields.entry(id).or_default();
            }
        }
    }
    // A runtime loan check compares addresses inside complete records.
    let mut checked = |local: LocalId| {
        if let Type::Record(id) = module.local_types[local.index()] {
            fields.remove(&id);
        }
    };
    for (&(site, _, alias), checks) in &module.loans.checks {
        alias.into_iter().for_each(&mut checked);
        for check in checks {
            if let crate::native::loans::Pointer::Local(local) = check.first {
                checked(local);
            }
        }
        for place in (0..module.places.len()).map(PlaceId) {
            if Site::Value(module.places[place.0].origin) == site
                && let Some(local) = crate::native::execution::fusion::root(module, place)
            {
                checked(local);
            }
        }
    }
    if fields.is_empty() {
        return;
    }

    let mut scans = vec![None; module.local_types.len()];
    for (scan, info) in module.scans.iter().enumerate() {
        for &(local, binding) in &info.bindings {
            if let Binding::Column(component) = binding
                && fields.contains_key(&component)
                && used.locals[local.index()]
                && !info.pair_driver
                && used.scans[scan].column(component).availability == Availability::Always
            {
                scans[local.index()] = Some(scan);
            }
        }
    }
    // A regular point access needs only a checked row number. Keep the
    // column layout for mixed scans and points without manufacturing a record.
    let mut points = HashMap::new();
    for block in &module.blocks {
        use crate::native::low::{Exit, Presence};
        if let Exit::Present {
            input: Presence::Dynamic(_),
            alias,
            ..
        } = block.exit
            && used.locals[alias.index()]
            && let Type::Record(id) = module.local_types[alias.index()]
            && let Some((super::Route::Regular(table), true)) = used.routes[id.index()]
        {
            points.insert(alias, table);
        }
    }
    for (index, &ty) in module.local_types.iter().enumerate() {
        if let Type::Record(component) = ty
            && used.locals[index]
            && matches!(
                hir.locals[index].origin,
                Origin::Query(..) | Origin::Presence(_)
            )
            && scans[index].is_none()
            && !points.contains_key(&crate::ir::LocalId(index as u32))
        {
            fields.remove(&component);
        }
    }
    for step in &module.steps {
        let (mut place, borrow) = match step.op {
            Op::Read { place, .. } | Op::Store(place, _) => (place, false),
            Op::Borrow(_, place, _) => (place, true),
            _ => continue,
        };
        let mut field = None;
        let mut record = borrow;
        let local = loop {
            match module.places[place.0].address {
                Address::Local(local) => break Some(local),
                Address::Global(_) => break None,
                Address::Field(base, member) => {
                    record |= field.replace(member).is_some();
                    place = base;
                }
                // Elements stay in their record: do not split this component.
                Address::Index(base, _) => {
                    record = true;
                    place = base;
                }
            }
        };
        let Some(local) =
            local.filter(|local| scans[local.index()].is_some() || points.contains_key(local))
        else {
            continue;
        };
        let Type::Record(component) = module.local_types[local.index()] else {
            unreachable!("component binding");
        };
        let Some(members) = fields.get_mut(&component) else {
            continue;
        };
        if let Some(field) = field.filter(|_| !record)
            && matches!(
                module.field_types[field.index()],
                Type::Bool
                | Type::Int { .. }
                | Type::Float { .. }
                | Type::Simd { .. }
                | Type::Duration
                | Type::Entity
            )
        {
            if !members.contains(&field) {
                members.push(field);
                if members.len() > 4 {
                    fields.remove(&component);
                }
            }
        } else {
            fields.remove(&component);
        }
    }

    // Prefer records for small working sets and when splitting saves less than
    // half of the bytes per row. Only materialize the fields surviving the proof.
    fields.retain(|&id, fields| {
        let stride = module.layouts.get(Type::Record(id)).size;
        let bytes: u64 = fields
            .iter()
            .map(|field| module.layouts.get(module.field_types[field.index()]).size)
            .sum();
        fields.sort_unstable_by_key(|field| field.index());
        !fields.is_empty() && bytes * 2 <= stride
    });
    if fields.is_empty() {
        return;
    }
    for (index, scan) in scans.iter_mut().enumerate() {
        if let Type::Record(id) = module.local_types[index]
            && !fields.contains_key(&id)
        {
            *scan = None;
        }
    }
    for plan in &mut used.scans {
        if plan
            .columns
            .iter()
            .any(|column| fields.contains_key(&column.component))
        {
            plan.small = None;
        }
    }
    points.retain(|local, _| matches!(module.local_types[local.index()], Type::Record(id) if fields.contains_key(&id)));
    used.point_fields = points;
    used.field_columns = fields;
    used.field_scans = scans;
}
