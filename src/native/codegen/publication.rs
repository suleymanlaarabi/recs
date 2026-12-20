//! Emit state, derivations and effect-bound publication stages.
use super::c::{C, c_type, t};
use crate::ir::Type;
use crate::native::{
    low::Temp,
    publication::{Derivation, Path, Signal, Stages, Write},
};
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn host_storage(&mut self) {
        let plan = &self.module.host;
        self.cadence_storage();
        self.state_storage();
        self.ready_storage();
        for id in &plan.logged_derives {
            self.line(format_args!("static recs_read_log recs_reads_{id};"));
        }
        for derive in plan
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            let id = derive.id.index();
            let ty = c_type(derive.ty);
            self.use_type(derive.ty);
            self.line(format_args!("static {ty} recs_derived_{id};"));
            self.line(format_args!("static uint8_t recs_derive_status_{id} = 1;"));
            if derive.reads {
                self.line(format_args!("static {ty} recs_observe_{id}(void);"));
            }
            if !derive.readers.is_empty() {
                self.line(format_args!("static inline void recs_refresh_{id}(void);"));
            }
            if derive.parent.is_some() {
                self.line(format_args!("static bool recs_source_changed_{id} = true;"));
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.line(format_args!("static {ty} recs_published_{id};"));
            }
        }
        for group in plan.changed.values() {
            self.line(format_args!("static bool recs_eligible_{group} = true;"));
        }
        for group in &plan.global_groups {
            self.line(format_args!("static bool recs_written_{group};"));
        }
    }

    pub(super) fn host_helpers(&mut self) {
        let plan = &self.module.host;
        for derive in plan
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            self.derivation_helpers(derive);
        }
        self.cadence_helpers();
        self.ready_helpers();
        self.state_routes();
    }

    fn derivation_helpers(&mut self, derive: &Derivation) {
        let id = derive.id.index();
        let ty = derive.ty;
        let subscribed = derive.invalidated && !derive.groups.is_empty();
        let cache = format!("recs_derived_{id}");
        let published = format!("recs_published_{id}");
        self.line(format_args!(
            "static inline void recs_refresh_{id}(void) {{"
        ));
        self.indent += 1;
        if self.module.host.cycle_checks.contains(&id) {
            self.fail_if(
                &format!("(recs_derive_status_{id} & 4)"),
                "R015",
                "cyclic derivation dependency",
                derive.span,
            );
        }
        self.line(format_args!("if (!(recs_derive_status_{id} & 1)) return;"));
        if self.module.host.cycle_checks.contains(&id) {
            self.line(format_args!("recs_derive_status_{id} |= 4;"));
        }
        if let Some(parent) = derive.parent {
            self.line(format_args!("recs_refresh_{parent}();"));
            self.line(format_args!(
                "if (!recs_source_changed_{id}) {{ recs_derive_status_{id} &= 2; return; }}"
            ));
            self.line(format_args!("recs_source_changed_{id} = false;"));
        }
        let track = self.module.host.logged_derives.contains(&id);
        if track {
            self.line(format_args!(
                "recs_read_log *previous_reads = recs_active_reads;"
            ));
            self.line(format_args!("recs_begin_reads(&recs_reads_{id});"));
            self.line(format_args!("recs_active_reads = &recs_reads_{id};"));
            if !self.module.host.scoped_projection_captures.is_empty() {
                self.line(format_args!(
                    "const uint32_t previous_capture = recs_projection_capture;"
                ));
                self.line(format_args!("recs_projection_capture = 0;"));
            }
        }
        self.line(format_args!("{} next = f{id}();", c_type(ty)));
        if track {
            self.line(format_args!("recs_active_reads = previous_reads;"));
            if !self.module.host.scoped_projection_captures.is_empty() {
                self.line(format_args!("recs_projection_capture = previous_capture;"));
            }
            self.line(format_args!("recs_finish_reads(&recs_reads_{id});"));
        }
        if derive
            .readers
            .iter()
            .any(|reader| reader.fields.iter().any(Vec::is_empty))
        {
            let equal = self.derived_equal(ty, "next", &cache);
            self.line(format_args!("if ({equal}) {{"));
            self.indent += 1;
            self.drop_value(ty, "next");
            self.line(format_args!("recs_derive_status_{id} &= 2;"));
            self.line(format_args!("return;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        for reader in &derive.readers {
            let reader_id = reader.id;
            if reader.fields.iter().any(Vec::is_empty) {
                self.line(format_args!("recs_source_changed_{reader_id} = true;"));
            } else {
                let comparisons = reader
                    .fields
                    .iter()
                    .map(|path| {
                        let field_ty = self.module.field_types[path.last().unwrap().index()];
                        let field = field_suffix(path);
                        let equal = self.derived_equal(
                            field_ty,
                            &format!("next{field}"),
                            &format!("{cache}{field}"),
                        );
                        format!("!({equal})")
                    })
                    .collect::<Vec<_>>()
                    .join(" || ");
                self.line(format_args!(
                    "if ({comparisons}) recs_source_changed_{reader_id} = true;"
                ));
            }
        }
        self.drop_value(ty, &cache);
        self.line(format_args!("{cache} = next;"));
        let fresh = if subscribed { 2 } else { 0 };
        self.line(format_args!("recs_derive_status_{id} = {fresh};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        if derive.reads {
            self.line(format_args!(
                "static {} recs_observe_{id}(void) {{",
                c_type(ty)
            ));
            self.indent += 1;
            self.line(format_args!("recs_refresh_{id}();"));
            self.retain_value(ty, &cache);
            if track {
                self.line(format_args!("recs_include_reads(&recs_reads_{id});"));
            }
            self.line(format_args!("return {cache};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if !subscribed {
            return;
        }
        self.line(format_args!(
            "static inline void recs_compare_derived_{id}(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!("if (!recs_derive_status_{id}) return;"));
        self.line(format_args!("recs_refresh_{id}();"));
        self.line(format_args!("if (!(recs_derive_status_{id} & 2)) return;"));
        let equal = self.derived_equal(ty, &cache, &published);
        self.line(format_args!("if (!({equal})) {{"));
        self.indent += 1;
        for (group, fields) in &derive.groups {
            if fields.is_empty() {
                self.wake_reaction(*group);
            } else {
                let ty = self.module.field_types[fields.last().unwrap().index()];
                let fields = field_suffix(fields);
                let equal = self.derived_equal(
                    ty,
                    &format!("{cache}{fields}"),
                    &format!("{published}{fields}"),
                );
                self.line(format_args!("if (!({equal})) {{"));
                self.indent += 1;
                self.wake_reaction(*group);
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.drop_value(derive.ty, &published);
        self.retain_value(derive.ty, &cache);
        self.line(format_args!("{published} = {cache};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("recs_derive_status_{id} = 0;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn initialize_derivation(&mut self) {
        for (&id, derive) in self
            .module
            .host
            .derives
            .iter()
            .filter(|(_, derive)| !derive.groups.is_empty())
        {
            self.line(format_args!("recs_refresh_{id}();"));
            if derive.invalidated {
                self.retain_value(derive.ty, &format!("recs_derived_{id}"));
                self.line(format_args!("recs_published_{id} = recs_derived_{id};"));
                self.line(format_args!("recs_derive_status_{id} = 0;"));
            }
        }
    }

    pub(super) fn drop_derivation(&mut self) {
        for (&id, derive) in &self.module.host.derives {
            if self.module.host.logged_derives.contains(&id) {
                self.line(format_args!("recs_drop_reads(&recs_reads_{id});"));
            }
            if derive.reads || !derive.groups.is_empty() {
                self.drop_value(derive.ty, &format!("recs_derived_{id}"));
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.drop_value(derive.ty, &format!("recs_published_{id}"));
            }
        }
    }

    /// Store a value and signal the change. Storing a value equal to the
    /// current one signals nothing: observers and the renderer stay clean.
    pub(super) fn store_value(
        &mut self,
        place: usize,
        address: &str,
        input: Temp,
        span: Span,
        dirty: u16,
    ) {
        let writes = self
            .module
            .host
            .writes
            .get(&place)
            .map_or(&[][..], Vec::as_slice);
        self.check_feedback_store(place, address, span);
        self.check_bound_store(place, address, span);
        let ty = self.module.ty(input);
        let tracked = !writes.is_empty() || dirty != 0;
        if tracked {
            let same = self.derived_equal(ty, address, &t(input));
            self.line(format_args!("{{"));
            self.indent += 1;
            self.line(format_args!("const bool recs_same = {same};"));
        }
        self.drop_value(ty, address);
        self.line(format_args!("{address} = {};", t(input)));
        if tracked {
            self.line(format_args!("if (!recs_same) {{"));
            self.indent += 1;
        }
        self.store_signals(place, address, span);
        let mut dirty = dirty;
        use crate::ir::Engine;
        if dirty & (Engine::UI_COLLECTION | Engine::UI_DIRTY) != 0 {
            use crate::native::low::Address;
            let mut root = place;
            while let Address::Field(parent, _) | Address::Index(parent, _) =
                self.module.places[root].address
            {
                root = parent.0;
            }
            if let Type::Record(resource) = self.module.places[root].ty
                && self
                    .module
                    .host
                    .row_address_resources
                    .contains(&resource.index())
            {
                let owner = format!(
                    "recs_row_write_owner_{}(&{address}).entity",
                    resource.index()
                );
                if dirty & Engine::UI_DIRTY != 0 {
                    self.line(format_args!("ui_mark_delta({owner});"));
                    dirty &= !Engine::UI_DIRTY;
                }
                if dirty & Engine::UI_COLLECTION != 0 {
                    self.line(format_args!("ui_rows_touch({owner});"));
                    dirty &= !Engine::UI_COLLECTION;
                }
            } else if dirty & Engine::UI_DIRTY != 0 {
                self.line(format_args!("ui_mark_structure();"));
                dirty &= !Engine::UI_DIRTY;
            }
        }
        if dirty != 0 {
            self.line(format_args!("eng_dirty |= {dirty}u;"));
        }
        if tracked {
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn check_bound_store(&mut self, mut place: usize, address: &str, span: Span) {
        use crate::native::low::{Address, Storage};
        let Some(engine) = self.module.engine else {
            return;
        };
        if engine.bindings.is_empty() {
            return;
        }
        let mut field = None;
        let local = loop {
            match self.module.places[place].address {
                Address::Global(_) => return,
                Address::Local(local) => break local,
                Address::Field(parent, f) => {
                    field = Some(f);
                    place = parent.0;
                }
                Address::Index(parent, _) => place = parent.0,
            }
        };
        if self.module.storage[local.index()] == Storage::Value {
            return;
        }
        let Type::Record(data) = self.module.local_types[local.index()] else {
            return;
        };
        let bindings = engine
            .bindings
            .iter()
            .filter(|b| {
                b.component == data && field.is_none_or(|f| b.field.is_none_or(|bound| bound == f))
            })
            .collect::<Vec<_>>();
        if bindings.is_empty() || bindings.iter().any(|b| b.span == span) {
            return;
        }
        let ty = c_type(Type::Record(data));
        let message = "write conflicts with a bound UI property";
        let tables = &self.module.world.tables;
        if self.module.commands.migrates() {
            let count = if self.module.commands.creates_tables() {
                "recs_table_count".into()
            } else {
                tables.len().to_string()
            };
            let tags = bindings
                .iter()
                .map(|b| format!("recs_key_index(bt,{})!=UINT32_MAX", b.tag.index()))
                .collect::<Vec<_>>()
                .join(" || ");
            self.line(format_args!("for(uint32_t bi=0;bi<{count};bi++) {{ const recs_table *bt=recs_tables[bi]; uint32_t bk=recs_key_index(bt,{});",data.index()));
            self.fail_if(&format!("bk!=UINT32_MAX && (uintptr_t)&({address})-(uintptr_t)bt->entries[bk].base < (size_t)bt->count*sizeof({ty}) && ({tags})"),"R018",message,span);
            self.line(format_args!("}}"));
        } else {
            for (i, table) in tables.iter().enumerate() {
                if !table.contains(data) || !bindings.iter().any(|b| table.contains(b.tag)) {
                    continue;
                }
                let base = super::world::column(i, data);
                let count = if self.module.world.dynamic {
                    format!("w{i}_count")
                } else {
                    table.entities.len().to_string()
                };
                self.fail_if(
                    &format!(
                        "(uintptr_t)&({address})-(uintptr_t){base} < (size_t){count}*sizeof({ty})"
                    ),
                    "R018",
                    message,
                    span,
                );
            }
        }
    }

    fn store_signals(&mut self, place: usize, address: &str, span: Span) {
        let host = &self.module.host;
        let writes = host.writes.get(&place).map_or(&[][..], Vec::as_slice);
        use crate::native::publication::ProjectionWriteHandle;
        let handle = host.projection_write_handles.get(&place);
        let mut routes = 0;
        let mut owners = std::collections::BTreeSet::new();
        for write in writes {
            match write.signal {
                Signal::Projection(_) => routes += 1,
                Signal::ProjectionRow { resource, .. } => {
                    routes += 1;
                    if handle.is_none() {
                        owners.insert(resource);
                    }
                }
                _ => {}
            }
        }
        let shared_epoch = routes > 1;
        let scoped = shared_epoch || !owners.is_empty();
        if scoped {
            self.line(format_args!("{{"));
            self.indent += 1;
        }
        if shared_epoch {
            self.line(format_args!("uint64_t projection_epoch = 0;"));
        }
        for resource in &owners {
            self.line(format_args!("const recs_row_notice projection_owner_{resource} = recs_row_write_owner_{resource}(&{address});"));
        }
        let epoch = if shared_epoch {
            "projection_epoch"
        } else {
            "recs_next_projection_epoch()"
        };
        for write in writes {
            let test = self.write_test(write, address);
            let conditional = test.is_some();
            if let Some(test) = test {
                self.line(format_args!("if ({test}) {{"));
                self.indent += 1;
            }
            match write.signal {
                Signal::Version(resource) => self.touch_change(place, resource, address, span),
                Signal::Projection(route) => {
                    if host.projection_point_versions.contains(&route) {
                        self.line(format_args!("recs_projection_write_{route} = (recs_projection_write){{recs_projection_version_{route}, &{address}, sizeof({address})}};"));
                    }
                    if shared_epoch {
                        self.line(format_args!("if (!projection_epoch) projection_epoch = recs_next_projection_epoch();"));
                    }
                    self.line(format_args!("recs_projection_version_{route} = {epoch};"));
                }
                Signal::ProjectionRow {
                    projection,
                    field,
                    resource,
                    target,
                } => {
                    let (entity, endpoint) = match handle {
                        Some(ProjectionWriteHandle::Static(entity)) => {
                            (format!("UINT64_C({entity})"), None)
                        }
                        Some(ProjectionWriteHandle::Dynamic(entity)) => (t(*entity), None),
                        Some(ProjectionWriteHandle::Local(local)) => {
                            (format!("l{}", local.index()), None)
                        }
                        Some(ProjectionWriteHandle::Pair { source, target }) => {
                            (t(*source), Some(t(*target)))
                        }
                        None => (
                            format!("projection_owner_{resource}.entity"),
                            Some(format!("projection_owner_{resource}.target")),
                        ),
                    };
                    let condition = if let Some(target) = target {
                        let endpoint = endpoint.expect("pair write target");
                        Some(format!("{endpoint} == UINT64_C({target})"))
                    } else if handle.is_none() {
                        Some(entity.clone())
                    } else {
                        None
                    };
                    if let Some(condition) = &condition {
                        self.line(format_args!("if ({condition}) {{"));
                        self.indent += 1;
                    }
                    if shared_epoch {
                        self.line(format_args!("if (!projection_epoch) projection_epoch = recs_next_projection_epoch();"));
                    }
                    if self.scalar_projection_column(projection) {
                        self.line(format_args!(
                            "recs_projection_input_{field}[(uint32_t){entity}] = {epoch};"
                        ));
                    } else {
                        self.line(format_args!("recs_projection_rows_{projection}[(uint32_t){entity}].input_version_{field} = {epoch};"));
                    }
                    if condition.is_some() {
                        self.indent -= 1;
                        self.line(format_args!("}}"));
                    }
                }
                Signal::RowSource {
                    group,
                    source,
                    resource,
                } => {
                    self.record_row_write(group, source, resource, address, span);
                }
                Signal::SparseRow { work, resource } => {
                    if owners.contains(&resource) {
                        self.line(format_args!(
                            "recs_mark_sparse_row_{work}(projection_owner_{resource}.entity);"
                        ));
                    } else {
                        self.line(format_args!("recs_mark_sparse_row_{work}(recs_row_write_owner_{resource}(&{address}).entity);"));
                    }
                }
                Signal::Derivation(id) | Signal::DynamicDerivation(id) => {
                    self.invalidate_derivation(id)
                }
                Signal::Reaction(group) => self.line(format_args!("recs_written_{group} = true;")),
            }
            if conditional {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        if scoped {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn write_test(&self, write: &Write, address: &str) -> Option<String> {
        let addresses = write
            .compare
            .iter()
            .map(|path| {
                let target = self.global_path(path);
                format!("(const void *)&{address} == (const void *)&{target}")
            })
            .collect::<Vec<_>>()
            .join(" || ");
        let targets = (!addresses.is_empty()).then_some(addresses);
        if let Signal::DynamicDerivation(id) = write.signal {
            let reads =
                format!("recs_reads_overlap(&recs_reads_{id}, &{address}, sizeof({address}))");
            return Some(match targets {
                Some(targets) => format!("({targets}) && {reads}"),
                None => reads,
            });
        }
        targets
    }

    pub(super) fn global_path(&self, path: &Path) -> String {
        let mut name = format!("g{}", path.global.index());
        use std::fmt::Write;
        for field in &path.fields {
            write!(name, ".m{}", field.index()).unwrap();
        }
        name
    }

    pub(super) fn derived_equal(&mut self, ty: Type, left: &str, right: &str) -> String {
        let mut pending = vec![(ty, left.to_owned(), right.to_owned())];
        let mut tests = Vec::new();
        while let Some((ty, left, right)) = pending.pop() {
            let test = match ty {
                Type::Record(owner) => {
                    for field in self.module.records[owner.index()].clone().rev() {
                        pending.push((
                            self.module.field_types[field as usize],
                            format!("{left}.m{field}"),
                            format!("{right}.m{field}"),
                        ));
                    }
                    continue;
                }
                Type::Float { .. } => format!("memcmp(&{left}, &{right}, sizeof {left}) == 0"),
                Type::String => {
                    self.use_equal(ty);
                    format!("recs_equal_string({left}, {right})")
                }
                Type::Array(id) => {
                    self.use_equal(ty);
                    format!("recs_equal_a{}(&{left}, &{right})", id.index())
                }
                _ => format!("{left} == {right}"),
            };
            tests.push(test);
        }
        if tests.is_empty() {
            "true".into()
        } else {
            tests.join(" && ")
        }
    }

    pub(super) fn load_derived(&mut self, out: Temp, id: DeclId) {
        self.line(format_args!("{} = recs_observe_{}();", t(out), id.index()));
    }

    pub(super) fn invalidate_derivation(&mut self, id: usize) {
        let derive = &self.module.host.derives[&id];
        if !self.module.host.row_reactions.is_empty() {
            self.line(format_args!("recs_rows_dirty = true;"));
        }
        if !derive.groups.is_empty() && (derive.parent.is_some() || !derive.readers.is_empty()) {
            self.line(format_args!("recs_derive_status_{id} |= 1;"));
        } else {
            self.line(format_args!("recs_derive_status_{id} = 1;"));
        }
    }

    pub(super) fn notify(&mut self, stages: &Stages) {
        for id in &stages.derives {
            let derive = &self.module.host.derives[id];
            if derive.invalidated && !derive.groups.is_empty() {
                self.line(format_args!("recs_compare_derived_{id}();"));
            }
        }
        for id in &self.module.host.projection_derives {
            if stages.derives.binary_search(id).is_err() {
                let derive = &self.module.host.derives[id];
                if !derive.groups.is_empty() {
                    self.line(format_args!("recs_compare_derived_{id}();"));
                }
            }
        }
        for &group in &stages.groups {
            self.line(format_args!("if (recs_written_{group}) {{"));
            self.indent += 1;
            self.wake_reaction(group);
            self.line(format_args!("recs_written_{group} = false;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn invocation(&mut self, id: DeclId) {
        let plan = &self.module.host;
        let index = id.index();
        if let Some(&(event, _, _)) = plan.handlers.get(&index) {
            self.invoke_handler(id, event);
            return;
        }
        let reaction = plan.reactions.get(&index);
        let function = self.module.functions[index].as_ref().unwrap();
        let guarded = function.expression.is_some()
            && !plan.activation_handles_condition(index)
            && plan.row_guards.get(&function.scans.start) != Some(&index);
        let state_only = reaction.is_none()
            && plan.work_activation.contains_key(&index)
            && !self.state_dispatch.contains(index);
        if state_only {
            self.line(format_args!("if (recs_active_{index}) {{"));
            self.indent += 1;
        }
        if reaction.is_some() {
            let pending = self.pending_reaction(index);
            let active = if plan.work_activation.contains_key(&index) {
                format!("recs_active_{index} && ")
            } else {
                String::new()
            };
            self.line(format_args!("if ({active}({pending})) {{"));
            self.indent += 1;
            if plan.feedback.contains(&index) {
                self.line(format_args!("recs_reacting = UINT32_C({});", index + 1));
            }
        }
        self.begin_changes(id);
        if guarded {
            self.line(format_args!("if (recs_guard_{index}()) {{"));
            self.indent += 1;
        }
        if plan.row_reactions.contains_key(&index) {
            self.line(format_args!("f{index}(false);"));
            self.reset_row_feedback();
            if plan.sparse_row_reactions.contains_key(&index) {
                self.line(format_args!("recs_finish_sparse_rows_{index}();"));
            }
        } else {
            self.line(format_args!("f{index}();"));
        }
        self.ack_changes(id);
        if let Some(groups) = reaction {
            if plan.row_reactions.contains_key(&index) {
                self.update_row_reaction_ready(index);
            } else {
                self.set_ready(index, false);
            }
            for group in groups {
                self.line(format_args!("recs_eligible_{group} = false;"));
            }
        }
        let publish_after_guard = guarded && plan.guard_publishes[index];
        if !publish_after_guard {
            self.publish(id);
        }
        if guarded {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if state_only {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if guarded {
            self.ack_changes(id);
        }
        if publish_after_guard {
            self.publish(id);
        }
        if reaction.is_some() {
            if plan.feedback.contains(&index) {
                self.line(format_args!("recs_reacting = 0;"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn publish(&mut self, id: DeclId) {
        let plan = &self.module.host;
        let stages = plan.for_work(&self.module.schedule, id);
        self.publish_stages(stages, true);
    }

    pub(super) fn publish_stages(&mut self, stages: &Stages, events: bool) {
        let plan = &self.module.host;
        self.publish_stage_commands(stages);
        if plan.machines.is_empty() || !stages.transitions {
            self.publish_stage_observers(stages, events);
            return;
        }
        self.line(format_args!("if (recs_state_count) {{"));
        self.indent += 1;
        self.line(format_args!("recs_state_waves(false);"));
        let mut changed = plan.transition.clone();
        changed.merge_observers(stages.clone());
        let distinct = changed.derives != stages.derives
            || changed.groups != stages.groups
            || (events && changed.events != stages.events)
            || changed.changes != stages.changes;
        if distinct {
            self.publish_stage_observers(&changed, events);
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.publish_stage_observers(stages, events);
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        if !distinct {
            self.publish_stage_observers(stages, events);
        }
    }

    pub(super) fn publish_observers(&mut self, stages: &Stages) {
        self.publish_stage_observers(stages, true);
    }

    fn publish_stage_observers(&mut self, stages: &Stages, events: bool) {
        if stages.changes {
            self.line(format_args!("recs_publish_changes();"));
        }
        self.publish_projection_changes();
        self.notify(stages);
        self.publish_row_observations();
        if events {
            self.publish_events(&stages.events);
        }
    }
}

fn field_suffix(fields: &[crate::ir::FieldId]) -> String {
    use std::fmt::Write;
    let mut suffix = String::new();
    for field in fields {
        write!(suffix, ".m{}", field.index()).unwrap();
    }
    suffix
}
