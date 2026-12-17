//! Bind query columns once per composition and refresh bases before scanning.
use super::c::C;
use super::world::scan_column;
use crate::native::world::{Availability, Handles};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::BTreeSet;
use std::fmt::Write;

impl C<'_, '_> {
    pub(super) fn archetype_queries(&mut self) {
        let queries = &self.module.world_use.query_matches;
        let creates_tables = self.module.commands.creates_tables();
        for (id, plan) in queries.iter().enumerate() {
            let scan = &self.module.scans[plan.scan];
            let columns = &plan.columns;
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            self.line(format_args!("recs_table *table;"));
            for key in columns {
                self.line(format_args!("uint32_t c{key};"));
            }
            self.indent -= 1;
            self.line(format_args!("}} recs_match_{id};"));
            let count = scan.tables.len();
            if count != 0 {
                let qualifier = if creates_tables { "" } else { "const " };
                self.line(format_args!(
                    "static {qualifier}recs_match_{id} recs_matches_{id}_image[] = {{"
                ));
                self.indent += 1;
                for &table in scan.tables.iter() {
                    let mut entry = format!("{{ &recs_table_{table}");
                    for &key in columns {
                        let index = self.module.world.tables[table]
                            .signature_index(DeclId::from_index(key));
                        match index {
                            Ok(index) => write!(entry, ", {index}").unwrap(),
                            Err(_) => entry.push_str(", UINT32_MAX"),
                        }
                    }
                    self.line(format_args!("{entry} }},"));
                }
                self.indent -= 1;
                self.line(format_args!("}};"));
            }
            let image = query_image(id, count);
            if !creates_tables {
                self.line(format_args!(
                    "static const recs_match_{id} *const recs_matches_{id} = {image};"
                ));
                self.line(format_args!(
                    "static const size_t recs_matches_{id}_count = {count};"
                ));
                continue;
            }
            self.line(format_args!(
                "static recs_match_{id} *recs_matches_{id} = {image};"
            ));
            self.line(format_args!("static size_t recs_matches_{id}_count = {count}, recs_matches_{id}_capacity = {count};"));
            self.line(format_args!(
                "static void recs_register_query_{id}(recs_table *table, const char *site) {{"
            ));
            self.indent += 1;
            let mut bound = BTreeSet::new();
            for &(key, filter) in &plan.filters {
                let key = key.index();
                if bound.insert(key) {
                    self.line(format_args!(
                        "const uint32_t c{key} = recs_key_index(table, {key});"
                    ));
                }
                let op = if filter != Filter::Excluded {
                    "=="
                } else {
                    "!="
                };
                self.line(format_args!("if (c{key} {op} UINT32_MAX) return;"));
            }
            let mut entry = format!("(recs_match_{id}){{table");
            for &key in columns {
                if bound.insert(key) {
                    self.line(format_args!(
                        "const uint32_t c{key} = recs_key_index(table, {key});"
                    ));
                }
                write!(entry, ", c{key}").unwrap();
            }
            self.line(format_args!(
                "if (recs_matches_{id}_count == recs_matches_{id}_capacity) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const size_t limit = PTRDIFF_MAX / sizeof(*recs_matches_{id});"
            ));
            self.line(format_args!(
                "if (recs_matches_{id}_count == limit) recs_storage_error(site);"
            ));
            self.line(format_args!("const size_t capacity = recs_capacity(recs_matches_{id}_capacity, recs_matches_{id}_count + 1, limit);"));
            self.line(format_args!("recs_matches_{id} = RECS_GROW(recs_matches_{id}, {image}, recs_matches_{id}_count, capacity, site);"));
            self.line(format_args!("recs_matches_{id}_capacity = capacity;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!(
                "recs_matches_{id}[recs_matches_{id}_count++] = {entry}}};"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if !creates_tables {
            return;
        }
        self.line(format_args!(
            "static void recs_register_queries(recs_table *table, const char *site) {{"
        ));
        self.indent += 1;
        if queries.is_empty() {
            self.line(format_args!("(void)table; (void)site;"));
        }
        for id in 0..queries.len() {
            self.line(format_args!("recs_register_query_{id}(table, site);"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("static void recs_drop_query_matches(void) {{"));
        self.indent += 1;
        for (id, plan) in queries.iter().enumerate() {
            let image = query_image(id, self.module.scans[plan.scan].tables.len());
            self.line(format_args!(
                "if (recs_matches_{id} != {image}) free(recs_matches_{id});"
            ));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn archetype_scan_setup(&mut self, id: usize, end: usize) {
        let plan = &self.module.world_use.scans[id];
        let query = plan.query_match;
        writeln!(self.out, "q{id}_setup:;").unwrap();
        self.line(format_args!(
            "if (q{id}_table == recs_matches_{query}_count) goto b{end};"
        ));
        self.line(format_args!(
            "const recs_match_{query} *q{id}_match = &recs_matches_{query}[q{id}_table];"
        ));
        self.line(format_args!(
            "const recs_table *q{id}_storage = q{id}_match->table;"
        ));
        if let Some((scan, tables)) = &self.module.pose_tables
            && *scan == id
        {
            let mask = tables
                .iter()
                .map(|&v| if v { "1" } else { "0" })
                .collect::<Vec<_>>()
                .join(",");
            self.line(format_args!(
                "static const uint8_t pose_tables[] = {{{mask}}};"
            ));
            self.line(format_args!("if (eng_scene.node_count && !(eng_dirty & 64u) && q{id}_storage->id < sizeof(pose_tables) && !pose_tables[q{id}_storage->id]) goto q{id}_advance;"));
        }
        if let Some(runs) = self.mesh_runs.get(&id) {
            writeln!(self.out, "    switch (q{id}_storage->id) {{").unwrap();
            let mut offset = 0;
            for (i, run) in runs.iter().enumerate() {
                if i == 0 || run.table != runs[i - 1].table {
                    offset += usize::from(i != 0);
                    writeln!(
                        self.out,
                        "    case {}: q{id}_run = &q{id}_runs[{offset}]; break;",
                        run.table
                    )
                    .unwrap();
                }
                offset += 1;
            }
            self.line(format_args!(
                "default: q{id}_run = &q{id}_runs[{offset}]; break;"
            ));
            self.line(format_args!("}}"));
        }
        self.line(format_args!("q{id}_count = q{id}_storage->count;"));
        self.line(format_args!("if (!q{id}_count) goto q{id}_advance;"));
        self.line(format_args!("q{id}_row = 0;"));
        if plan.virtual_sources {
            self.line(format_args!(
                "q{id}_virtual_sources = q{id}_storage->entities;"
            ));
        }
        if matches!(plan.source, Handles::Indirect(_)) {
            self.line(format_args!("q{id}_entities = q{id}_storage->entities;"));
        }
        if let Some(types) = self.module.host.changed_scans.get(&id) {
            for ty in types {
                self.line(format_args!(
                    "q{id}_version_{ty} = q{id}_storage->entries[q{id}_match->c{ty}].versions;"
                ));
            }
            self.bind_change_driver(id, &format!("q{id}_count"));
        }
        if let Some(types) = self.module.host.scan_version_columns.get(&id) {
            for ty in types {
                self.line(format_args!(
                    "q{id}_write_version_{ty} = q{id}_storage->entries[q{id}_match->c{ty}].versions;"
                ));
            }
        }
        self.bind_pair_sources(id, None);
        for col in &plan.columns {
            let name = scan_column(id, col.component);
            let index = format!("q{id}_match->c{}", col.component.index());
            let base = format!("q{id}_storage->entries[{index}].base");
            match (col.address, col.availability) {
                (_, Availability::Never) | (false, Availability::Always) => {}
                (true, Availability::Always) => self.line(format_args!("{name} = {base};")),
                (true, Availability::Mixed) => self.line(format_args!(
                    "{name} = {index} == UINT32_MAX ? NULL : {base};"
                )),
                (false, Availability::Mixed) => {
                    self.line(format_args!("{name} = {index} != UINT32_MAX;"))
                }
            }
        }
        self.line(format_args!("goto q{id}_body;"));
    }
}

fn query_image(id: usize, count: usize) -> String {
    if count == 0 {
        "NULL".into()
    } else {
        format!("recs_matches_{id}_image")
    }
}
