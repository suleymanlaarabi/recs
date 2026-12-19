//! Keep typed observations and pending flags for matching source rows.
use super::c::{C, c_type, location};
use super::world::{column, entity_array};
use crate::ir::{LocalId, Type};
use crate::native::low::{Scan, Storage};
use crate::native::publication::{RowGroup, RowSourceRoot};
use crate::native::world::{Binding, PairTerm};
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};
use std::fmt::Write;

impl C<'_, '_> {
    pub(super) fn row_reaction_storage(&mut self) {
        self.row_write_storage();
        let plan = &self.module.host;
        if plan.row_reactions.is_empty() {
            return;
        }
        self.line(format_args!("static bool recs_rows_dirty = true;"));
        self.line(format_args!("static uint64_t recs_observation_epoch;"));
        for (&work, groups) in &plan.row_reactions {
            let scan = self.module.functions[work].as_ref().unwrap().scans.start;
            let pairs = row_pairs(&self.module.scans[scan]).count();
            let indexed = plan.indexed_row_reactions.contains(&work);
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            self.line(format_args!("uint64_t entity, seen;"));
            if plan.feedback.contains(&work) {
                self.line(format_args!("recs_read_log reads;"));
            }
            if indexed && pairs == 0 {
                self.line(format_args!("uint64_t targets[1];"));
            } else if pairs > 0 {
                self.line(format_args!("uint64_t targets[{pairs}];"));
            }
            for group in groups {
                let id = group.index;
                self.line(format_args!("bool pending_{id};"));
                for (index, source) in group.sources.iter().enumerate() {
                    self.use_type(source.ty);
                    let ty = c_type(source.ty);
                    self.line(format_args!("{ty} value_{id}_{index};"));
                    if source.optional {
                        self.line(format_args!("bool has_{id}_{index};"));
                    }
                }
            }
            self.indent -= 1;
            self.line(format_args!("}} recs_observation_{work};"));
            if indexed {
                self.line(format_args!(
                    "static recs_observation_{work} *recs_observations_{work};"
                ));
                self.line(format_args!("static size_t recs_observations_capacity_{work}, recs_observations_live_{work}, recs_observations_used_{work};"));
                self.line(format_args!("static recs_observation_{work} *recs_find_row_observation_{work}(uint64_t, const uint64_t *, bool);"));
            } else {
                let slots = self.module.world.entities.len().max(1);
                self.line(format_args!(
                    "static recs_observation_{work} recs_observations_image_{work}[{slots}];"
                ));
                if self.module.commands.has_spawn() {
                    self.line(format_args!("static recs_observation_{work} *recs_observations_{work} = recs_observations_image_{work};"));
                    self.line(format_args!(
                        "static uint32_t recs_observations_capacity_{work} = {slots};"
                    ));
                } else {
                    self.line(format_args!(
                        "#define recs_observations_{work} recs_observations_image_{work}"
                    ));
                }
            }
            self.line(format_args!("static size_t recs_pending_rows_{work};"));
            self.line(format_args!(
                "static void recs_clear_observation_{work}(recs_observation_{work} *row);"
            ));
        }
        if !plan.indexed_row_reactions.is_empty() {
            self.out
                .push_str(include_str!("../runtime/row_observation_index.c"));
            for &work in &plan.indexed_row_reactions {
                let scan = self.module.functions[work].as_ref().unwrap().scans.start;
                let pairs = row_pairs(&self.module.scans[scan]).count();
                self.line(format_args!("RECS_ROW_OBSERVATION_INDEX({work}, {pairs})"));
            }
        }
        for (&work, sparse) in &plan.sparse_row_reactions {
            let count = sparse.count;
            let first = sparse.first;
            self.line(format_args!("static bool recs_sparse_initialized_{work};"));
            self.line(format_args!(
                "static size_t recs_sparse_dirty_count_{work};"
            ));
            self.line(format_args!("static uint32_t recs_sparse_dirty_{work}[{count}], recs_sparse_ready_{work}[{count}];"));
            self.line(format_args!(
                "static bool recs_sparse_marked_{work}[{count}];"
            ));
            self.line(format_args!(
                "static inline void recs_mark_sparse_row_{work}(uint64_t entity) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const uint32_t index = (uint32_t)entity - UINT32_C({first});"
            ));
            self.line(format_args!(
                "if (!entity || index >= {count} || recs_sparse_marked_{work}[index]) return;"
            ));
            self.line(format_args!("recs_sparse_marked_{work}[index] = true;"));
            self.line(format_args!(
                "recs_sparse_dirty_{work}[recs_sparse_dirty_count_{work}++] = index;"
            ));
            self.line(format_args!("recs_rows_dirty = true;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn row_reaction_helpers(&mut self) {
        let plan = &self.module.host;
        if plan.row_reactions.is_empty() {
            return;
        }
        let count = if self.module.world.dynamic {
            "recs_slot_count".into()
        } else {
            self.module.world.entities.len().to_string()
        };
        for (&work, groups) in &plan.row_reactions {
            self.line(format_args!(
                "static void recs_clear_observation_{work}(recs_observation_{work} *row) {{"
            ));
            self.indent += 1;
            for group in groups {
                let id = group.index;
                for (index, source) in group.sources.iter().enumerate() {
                    self.drop_value(source.ty, &format!("row->value_{id}_{index}"));
                }
            }
            if plan.feedback.contains(&work) {
                self.line(format_args!("recs_drop_reads(&row->reads);"));
            }
            self.line(format_args!("*row = (recs_observation_{work}){{0}};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        for (&work, sparse) in &plan.sparse_row_reactions {
            let first = sparse.first;
            self.line(format_args!(
                "static void recs_finish_sparse_rows_{work}(void) {{"
            ));
            self.indent += 1;
            self.line(format_args!("size_t retained = 0;"));
            self.line(format_args!(
                "for (size_t i = 0; i < recs_pending_rows_{work}; ++i) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const uint32_t index = recs_sparse_ready_{work}[i];"
            ));
            self.line(format_args!("const recs_observation_{work} *row = &recs_observations_{work}[UINT32_C({first}) + index];"));
            let pending = pending_flags(&plan.row_reactions[&work], "row");
            self.line(format_args!(
                "if ({pending}) recs_sparse_ready_{work}[retained++] = index;"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("recs_pending_rows_{work} = retained;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        // Preserve publication-time observations for application reactions.
        // UI projections sample the last published value at their phase.
        let bindings: std::collections::BTreeSet<_> = self
            .module
            .engine
            .into_iter()
            .flat_map(|engine| engine.bindings.iter().map(|b| b.writer.index()))
            .collect();
        if !bindings.is_empty() {
            self.line(format_args!("static bool recs_bindings_dirty = true;"));
        }
        for ui in [false, true] {
            if ui && bindings.is_empty() {
                break;
            }
            if ui {
                self.line(format_args!("static void recs_observe_bindings(void) {{"));
                self.line(format_args!("    recs_bindings_dirty = false;"));
            } else {
                self.line(format_args!("static void recs_observe_rows_now(void) {{"));
                self.line(format_args!("    recs_rows_dirty = false;"));
                if !bindings.is_empty() {
                    self.line(format_args!("    recs_bindings_dirty = true;"));
                }
            }
            self.indent += 1;
            self.line(format_args!("if (recs_observation_epoch == UINT64_MAX - 1) recs_fail(\"R017\", \"row reactions\", \"change version overflow\");"));
            self.line(format_args!("++recs_observation_epoch;"));
            if !ui {
                self.prepare_row_write_logs();
            }
            for (&work, groups) in &plan.row_reactions {
                if bindings.contains(&work) != ui {
                    continue;
                }
                if plan.sparse_row_reactions.contains_key(&work) {
                    self.line(format_args!(
                        "if (!recs_sparse_initialized_{work} || recs_sparse_dirty_count_{work}) {{"
                    ));
                    self.indent += 1;
                    self.line(format_args!("f{work}(true);"));
                    self.line(format_args!("recs_sparse_initialized_{work} = true;"));
                    self.line(format_args!("for (size_t i = 0; i < recs_sparse_dirty_count_{work}; ++i) recs_sparse_marked_{work}[recs_sparse_dirty_{work}[i]] = false;"));
                    self.line(format_args!("recs_sparse_dirty_count_{work} = 0;"));
                    self.update_row_reaction_ready(work);
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                    continue;
                }
                let indexed = plan.indexed_row_reactions.contains(&work);
                if self.module.commands.has_spawn() && !indexed {
                    self.line(format_args!(
                        "if (recs_slot_count > recs_observations_capacity_{work}) {{"
                    ));
                    self.indent += 1;
                    self.line(format_args!(
                        "const size_t max = PTRDIFF_MAX / sizeof(recs_observation_{work});"
                    ));
                    self.line(format_args!(
                        "if (recs_slot_count > max) recs_storage_error(\"row reactions\");"
                    ));
                    self.line(format_args!("const size_t capacity = recs_capacity(recs_observations_capacity_{work}, recs_slot_count, max < UINT32_MAX ? max : UINT32_MAX);"));
                    self.line(format_args!("recs_observations_{work} = RECS_GROW(recs_observations_{work}, recs_observations_image_{work}, recs_observations_capacity_{work}, capacity, \"row reactions\");"));
                    self.line(format_args!("memset(recs_observations_{work} + recs_observations_capacity_{work}, 0, (capacity - recs_observations_capacity_{work}) * sizeof(recs_observation_{work}));"));
                    self.line(format_args!(
                        "recs_observations_capacity_{work} = (uint32_t)capacity;"
                    ));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                self.line(format_args!("f{work}(true);"));
                self.line(format_args!("recs_pending_rows_{work} = 0;"));
                let count = if indexed {
                    format!("recs_observations_capacity_{work}")
                } else {
                    count.clone()
                };
                self.line(format_args!("for (size_t i = 0; i < {count}; ++i) {{"));
                self.indent += 1;
                self.line(format_args!(
                    "recs_observation_{work} *row = &recs_observations_{work}[i];"
                ));
                self.line(format_args!("if (!row->entity) continue;"));
                let tombstone = if indexed {
                    format!(" row->seen = UINT64_MAX; --recs_observations_live_{work};")
                } else {
                    String::new()
                };
                self.line(format_args!("if (row->seen != recs_observation_epoch) {{ recs_clear_observation_{work}(row);{tombstone} continue; }}"));
                let pending = pending_flags(groups, "row");
                self.line(format_args!("recs_pending_rows_{work} += ({pending});"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                self.update_row_reaction_ready(work);
            }
            if !ui {
                self.clear_row_write_logs(false);
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn publish_row_observations(&mut self) {
        if !self.module.host.row_reactions.is_empty() {
            self.line(format_args!(
                "if (recs_rows_dirty) recs_observe_rows_now();"
            ));
        }
    }

    pub(super) fn row_reaction_guard(&mut self, scan: usize, repeat: &str) {
        let Some(&work) = self.module.host.row_reaction_scans.get(&scan) else {
            return;
        };
        let groups = &self.module.host.row_reactions[&work];
        let sparse = self.module.host.sparse_row_reactions.contains_key(&work);
        let feedback = self.module.host.feedback.contains(&work);
        let scan_plan = &self.module.scans[scan];
        let entity = if scan_plan.pair_driver {
            let pair = scan_plan.pairs[0];
            let relation = pair.relation.index();
            format!("r{relation}.rows[q{scan}_p{} - 1].endpoint[0]", pair.index)
        } else {
            format!("q{scan}_virtual_sources[q{scan}_row]")
        };
        self.line(format_args!(
            "const uint64_t recs_observed_entity = {entity};"
        ));
        let targets = row_pairs(scan_plan)
            .map(|term| {
                let index = term.index;
                let rel = term.relation.index();
                format!("q{scan}_p{index} ? r{rel}.rows[q{scan}_p{index} - 1].endpoint[1] : 0")
            })
            .collect::<Vec<_>>();
        if !targets.is_empty() {
            let values = targets.join(", ");
            self.line(format_args!(
                "const uint64_t recs_row_targets[] = {{ {values} }};"
            ));
        }
        let indexed = self.module.host.indexed_row_reactions.contains(&work);
        if indexed {
            if targets.is_empty() {
                self.line(format_args!("const uint64_t recs_row_targets[1] = {{0}};"));
            }
            self.line(format_args!("recs_observation_{work} *recs_observed_row = recs_find_row_observation_{work}(recs_observed_entity, recs_row_targets, recs_observe_rows);"));
            self.line(format_args!("if (!recs_observed_row) goto {repeat};"));
        } else {
            self.line(format_args!("recs_observation_{work} *recs_observed_row = &recs_observations_{work}[(uint32_t)recs_observed_entity];"));
        }
        self.line(format_args!("if (recs_observe_rows) {{"));
        self.indent += 1;
        if sparse {
            let pending = pending_flags(groups, "recs_observed_row");
            self.line(format_args!("const bool was_pending = {pending};"));
        }
        let compare = if indexed || targets.is_empty() {
            ""
        } else {
            " || memcmp(recs_observed_row->targets, recs_row_targets, sizeof recs_row_targets)"
        };
        self.line(format_args!(
            "const bool first = recs_observed_row->entity != recs_observed_entity{compare};"
        ));
        self.line(format_args!(
            "if (first) recs_clear_observation_{work}(recs_observed_row);"
        ));
        self.line(format_args!(
            "recs_observed_row->entity = recs_observed_entity;"
        ));
        if !targets.is_empty() {
            self.line(format_args!(
                "memcpy(recs_observed_row->targets, recs_row_targets, sizeof recs_row_targets);"
            ));
        }
        self.line(format_args!(
            "recs_observed_row->seen = recs_observation_epoch;"
        ));
        if feedback {
            self.line(format_args!("recs_begin_reads(&recs_observed_row->reads);"));
            self.line(format_args!(
                "recs_active_reads = &recs_observed_row->reads;"
            ));
        }
        for group in groups {
            let id = group.index;
            self.line(format_args!("recs_observed_row->pending_{id} |= first;"));
            for (index, source) in group.sources.iter().enumerate() {
                if feedback
                    && self.module.world.dynamic
                    && let RowSourceRoot::Local(local) = source.root
                {
                    self.capture_row_source_membership(scan_plan, local);
                }
                let ty = source.ty;
                let stored = format!("recs_observed_row->value_{id}_{index}");
                let owned = format!("recs_observed_value_{id}_{index}");
                match source.root {
                    RowSourceRoot::Global(_) => {
                        self.line(format_args!(
                            "recs_observed_row->pending_{id} |= recs_row_written_{id}_{index};"
                        ));
                    }
                    RowSourceRoot::Local(local) if self.row_source_resource(local).is_some() => {
                        let target =
                            scan_plan
                                .bindings
                                .iter()
                                .find_map(|&(binding, descriptor)| {
                                    if local == binding
                                        && let Binding::PairData { term, .. } = descriptor
                                    {
                                        return row_pairs(scan_plan)
                                            .position(|pair| pair.index == term);
                                    }
                                    None
                                });
                        let target = target.map_or_else(
                            || "0".into(),
                            |target| format!("recs_row_targets[{target}]"),
                        );
                        self.line(format_args!("recs_observed_row->pending_{id} |= recs_has_row_notice(&recs_row_writes_{id}_{index}, recs_observed_entity, {target});"));
                    }
                    _ => {}
                }
                let mut input = match source.root {
                    RowSourceRoot::Local(local) => {
                        let local = local.index();
                        if source.optional {
                            self.line(format_args!(
                                "const bool present_{id}_{index} = l{local} != 0;"
                            ));
                            let has = format!("recs_observed_row->has_{id}_{index}");
                            self.line(format_args!(
                                "recs_observed_row->pending_{id} |= {has} != present_{id}_{index};"
                            ));
                            if self.module.layouts.get(ty).owned {
                                self.line(format_args!("if ({has} && !present_{id}_{index}) {{"));
                                self.indent += 1;
                                self.drop_value(ty, &stored);
                                self.line(format_args!("{stored} = ({}){{0}};", c_type(ty)));
                                self.indent -= 1;
                                self.line(format_args!("}}"));
                            }
                            self.line(format_args!(
                                "recs_observed_row->has_{id}_{index} = present_{id}_{index};"
                            ));
                            self.line(format_args!("if (present_{id}_{index}) {{"));
                            self.indent += 1;
                        }
                        self.refresh_projection_local(
                            local,
                            source.fields.first().map(|field| field.index() as u32),
                        );
                        if self.module.storage[local] == Storage::Value {
                            format!("l{local}")
                        } else {
                            format!("(*l{local})")
                        }
                    }
                    RowSourceRoot::Global(global) => {
                        if let Some(at) = self.module.world.locations[global.index()] {
                            format!("UINT64_C({})", at.handle())
                        } else {
                            format!("g{}", global.index())
                        }
                    }
                    RowSourceRoot::Derived(derive) => {
                        let decl = &self.module.host.derives[&derive.index()];
                        let cty = c_type(decl.ty);
                        self.line(format_args!(
                            "const {cty} {owned} = recs_observe_{}();",
                            derive.index()
                        ));
                        owned.clone()
                    }
                };
                for field in &source.fields {
                    write!(input, ".m{}", field.index()).unwrap();
                }
                if feedback
                    && match source.root {
                        RowSourceRoot::Local(local) => self.row_source_resource(local).is_some(),
                        RowSourceRoot::Global(global) => self.module.globals[global.index()]
                            .as_ref()
                            .is_some_and(|global| global.mutable),
                        RowSourceRoot::Derived(_) => false,
                    }
                {
                    self.line(format_args!(
                        "recs_record_read(recs_active_reads, &{input}, sizeof({input}));"
                    ));
                }
                let equal = self.derived_equal(ty, &input, &stored);
                self.line(format_args!("if (!({equal})) {{"));
                self.indent += 1;
                self.line(format_args!("recs_observed_row->pending_{id} = true;"));
                self.retain_value(ty, &input);
                self.drop_value(ty, &stored);
                self.line(format_args!("{stored} = {input};"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                if let RowSourceRoot::Derived(derive) = source.root {
                    self.drop_value(self.module.host.derives[&derive.index()].ty, &owned);
                }
                if source.optional {
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
            }
        }
        if feedback {
            self.line(format_args!("recs_active_reads = NULL;"));
            self.line(format_args!(
                "recs_finish_reads(&recs_observed_row->reads);"
            ));
        }
        if sparse {
            let pending = pending_flags(groups, "recs_observed_row");
            self.line(format_args!("if (!was_pending && ({pending})) recs_sparse_ready_{work}[recs_pending_rows_{work}++] = q{scan}_row;"));
        }
        self.line(format_args!("goto {repeat};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        let pending = pending_flags(groups, "recs_observed_row");
        self.line(format_args!("if (!({pending})) goto {repeat};"));
        if feedback {
            self.line(format_args!(
                "recs_feedback_row = &recs_observed_row->reads;"
            ));
        }
    }

    fn capture_row_source_membership(&mut self, scan: &Scan, local: LocalId) {
        let Some((_, binding)) = scan.bindings.iter().find(|(id, _)| *id == local) else {
            return;
        };
        match *binding {
            Binding::Source => {}
            Binding::Column(component) => {
                let key = component.index();
                if self.module.projections.contains_key(&key) {
                    self.line(format_args!("(void)recs_find_{key}(recs_observed_entity);"));
                } else {
                    self.capture_membership("recs_observed_entity", key, "0");
                }
            }
            Binding::PairData { term, .. } | Binding::PairTarget(term) => {
                let pair = scan.pairs.iter().find(|p| p.index == term).unwrap();
                let target = if let Some(id) = pair.target {
                    format!("UINT64_C({})", self.module.world.location(id).handle())
                } else {
                    let index = row_pairs(scan).position(|p| p.index == term).unwrap();
                    format!("recs_row_targets[{index}]")
                };
                self.capture_membership("recs_observed_entity", pair.relation.index(), &target);
            }
        }
    }

    pub(super) fn acknowledge_row_reaction(&mut self, scan: usize) {
        if let Some(work) = self.module.host.row_reaction_scans.get(&scan) {
            for group in &self.module.host.row_reactions[work] {
                self.line(format_args!(
                    "recs_observed_row->pending_{} = false;",
                    group.index
                ));
            }
            if !self.module.host.sparse_row_reactions.contains_key(work) {
                self.line(format_args!("--recs_pending_rows_{work};"));
            }
        }
    }

    pub(super) fn update_row_reaction_ready(&mut self, work: usize) {
        if !self.module.host.ready_slots.contains_key(&work) {
            return;
        }
        let active = if self.module.host.work_activation.contains_key(&work) {
            format!("recs_active_{work} && ")
        } else {
            String::new()
        };
        self.line(format_args!("if ({active}recs_pending_rows_{work}) {{"));
        self.indent += 1;
        self.set_ready(work, true);
        self.indent -= 1;
        self.line(format_args!("}} else {{"));
        self.indent += 1;
        self.set_ready(work, false);
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn drop_row_reactions(&mut self) {
        self.clear_row_write_logs(true);
        for (&work, groups) in &self.module.host.row_reactions {
            let indexed = self.module.host.indexed_row_reactions.contains(&work);
            if groups
                .iter()
                .flat_map(|group| &group.sources)
                .any(|source| self.module.layouts.get(source.ty).owned)
            {
                let count = if indexed || self.module.commands.has_spawn() {
                    format!("recs_observations_capacity_{work}")
                } else {
                    self.module.world.entities.len().to_string()
                };
                self.line(format_args!("for (size_t i = 0; i < {count}; ++i) recs_clear_observation_{work}(&recs_observations_{work}[i]);"));
            }
            if indexed {
                self.line(format_args!("free(recs_observations_{work});"));
            } else if self.module.commands.has_spawn() {
                self.line(format_args!("if (recs_observations_{work} != recs_observations_image_{work}) free(recs_observations_{work});"));
            }
        }
    }

    fn row_source_resource(&self, local: LocalId) -> Option<usize> {
        let Type::Record(id) = self.module.local_types[local.index()] else {
            return None;
        };
        self.module
            .host
            .row_observed_resources
            .contains(&id.index())
            .then_some(id.index())
    }

    fn row_write_storage(&mut self) {
        let host = &self.module.host;
        if !host.row_address_resources.is_empty() {
            self.out
                .push_str(include_str!("../runtime/row_observation_writes.c"));
        }
        for group in host.row_reactions.values().flatten() {
            let id = group.index;
            for (index, source) in group.sources.iter().enumerate() {
                match source.root {
                    RowSourceRoot::Global(_) => {
                        self.line(format_args!("static bool recs_row_written_{id}_{index};"))
                    }
                    RowSourceRoot::Local(local) if self.row_source_resource(local).is_some() => {
                        self.line(format_args!(
                            "static recs_row_notices recs_row_writes_{id}_{index};"
                        ));
                    }
                    _ => {}
                }
            }
        }
        for &resource in &host.row_address_resources {
            self.row_write_owner(resource);
        }
    }

    fn row_write_owner(&mut self, resource: usize) {
        let component = DeclId::from_index(resource);
        let ty = c_type(Type::Record(component));
        self.use_type(Type::Record(component));
        self.line(format_args!(
            "static inline recs_row_notice recs_row_write_owner_{resource}(const void *address) {{"
        ));
        self.indent += 1;
        if self
            .module
            .relations
            .get(&resource)
            .is_some_and(|relation| relation.data)
        {
            self.line(format_args!(
                "const uintptr_t offset = (uintptr_t)address - (uintptr_t)r{resource}_values;"
            ));
            self.line(format_args!(
                "if (offset < (size_t)r{resource}.count * sizeof({ty})) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const recs_pair *pair = &r{resource}.rows[offset / sizeof({ty})];"
            ));
            self.line(format_args!(
                "return (recs_row_notice){{pair->endpoint[0], pair->endpoint[1]}};"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
        } else if self.module.commands.migrates() {
            let count = if self.module.commands.creates_tables() {
                "recs_table_count".into()
            } else {
                self.module.world.tables.len().to_string()
            };
            self.line(format_args!("for (uint32_t i = 0; i < {count}; ++i) {{"));
            self.indent += 1;
            self.line(format_args!("const recs_table *table = recs_tables[i];"));
            self.line(format_args!(
                "const uint32_t key = recs_key_index(table, {resource});"
            ));
            self.line(format_args!("if (key == UINT32_MAX) continue;"));
            self.line(format_args!(
                "const uintptr_t offset = (uintptr_t)address - (uintptr_t)table->entries[key].base;"
            ));
            self.line(format_args!("if (offset < (size_t)table->count * sizeof({ty})) return (recs_row_notice){{table->entities[offset / sizeof({ty})], 0}};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        } else {
            for (id, table) in self.module.world.tables.iter().enumerate() {
                if !table
                    .columns
                    .iter()
                    .zip(&self.module.world_use.columns[id])
                    .any(|(col, usage)| {
                        col.component == component
                            && *usage != crate::native::world::ColumnUse::Unused
                    })
                {
                    continue;
                }
                let base = column(id, component);
                let entities = entity_array(id);
                let count = if self.module.world.dynamic {
                    format!("w{id}_count")
                } else {
                    table.entities.len().to_string()
                };
                self.line(format_args!(
                    "const uintptr_t offset_{id} = (uintptr_t)address - (uintptr_t){base};"
                ));
                self.line(format_args!("if (offset_{id} < (size_t){count} * sizeof({ty})) return (recs_row_notice){{{entities}[offset_{id} / sizeof({ty})], 0}};"));
            }
        }
        self.line(format_args!("(void)address;"));
        self.line(format_args!("return (recs_row_notice){{0, 0}};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn record_row_write(
        &mut self,
        group: usize,
        index: usize,
        resource: Option<usize>,
        address: &str,
        span: Span,
    ) {
        if let Some(resource) = resource {
            let site = location(self.source, &self.lines, span);
            self.line(format_args!("recs_add_row_notice(&recs_row_writes_{group}_{index}, recs_row_write_owner_{resource}(&{address}), {site});"));
        } else {
            self.line(format_args!("recs_row_written_{group}_{index} = true;"));
        }
        self.line(format_args!("recs_rows_dirty = true;"));
    }

    pub(super) fn record_structural_row_write(
        &mut self,
        resource: usize,
        entity: &str,
        target: &str,
        site: &str,
    ) {
        for group in self.module.host.row_reactions.values().flatten() {
            let id = group.index;
            for (index, source) in group.sources.iter().enumerate() {
                if let RowSourceRoot::Local(local) = source.root
                    && self.row_source_resource(local) == Some(resource)
                {
                    self.line(format_args!("recs_add_row_notice(&recs_row_writes_{id}_{index}, (recs_row_notice){{{entity}, {target}}}, {site});"));
                }
            }
        }
    }

    fn prepare_row_write_logs(&mut self) {
        for group in self.module.host.row_reactions.values().flatten() {
            let id = group.index;
            for (index, source) in group.sources.iter().enumerate() {
                if let RowSourceRoot::Local(local) = source.root
                    && self.row_source_resource(local).is_some()
                {
                    let log = format!("recs_row_writes_{id}_{index}");
                    self.line(format_args!("if ({log}.count > 1) qsort({log}.items, {log}.count, sizeof(*{log}.items), recs_compare_row_notices);"));
                }
            }
        }
    }

    fn clear_row_write_logs(&mut self, drop: bool) {
        for group in self.module.host.row_reactions.values().flatten() {
            let id = group.index;
            for (index, source) in group.sources.iter().enumerate() {
                match source.root {
                    RowSourceRoot::Global(_) if !drop => {
                        self.line(format_args!("recs_row_written_{id}_{index} = false;"))
                    }
                    RowSourceRoot::Local(local) if self.row_source_resource(local).is_some() => {
                        if drop {
                            self.line(format_args!("free(recs_row_writes_{id}_{index}.items);"));
                        } else {
                            self.line(format_args!("recs_row_writes_{id}_{index}.count = 0;"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn row_pairs(scan: &Scan) -> impl Iterator<Item = &PairTerm> {
    scan.pairs
        .iter()
        .filter(|term| term.filter != Filter::Excluded)
}

fn pending_flags(groups: &[RowGroup], row: &str) -> String {
    groups
        .iter()
        .map(|group| format!("{row}->pending_{}", group.index))
        .collect::<Vec<_>>()
        .join(" || ")
}
