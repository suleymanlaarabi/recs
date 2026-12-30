//! Static columns, entity locations and component routes.
pub(super) mod archetypes;
pub(super) mod changes;
pub(super) mod dynamic;
pub(super) mod migration;

use super::super::bindings::{column, scan_column};
use super::super::data;
use super::cg::*;
use super::{Gen, Value};
use crate::ir::{LocalId, Site, Type};
use crate::native::low::Presence;
use crate::native::world::{Availability, Column, Initial, Location, record};
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    pub(super) fn world_storage(&mut self) {
        let module = self.module;
        let used = &module.world_use;
        self.archetype_storage();
        for (index, route) in used.routes.iter().enumerate() {
            if let Some((_, address)) = route {
                let component = DeclId::from_index(index);
                self.archetype_route(component, *address);
            }
        }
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
            .any(|&choice| matches!(choice, Initial::Repeat | Initial::Palette))
            && module
                .relations
                .values()
                .all(|plan| plan.initial.is_empty())
        {
            return false;
        }
        self.func("recs_world_init", VOID, &[], 0);
        self.define("recs_world_init", |g, []| {
            for (table, storage) in module.world.tables.iter().enumerate() {
                for (col, &initial) in storage.columns.iter().zip(&module.world_use.initial[table])
                {
                    if initial == Initial::Palette {
                        g.fill_palette(table, col);
                    }
                    if initial != Initial::Repeat {
                        continue;
                    }
                    let len = g.u32(col.values.len() as u64);

                    let ty = Type::Record(col.component);
                    let column = g.var(&column(table, col.component));
                    let value = g.prepared(col.values[0], ty);
                    g.range(U32, g.u32(0), len, |g, row| {
                        g.store(g.elem(column, row), value);
                    });
                }
            }
            g.initialize_pairs();
        });
        true
    }

    /// Copy each row from a table of distinct values. Initial strings are
    /// static, so a copied record owns no reference.
    fn fill_palette(&mut self, table: usize, col: &Column) {
        let ty = Type::Record(col.component);
        let mut values: Vec<Value> = Vec::new();
        let mut rows = Vec::with_capacity(col.values.len() * 4);
        for &id in &col.values {
            let value = self.prepared(id, ty);
            let value = self.const_init(ty, value);
            // LLVM uniques constants, so equal records share one handle.
            let index = values.iter().position(|&v| v == value).unwrap_or_else(|| {
                values.push(value);
                values.len() - 1
            });
            rows.extend((index as u32).to_le_bytes());
        }
        let name = column(table, col.component);
        let element = self.rty(ty);
        let array = self.array(element, values.len() as u64);
        let init = self.const_array(element, &mut values);
        let palette = self.global(&format!("{name}_values"), array, Some(init));
        self.constant(palette);
        let rows = self.table_global(&format!("{name}_rows"), U32, &rows, true);
        let target = self.var(&name);
        let size = self.size(self.size_of(element));
        self.range(
            U32,
            self.u32(0),
            self.u32(col.values.len() as u64),
            |g, row| {
                let from = g.load(g.elem(rows, row));
                let from = g.addr(g.elem(palette, from));
                let to = g.addr(g.elem(target, row));
                g.memcpy(to, from, size);
            },
        );
    }

    pub(super) fn world_drop(&mut self) {
        self.drop_pairs();
        self.archetype_drop();
    }

    /// The pointer type of a component's column.
    pub(super) fn column_pointer(&mut self, component: DeclId) -> Ty {
        let ty = self.rty(Type::Record(component));
        self.ptr(ty)
    }

    pub(super) fn bind_static(&mut self, at: Location, alias: LocalId, site: Site) {
        let local = alias.index();
        if self.module.world_use.locals[local] {
            let component = record(self.module.local_types[local]);
            let row = self.u32(at.row as u64);
            let place = self.seed_column(at.table, component, row);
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
                        // Without a use of its fields, the search only tells the presence.
                        let found = if address { found } else { g.cast(found, U64) };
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
                let found = {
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
                } else {
                    let missing = self.not(found);
                    self.goto_if(missing, no);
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
                }
            }
        }
        self.binding_loan_checks(site, alias, false);
        self.goto(yes);
    }
}
