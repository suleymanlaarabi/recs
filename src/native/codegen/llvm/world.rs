//! Static columns, entity locations and component routes.
use super::super::bindings::{column, entity_array, field_column, scan_column};
use super::super::data;
use super::Gen;
use super::cg::*;
use crate::ir::{Constant, ConstantId, FieldId, LocalId, Site, Type};
use crate::native::low::Presence;
use crate::native::world::{
    Availability, Column, ColumnUse, Initial, Location, Ranks, Route, STATIC_HANDLE_BASE, Segment,
    record,
};
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    pub(super) fn world_storage(&mut self) {
        let module = self.module;
        let world = &module.world;
        let used = &module.world_use;
        if module.commands.migrates() {
            self.archetype_storage();
            for (index, route) in used.routes.iter().enumerate() {
                if let Some((route, address)) = route {
                    let component = DeclId::from_index(index);
                    if matches!(route, Route::Regular(_)) {
                        self.route(component, route, *address);
                    } else {
                        self.archetype_route(component, *address);
                    }
                }
            }
            return;
        }
        for (table, storage) in world.tables.iter().enumerate() {
            if world.dynamic {
                self.dynamic_columns(table);
                continue;
            }
            for ((col, &emit), &initial) in storage
                .columns
                .iter()
                .zip(&used.columns[table])
                .zip(&used.initial[table])
            {
                if emit == ColumnUse::Unused {
                    continue;
                }
                let name = column(table, col.component);
                let read_only = used.read_only(col.component);
                let fields = used.fields(col.component);
                if fields.is_empty() {
                    self.column_image(col, &name, read_only, initial);
                } else {
                    for &field in fields {
                        self.field_image(table, col, field, read_only, initial);
                    }
                }
            }
            if used.entity_arrays[table] {
                self.entity_image(table, &entity_array(table), true);
            }
        }
        if used.locations && !world.dynamic {
            let mut bytes = Vec::new();
            for &entity in &world.entities {
                let at = world.location(entity);
                bytes.extend((at.table as u32).to_le_bytes());
                if used.location_rows {
                    bytes.extend((at.row as u32).to_le_bytes());
                }
            }
            let element = if used.location_rows {
                self.struct_ty("recs_location", &[("table", U32), ("row", U32)])
            } else {
                U32
            };
            self.table_image("recs_locations", element, bytes.into(), true);
        }
        for (index, route) in used.routes.iter().enumerate() {
            if let Some((route, address)) = route {
                self.route(DeclId::from_index(index), route, *address);
            }
        }
    }

    fn field_constant(
        &self,
        col: &Column,
        value: ConstantId,
        field: FieldId,
    ) -> (ConstantId, Type) {
        let Constant::Record { fields, .. } = &self.module.constants[value.index()] else {
            unreachable!("prepared field column record");
        };
        let offset = field.0 - self.module.records[col.component.index()].start;
        let index = fields.start + offset;
        let value = self.module.constant_fields[index as usize];
        (value, self.module.field_types[field.index()])
    }

    fn field_value(&mut self, col: &Column, value: ConstantId, field: FieldId) -> V {
        let (value, ty) = self.field_constant(col, value, field);
        self.prepared(value, ty)
    }

    /// An array global of `len` values of `ty`, initialized from constants.
    fn image(
        &mut self,
        name: &str,
        ty: Type,
        len: usize,
        read_only: bool,
        initial: Initial,
        bytes: impl FnOnce(&data::Encoder<'_>, &mut Vec<u8>) -> Option<()>,
        value: impl Fn(&mut Self, usize) -> V,
    ) -> L {
        let element = self.rty(ty);
        let array = self.array(element, len as u64);
        if initial != Initial::Image {
            return self.global(name, array, None);
        }
        let mut data = Vec::new();
        if bytes(&data::Encoder::new(self.module), &mut data).is_some() {
            return self.table_image(name, element, data.into(), read_only);
        }
        let mut items = Vec::with_capacity(len);
        for row in 0..len {
            let v = value(self, row);
            items.push(self.const_init(ty, v));
        }
        let init = self.const_array(element, &mut items);
        let place = self.global(name, array, Some(init));
        if read_only {
            self.constant(place);
        }
        place
    }

    fn field_image(
        &mut self,
        table: usize,
        col: &Column,
        field: FieldId,
        read_only: bool,
        initial: Initial,
    ) {
        let name = field_column(table, field);
        let offset = field.0 - self.module.records[col.component.index()].start;
        let ty = self.module.field_types[field.index()];
        self.image(
            &name,
            ty,
            col.values.len(),
            read_only,
            initial,
            |encoder, bytes| encoder.column(bytes, ty, col, Some(offset as usize)),
            |g, row| g.field_value(col, col.values[row], field),
        );
    }

    pub(super) fn column_image(
        &mut self,
        col: &Column,
        name: &str,
        read_only: bool,
        initial: Initial,
    ) -> L {
        let ty = Type::Record(col.component);
        self.image(
            name,
            ty,
            col.values.len(),
            read_only,
            initial,
            |encoder, bytes| encoder.column(bytes, ty, col, None),
            |g, row| g.prepared(col.values[row], ty),
        )
    }

    pub(super) fn entity_image(&mut self, table: usize, name: &str, read_only: bool) -> L {
        let world = &self.module.world;
        let entities = &world.tables[table].entities;
        let mut bytes = vec![0; entities.len() * 8];
        data::fill_rows(&mut bytes, 8, |row, bytes| {
            bytes.copy_from_slice(&world.location(entities[row]).handle().to_le_bytes());
        });
        self.table_image(name, U64, bytes.into(), read_only)
    }

    pub(super) fn world_constructor(&mut self) -> bool {
        let module = self.module;
        if !module
            .world_use
            .initial
            .iter()
            .flatten()
            .any(|&choice| choice == Initial::Repeat)
            && module
                .relations
                .values()
                .all(|plan| plan.initial.is_empty())
        {
            return false;
        }
        self.func("recs_world_init", VOID, &[], 0);
        self.define("recs_world_init", &[], |g| {
            for (table, storage) in module.world.tables.iter().enumerate() {
                for (col, &initial) in storage.columns.iter().zip(&module.world_use.initial[table])
                {
                    if initial != Initial::Repeat {
                        continue;
                    }
                    let len = g.u32(col.values.len() as u64);
                    let fields = module.world_use.fields(col.component);
                    if !fields.is_empty() {
                        let values: Vec<_> = fields
                            .iter()
                            .map(|&field| {
                                let v = g.field_value(col, col.values[0], field);
                                (g.var(&field_column(table, field)), v)
                            })
                            .collect();
                        g.range("row", U32, g.u32(0), len, |g| {
                            let row = g.get("row");
                            for &(column, value) in &values {
                                g.assign(g.elem(column, row), value);
                            }
                        });
                        continue;
                    }
                    let ty = Type::Record(col.component);
                    let column = g.var(&column(table, col.component));
                    let value = g.prepared(col.values[0], ty);
                    g.range("row", U32, g.u32(0), len, |g| {
                        let row = g.get("row");
                        g.store(g.elem(column, row), value);
                    });
                }
            }
            g.initialize_pairs();
        });
        true
    }

    pub(super) fn world_drop(&mut self) {
        self.drop_pairs();
        let module = self.module;
        if module.commands.migrates() {
            self.archetype_drop();
            return;
        }
        if module.world.dynamic {
            self.dynamic_world_drop();
            return;
        }
        for (table, storage) in module.world.tables.iter().enumerate() {
            for (col, &used) in storage.columns.iter().zip(&module.world_use.columns[table]) {
                let ty = Type::Record(col.component);
                if used != ColumnUse::Unused
                    && module.world_use.fields(col.component).is_empty()
                    && !module.world_use.read_only(col.component)
                    && module.layouts.get(ty).owned
                {
                    let column = self.var(&column(table, col.component));
                    let len = self.u32(col.values.len() as u64);
                    self.range("row", U32, self.u32(0), len, |g| {
                        let row = g.get("row");
                        g.drop_value(ty, g.elem(column, row));
                    });
                }
            }
        }
    }

    /// The pointer type of a component's column.
    pub(super) fn column_pointer(&mut self, component: DeclId) -> Ty {
        let ty = self.rty(Type::Record(component));
        self.ptr(ty)
    }

    fn route(&mut self, component: DeclId, route: &Route, address: bool) {
        let id = component.index();
        let split = address && !self.module.world_use.fields(component).is_empty();
        let ty = if split {
            U32
        } else if address {
            self.column_pointer(component)
        } else {
            BOOL
        };
        let name = format!("recs_find_{id}");
        self.func(&name, ty, &[U64], attr::INLINE);
        let module = self.module;
        self.define(&name, &["entity"], |g| {
            let missing = g.null(ty);
            match route {
                Route::Missing => g.ret(Some(missing)),
                Route::Regular(table) => {
                    let table = *table;
                    let column = (address && !split).then(|| g.var(&column(table, component)));
                    let found = move |g: &mut Self, row: V| {
                        if split {
                            let row = g.cast(row, U32);
                            g.add(row, g.u32(1))
                        } else if let Some(column) = column {
                            let place = g.elem(column, row);
                            g.addr(place)
                        } else {
                            g.bool(true)
                        }
                    };
                    let segments = module.world.segments(table).unwrap();
                    if let [segment] = segments
                        && segment.ranks == Ranks::Run(1)
                        && segment.period == 1
                    {
                        let entity = g.get("entity");
                        let row = g.sub(entity, g.u64(segment.first_handle()));
                        let inside = g.lt(row, g.u64(segment.rows()));
                        g.if_(inside, |g| {
                            let v = found(g, row);
                            g.ret(Some(v));
                        });
                        g.ret(Some(missing));
                    } else {
                        for segment in segments {
                            g.inverse_segment(segment, &found, missing);
                        }
                        g.ret(Some(missing));
                    }
                }
                Route::Located(tables) => {
                    let (table, row) = if module.world.dynamic {
                        let entity = g.get("entity");
                        let slot = g.call("recs_live_slot", &[entity]);
                        let none = g.eq(slot, g.null(slot.t));
                        g.if_(none, |g| g.ret(Some(missing)));
                        let table = g.load(g.arrow(slot, "table"));
                        let row = g.load(g.arrow(slot, "row"));
                        (table, row)
                    } else {
                        let entity = g.get("entity");
                        let slot = g.sub(entity, g.u64(STATIC_HANDLE_BASE));
                        let len = module.world.entities.len() as u64;
                        let outside = g.ge(slot, g.u64(len));
                        g.if_(outside, |g| g.ret(Some(missing)));
                        let locations = g.g("recs_locations");
                        let at = g.elem(locations, slot);
                        if module.world_use.location_rows {
                            let table = g.load(g.member(at, "table"));
                            let row = g.load(g.member(at, "row"));
                            (table, row)
                        } else {
                            (g.load(at), g.u32(0))
                        }
                    };
                    let s = g.switch(table);
                    for &table in tables {
                        g.case(&s, table as i128);
                        if address {
                            let column = g.var(&column(table, component));
                            let place = g.elem(column, row);
                            let v = g.addr(place);
                            g.ret(Some(v));
                        }
                    }
                    if !address && !tables.is_empty() {
                        let yes = g.bool(true);
                        g.ret(Some(yes));
                    }
                    g.default(&s);
                    g.ret(Some(missing));
                    g.end_switch(s);
                }
            }
        });
    }

    /// Return `found(row)` when the segment holds `entity`.
    fn inverse_segment(
        &mut self,
        segment: &Segment,
        found: &dyn Fn(&mut Self, V) -> V,
        missing: V,
    ) {
        let period = u64::from(segment.period);
        let width = u64::from(segment.ranks.width());
        let base = segment.row;
        let entity = self.get("entity");
        let at = self.sub(entity, self.u64(segment.first_handle()));
        let inside = self.lt(at, self.u64(segment.span()));
        self.if_(inside, |g| {
            let offset = |g: &mut Self, v: V| {
                if base == 0 {
                    v
                } else {
                    g.add(g.u64(base as u64), v)
                }
            };
            let row = match &segment.ranks {
                Ranks::Run(1) if period == 1 => offset(g, at),
                Ranks::Run(1) => {
                    let rank = g.rem(at, g.u64(period));
                    let off = g.ne(rank, g.u64(0));
                    g.if_(off, |g| g.ret(Some(missing)));
                    let row = g.div(at, g.u64(period));
                    offset(g, row)
                }
                Ranks::Run(_) => {
                    let rank = g.rem(at, g.u64(period));
                    let outside = g.ge(rank, g.u64(width));
                    g.if_(outside, |g| g.ret(Some(missing)));
                    let cycle = g.div(at, g.u64(period));
                    let row = g.mul(cycle, g.u64(width));
                    let row = g.add(row, rank);
                    offset(g, row)
                }
                Ranks::Listed(ranks) => {
                    let mut inverse = vec![-1i32; period as usize];
                    for (index, &rank) in ranks.iter().enumerate() {
                        inverse[rank as usize] = index as i32;
                    }
                    let bytes: Vec<u8> = inverse.iter().flat_map(|n| n.to_le_bytes()).collect();
                    let name = format!("recs_inverse_{}", g.ir.globals.len());
                    let table = g.table_global(&name, I32, &bytes, true);
                    let slot = g.rem(at, g.u64(period));
                    let rank = g.load(g.elem(table, slot));
                    let negative = g.lt(rank, g.i32(0));
                    g.if_(negative, |g| g.ret(Some(missing)));
                    let cycle = g.div(at, g.u64(period));
                    let row = g.mul(cycle, g.u64(width));
                    let rank = g.cast(rank, U64);
                    let row = g.add(row, rank);
                    offset(g, row)
                }
            };
            let v = found(g, row);
            g.ret(Some(v));
        });
    }

    pub(super) fn bind_static(&mut self, at: Location, alias: LocalId, site: Site) {
        let local = alias.index();
        if self.module.world_use.locals[local] {
            let component = record(self.module.local_types[local]);
            let row = self.u32(at.row as u64);
            let place = if self.module.commands.migrates() {
                self.seed_column(at.table, component, row)
            } else {
                let column = self.var(&column(at.table, component));
                self.elem(column, row)
            };
            let pointer = self.addr(place);
            self.assign(self.lp(local), pointer);
            self.binding_loan_checks(site, alias, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn present(
        &mut self,
        input: Presence,
        alias: LocalId,
        yes: &str,
        no: &str,
        site: Site,
        known_table: Option<usize>,
        capture: bool,
        memo: bool,
    ) {
        let local = alias.index();
        let ty = self.module.local_types[local];
        let address = self.module.world_use.locals[local];
        let l = format!("l{local}");
        match input {
            Presence::Pair {
                relation,
                source,
                target,
            } => {
                let id = relation.index();
                let relation = self.var(&format!("r{id}"));
                let relation = self.addr(relation);
                let s = self.tv(source);
                let t = self.tv(target);
                let exclusive = self.bool(self.module.relations[&id].exclusive);
                self.profile_query_row(super::profile::POINT_PROBES);
                let pair = self.call("recs_pair_find", &[relation, s, t, exclusive]);
                let missing = self.eq(pair, self.u32(0));
                self.goto_if(missing, no);
                if address {
                    let values = self.get(&format!("r{id}_values"));
                    let at = self.sub(pair, self.u32(1));
                    let place = self.index(values, at);
                    let pointer = self.addr(place);
                    self.set(&l, pointer);
                    let value = self.get(&l);
                    self.capture_value_binding(capture, s, id, t, value);
                }
            }
            Presence::OptionalLocal { source, .. } => {
                let source = self.get(&format!("l{}", source.index()));
                let missing = self.eq(source, self.null(source.t));
                self.goto_if(missing, no);
                if address {
                    self.set(&l, source);
                }
            }
            Presence::Dynamic(entity) => {
                let component = record(ty);
                let index = component.index();
                let input = self.tv(entity);
                let mut outputs = Vec::new();
                if self.module.host.point_version_locals.contains(&alias.0) {
                    let versions = self.var(&format!("{l}_versions"));
                    let row = self.var(&format!("{l}_row"));
                    outputs.push(self.addr(versions));
                    outputs.push(self.addr(row));
                } else if self.module.host.point_version_components.contains(&index) {
                    outputs.push(self.null(PVOID));
                    outputs.push(self.null(PVOID));
                }
                if memo {
                    let memo = self.var(&format!("memo{local}"));
                    let at = self.var(&format!("memo{local}_at"));
                    let last = self.load(memo);
                    let changed = self.ne(input, last);
                    self.if_(changed, |g| {
                        g.store(memo, input);
                        g.profile_query_row(super::profile::POINT_PROBES);
                        let found = g.call(&format!("recs_find_{index}"), &[input]);
                        let found = g.cast(found, PVOID);
                        g.store(at, found);
                    });
                    let found = self.load(at);
                    let missing = self.eq(found, self.null(PVOID));
                    self.goto_if(missing, no);
                    if address {
                        self.set(&l, found);
                    }
                    self.binding_loan_checks(site, alias, false);
                    self.goto(yes);
                    return;
                }
                let found = if let Some(&root) = self.module.world_use.shared_slots.get(&alias) {
                    let slot = self.var(&format!("slot_{}", root.index()));
                    if alias == root {
                        let live = self.call("recs_live_slot", &[input]);
                        self.assign(slot, live);
                        let missing = self.eq(live, self.null(live.t));
                        self.goto_if(missing, no);
                    }
                    let mut args = vec![self.load(slot)];
                    args.extend(outputs);
                    self.profile_query_row(super::profile::POINT_PROBES);
                    self.call(&format!("recs_at_{index}"), &args)
                } else {
                    let mut args = vec![input];
                    args.extend(outputs);
                    self.profile_query_row(super::profile::POINT_PROBES);
                    self.call(&format!("recs_find_{index}"), &args)
                };
                if address {
                    self.set(&l, found);
                    let value = self.get(&l);
                    let missing = self.eq(value, self.null(value.t));
                    self.goto_if(missing, no);
                    if !self.module.projections.contains_key(&index) {
                        let zero = self.u64(0);
                        self.capture_value_binding(capture, input, index, zero, value);
                    }
                } else {
                    let missing = self.not(found);
                    self.goto_if(missing, no);
                }
            }
            Presence::Scan { scan, .. } if let Some(table) = known_table => {
                let component = record(ty);
                if self.module.world.tables[table].column(component).is_none() {
                    self.goto(no);
                    return;
                }
                if address {
                    let column = self.var(&column(table, component));
                    let row = self.get(&format!("q{scan}_row"));
                    let place = self.elem(column, row);
                    let pointer = self.addr(place);
                    self.set(&l, pointer);
                }
            }
            Presence::Scan { scan, .. } => {
                let component = record(ty);
                let plan = self.module.world_use.scans[scan].column(component);
                let base = scan_column(scan, component);
                match plan.availability {
                    Availability::Never => {
                        self.goto(no);
                        return;
                    }
                    Availability::Mixed => {
                        let b = self.load(self.var(&base));
                        let missing = self.not(b);
                        self.goto_if(missing, no);
                    }
                    Availability::Always => {}
                }
                if address {
                    let row = self.get(&format!("q{scan}_row"));
                    let place = self.elem(self.var(&base), row);
                    let pointer = self.addr(place);
                    self.set(&l, pointer);
                    if capture {
                        let sources = self.var(&format!("q{scan}_virtual_sources"));
                        let source = self.load(self.elem(sources, row));
                        let zero = self.u64(0);
                        let value = self.get(&l);
                        self.capture_value_binding(true, source, component.index(), zero, value);
                    }
                }
            }
        }
        self.binding_loan_checks(site, alias, false);
        self.goto(yes);
    }
}
