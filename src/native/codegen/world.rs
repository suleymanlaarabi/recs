use super::c::{C, c_type, t};
use super::data;
use crate::ir::{Constant, ConstantId, FieldId, LocalId, Site, Type};
use crate::native::low::Presence;
use crate::native::world::{
    Availability, Column, ColumnUse, Initial, Location, Ranks, Route, STATIC_HANDLE_BASE, Segment,
    record,
};
use crate::syntax::ast::DeclId;

pub(super) fn column(table: usize, component: DeclId) -> String {
    format!("w{table}_c{}", component.index())
}

pub(super) fn entity_array(table: usize) -> String {
    format!("w{table}_entities")
}

pub(super) fn field_column(table: usize, field: FieldId) -> String {
    format!("w{table}_field_{}", field.index())
}

impl C<'_, '_> {
    pub(super) fn world_storage(&mut self) {
        let world = &self.module.world;
        let used = &self.module.world_use;
        if self.module.commands.migrates() {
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
                let qualifier = self.column_qualifier(col.component);
                let fields = used.fields(col.component);
                if fields.is_empty() {
                    self.column_image(col, &name, qualifier, initial);
                } else {
                    for &field in fields {
                        self.field_image(table, col, field, qualifier, initial);
                    }
                }
            }
            if used.entity_arrays[table] {
                self.entity_image(table, &entity_array(table), "const ");
            }
        }
        if used.locations && !world.dynamic {
            let ty = if used.location_rows {
                "struct { uint32_t table, row; }"
            } else {
                "uint32_t"
            };
            self.line(format_args!("static const {ty} recs_locations[] = {{"));
            self.indent += 1;
            for &entity in &world.entities {
                let at = world.location(entity);
                if used.location_rows {
                    self.line(format_args!("{{{}, {}}},", at.table, at.row));
                } else {
                    self.line(format_args!("{},", at.table));
                }
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
        for (index, route) in used.routes.iter().enumerate() {
            if let Some((route, address)) = route {
                self.route(DeclId::from_index(index), route, *address);
            }
        }
    }

    fn field_value(&self, col: &Column, value: ConstantId, field: FieldId) -> String {
        let (value, ty) = self.field_constant(col, value, field);
        self.prepared(value, ty, true)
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

    fn field_image(
        &mut self,
        table: usize,
        col: &Column,
        field: FieldId,
        qualifier: &str,
        initial: Initial,
    ) {
        let name = field_column(table, field);
        let ty = c_type(self.module.field_types[field.index()]);
        let len = col.values.len();
        if initial != Initial::Image {
            self.line(format_args!("static {ty} {name}[{len}];"));
            return;
        }
        let offset = field.0 - self.module.records[col.component.index()].start;
        let field_type = self.module.field_types[field.index()];
        let packed = self
            .images
            .array(&mut self.out, qualifier, &ty, &name, len, |bytes| {
                data::Encoder::new(self.module).column(
                    bytes,
                    field_type,
                    &col.values,
                    Some(offset as usize),
                )
            });
        if packed {
            return;
        }
        self.line(format_args!("static {qualifier}{ty} {name}[{len}] = {{"));
        self.indent += 1;
        for &value in &col.values {
            let value = self.field_value(col, value, field);
            self.line(format_args!("{value},"));
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
    }

    pub(super) fn column_image(
        &mut self,
        col: &Column,
        name: &str,
        qualifier: &str,
        initial: Initial,
    ) {
        let ty = Type::Record(col.component);
        self.use_type(ty);
        let cty = c_type(ty);
        let len = col.values.len();
        if initial != Initial::Image {
            self.line(format_args!("static {cty} {name}[{len}];"));
            return;
        }
        let packed = self
            .images
            .array(&mut self.out, qualifier, &cty, name, len, |bytes| {
                data::Encoder::new(self.module).column(bytes, ty, &col.values, None)
            });
        if packed {
            return;
        }
        self.line(format_args!("static {qualifier}{cty} {name}[{len}] = {{"));
        self.indent += 1;
        for &value in &col.values {
            let value = self.prepared(value, ty, true);
            self.line(format_args!("{value},"));
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
    }

    pub(super) fn entity_image(&mut self, table: usize, name: &str, qualifier: &str) {
        let world = &self.module.world;
        let entities = &world.tables[table].entities;
        if self.images.array(
            &mut self.out,
            qualifier,
            "uint64_t",
            name,
            entities.len(),
            |bytes| {
                bytes.resize(entities.len() * 8, 0);
                data::fill_rows(bytes, 8, |row, bytes| {
                    bytes.copy_from_slice(&world.location(entities[row]).handle().to_le_bytes());
                });
                Some(())
            },
        ) {
            return;
        }
        self.line(format_args!("static {qualifier}uint64_t {name}[] = {{"));
        self.indent += 1;
        for &entity in &world.tables[table].entities {
            let handle = world.location(entity).handle();
            self.line(format_args!("UINT64_C({handle}),"));
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
    }

    pub(super) fn world_constructor(&mut self) -> bool {
        if !self
            .module
            .world_use
            .initial
            .iter()
            .flatten()
            .any(|&choice| choice == Initial::Repeat)
            && self
                .module
                .relations
                .values()
                .all(|plan| plan.initial.is_empty())
        {
            return false;
        }
        self.line(format_args!("static void recs_world_init(void) {{"));
        self.indent += 1;
        for (table, storage) in self.module.world.tables.iter().enumerate() {
            for (col, &initial) in storage
                .columns
                .iter()
                .zip(&self.module.world_use.initial[table])
            {
                if initial != Initial::Repeat {
                    continue;
                }
                let fields = self.module.world_use.fields(col.component);
                if !fields.is_empty() {
                    self.line(format_args!(
                        "for (uint32_t row = 0; row < {}; ++row) {{",
                        col.values.len()
                    ));
                    self.indent += 1;
                    for &field in fields {
                        let name = field_column(table, field);
                        let value = self.field_value(col, col.values[0], field);
                        self.line(format_args!("{name}[row] = {value};"));
                    }
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                    continue;
                }
                let ty = Type::Record(col.component);
                let name = column(table, col.component);
                let value = self.prepared(col.values[0], ty, true);
                let ty = c_type(ty);
                self.line(format_args!("const {ty} init_{name} = {value};"));
                self.line(format_args!(
                    "for (uint32_t row = 0; row < {}; ++row) {{",
                    col.values.len()
                ));
                self.indent += 1;
                self.line(format_args!("{name}[row] = init_{name};"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.initialize_pairs();
        self.indent -= 1;
        self.line(format_args!("}}"));
        true
    }

    pub(super) fn world_drop(&mut self) {
        self.drop_pairs();
        if self.module.commands.migrates() {
            self.archetype_drop();
            return;
        }
        if self.module.world.dynamic {
            self.dynamic_world_drop();
            return;
        }
        for (table, storage) in self.module.world.tables.iter().enumerate() {
            for (col, &used) in storage
                .columns
                .iter()
                .zip(&self.module.world_use.columns[table])
            {
                let ty = Type::Record(col.component);
                if used != ColumnUse::Unused
                    && self.module.world_use.fields(col.component).is_empty()
                    && !self.module.world_use.read_only(col.component)
                    && self.module.layouts.get(ty).owned
                {
                    self.line(format_args!(
                        "for (uint32_t row = 0; row < {}; ++row) {{",
                        col.values.len()
                    ));
                    self.indent += 1;
                    let name = column(table, col.component);
                    self.drop_value(ty, &format!("{name}[row]"));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
            }
        }
    }

    pub(super) fn column_qualifier(&self, component: DeclId) -> &'static str {
        if self.module.world_use.read_only(component) {
            "const "
        } else {
            ""
        }
    }

    fn route(&mut self, component: DeclId, route: &Route, address: bool) {
        let id = component.index();
        let split = address && !self.module.world_use.fields(component).is_empty();
        let ty = if split {
            "uint32_t".into()
        } else if address {
            let ty = Type::Record(component);
            self.use_type(ty);
            format!("{}{} *", self.column_qualifier(component), c_type(ty))
        } else {
            "bool".into()
        };
        let missing = if address { "NULL" } else { "false" };
        self.line(format_args!(
            "static inline {ty} recs_find_{id}(uint64_t entity) {{"
        ));
        self.indent += 1;
        match route {
            Route::Missing => {
                self.line(format_args!("(void)entity;"));
                self.line(format_args!("return {missing};"));
            }
            Route::Regular(table) => {
                let found = |row: &str| {
                    if split {
                        format!("(uint32_t)({row}) + 1")
                    } else if address {
                        format!("&{}[{row}]", column(*table, component))
                    } else {
                        "true".into()
                    }
                };
                let segments = self.module.world.segments(*table).unwrap();
                if let [segment] = segments
                    && segment.ranks == Ranks::Run(1)
                    && segment.period == 1
                {
                    let first = segment.first_handle();
                    let len = segment.rows();
                    self.line(format_args!("uint64_t row = entity - UINT64_C({first});"));
                    let found = found("row");
                    self.line(format_args!("return row < {len} ? {found} : {missing};"));
                } else {
                    for segment in segments {
                        self.inverse_segment(segment, &found("row"), missing);
                    }
                    self.line(format_args!("return {missing};"));
                }
            }
            Route::Located(tables) => {
                let row = if self.module.world.dynamic {
                    self.line(format_args!(
                        "const recs_slot *slot = recs_live_slot(entity);"
                    ));
                    self.line(format_args!("if (!slot) return {missing};"));
                    self.line(format_args!("switch (slot->table) {{"));
                    "slot->row"
                } else {
                    let len = self.module.world.entities.len();
                    self.line(format_args!(
                        "uint64_t slot = entity - UINT64_C({STATIC_HANDLE_BASE});"
                    ));
                    self.line(format_args!("if (slot >= {len}) return {missing};"));
                    let member = if self.module.world_use.location_rows {
                        ".table"
                    } else {
                        ""
                    };
                    self.line(format_args!("switch (recs_locations[slot]{member}) {{"));
                    "recs_locations[slot].row"
                };
                self.indent += 1;
                for &table in tables {
                    if address {
                        let name = column(table, component);
                        self.line(format_args!("case {table}: return &{name}[{row}];"));
                    } else {
                        self.line(format_args!("case {table}:"));
                    }
                }
                if !address {
                    self.line(format_args!("return true;"));
                }
                self.line(format_args!("default: return {missing};"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    /// Return `found` with `row` bound when the segment holds `entity`.
    fn inverse_segment(&mut self, segment: &Segment, found: &str, missing: &str) {
        let first = segment.first_handle();
        let period = segment.period;
        let width = segment.ranks.width();
        let base = if segment.row == 0 {
            String::new()
        } else {
            format!("UINT64_C({}) + ", segment.row)
        };
        self.line(format_args!("{{"));
        self.indent += 1;
        self.line(format_args!(
            "const uint64_t at = entity - UINT64_C({first});"
        ));
        self.line(format_args!("if (at < UINT64_C({})) {{", segment.span()));
        self.indent += 1;
        match &segment.ranks {
            Ranks::Run(1) if period == 1 => {
                self.line(format_args!("const uint64_t row = {base}at;"));
            }
            Ranks::Run(1) => {
                self.line(format_args!("if (at % {period}u) return {missing};"));
                self.line(format_args!("const uint64_t row = {base}at / {period}u;"));
            }
            Ranks::Run(_) => {
                self.line(format_args!("const uint64_t rank = at % {period}u;"));
                self.line(format_args!("if (rank >= {width}u) return {missing};"));
                self.line(format_args!(
                    "const uint64_t row = {base}at / {period}u * {width}u + rank;"
                ));
            }
            Ranks::Listed(ranks) => {
                let mut inverse = vec![-1i64; period as usize];
                for (index, &rank) in ranks.iter().enumerate() {
                    inverse[rank as usize] = index as i64;
                }
                let items: Vec<_> = inverse.iter().map(i64::to_string).collect();
                self.line(format_args!(
                    "static const int32_t inverse[{period}] = {{{}}};",
                    items.join(", ")
                ));
                self.line(format_args!(
                    "const int32_t rank = inverse[at % {period}u];"
                ));
                self.line(format_args!("if (rank < 0) return {missing};"));
                self.line(format_args!(
                    "const uint64_t row = {base}at / {period}u * {width}u + (uint64_t)rank;"
                ));
            }
        }
        self.line(format_args!("return {found};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn bind_static(&mut self, at: Location, alias: LocalId, site: Site) {
        let local = alias.index();
        if self.module.world_use.locals[local] {
            let component = record(self.module.local_types[local]);
            let address = if self.module.commands.migrates() {
                self.seed_column(at.table, component, &at.row.to_string())
            } else {
                format!("{}[{}]", column(at.table, component), at.row)
            };
            self.line(format_args!("l{local} = &{address};"));
            self.binding_loan_checks(site, alias, false);
        }
    }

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
        match input {
            Presence::Pair {
                relation,
                source,
                target,
            } => {
                let id = relation.index();
                self.line(format_args!("{{"));
                self.indent += 1;
                self.line(format_args!(
                    "const uint32_t pair_{local} = recs_pair_find(&r{id}, {}, {}, {});",
                    t(source),
                    t(target),
                    self.module.relations[&id].exclusive
                ));
                self.line(format_args!("if (!pair_{local}) goto {no};"));
                if address {
                    self.line(format_args!("l{local} = r{id}_values + pair_{local} - 1;"));
                    self.capture_value_binding(
                        capture,
                        &t(source),
                        id,
                        &t(target),
                        &format!("l{local}"),
                    );
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            Presence::OptionalLocal { source, .. } => {
                let source = source.index();
                self.line(format_args!("if (!l{source}) goto {no};"));
                if address {
                    self.line(format_args!("l{local} = l{source};"));
                }
            }
            Presence::Dynamic(entity) => {
                let component = record(ty);
                let index = component.index();
                let input = t(entity);
                let outputs = if self.module.host.point_version_locals.contains(&alias.0) {
                    format!(", &l{local}_versions, &l{local}_row")
                } else if self.module.host.point_version_components.contains(&index) {
                    ", NULL, NULL".into()
                } else {
                    String::new()
                };
                if memo {
                    self.line(format_args!(
                        "if ({input} != memo{local}) {{ memo{local} = {input}; memo{local}_at = (void *)recs_find_{index}({input}); }}"
                    ));
                    self.line(format_args!("if (!memo{local}_at) goto {no};"));
                    if address {
                        self.line(format_args!("l{local} = memo{local}_at;"));
                    }
                    self.binding_loan_checks(site, alias, false);
                    self.line(format_args!("goto {yes};"));
                    return;
                }
                let find = if let Some(&root) = self.module.world_use.shared_slots.get(&alias) {
                    if alias == root {
                        self.line(format_args!("slot_{local} = recs_live_slot({input});"));
                        self.line(format_args!("if (!slot_{local}) goto {no};"));
                    }
                    format!("recs_at_{index}(slot_{}{outputs})", root.index())
                } else {
                    format!("recs_find_{index}({input}{outputs})")
                };
                if address {
                    self.line(format_args!("l{local} = {find};"));
                    self.line(format_args!("if (!l{local}) goto {no};"));
                    if !self.module.projections.contains_key(&index) {
                        self.capture_value_binding(
                            capture,
                            &input,
                            index,
                            "0",
                            &format!("l{local}"),
                        );
                    }
                } else {
                    self.line(format_args!("if (!{find}) goto {no};"));
                }
            }
            Presence::Scan { scan, .. } if let Some(table) = known_table => {
                let component = record(ty);
                if self.module.world.tables[table].column(component).is_none() {
                    self.line(format_args!("goto {no};"));
                    return;
                }
                if address {
                    let name = column(table, component);
                    self.line(format_args!("l{local} = {name} + q{scan}_row;"));
                }
            }
            Presence::Scan { scan, .. } => {
                let component = record(ty);
                let plan = self.module.world_use.scans[scan].column(component);
                let base = scan_column(scan, component);
                match plan.availability {
                    Availability::Never => {
                        self.line(format_args!("goto {no};"));
                        return;
                    }
                    Availability::Mixed => self.line(format_args!("if (!{base}) goto {no};")),
                    Availability::Always => {}
                }
                if address {
                    self.line(format_args!("l{local} = {base} + q{scan}_row;"));
                    if capture {
                        self.capture_value_binding(
                            true,
                            &format!("q{scan}_virtual_sources[q{scan}_row]"),
                            component.index(),
                            "0",
                            &format!("l{local}"),
                        );
                    }
                }
            }
        }
        self.binding_loan_checks(site, alias, false);
        self.line(format_args!("goto {yes};"));
    }
}

pub(super) fn scan_column(scan: usize, component: DeclId) -> String {
    format!("q{scan}_c{}", component.index())
}
