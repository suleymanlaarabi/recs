//! Collects the accesses and effects of each body.
use super::*;

#[derive(Clone, Copy)]
enum Task {
    Value(ValueId, AccessMode),
    Access(ValueId, AccessMode),
    Finish(ValueId),
    Borrow(ValueId, ValueId, AccessMode, ValueId),
    Call(ValueId, DeclId),
    Conditional(bool),
}

impl Pass<'_> {
    pub(super) fn collect(&mut self) {
        for node in &self.hir.flows {
            match node.kind {
                Flow::Bind(local, value, _) => self.bindings[local.index()] = Some(value),
                Flow::Assign { target, .. } => self.mark_handle_write(target),
                _ => {}
            }
        }
        if self.track_loans {
            for value in &self.hir.values {
                if let Operation::Unary(Unary::BorrowMut, target) = value.operation {
                    self.mark_handle_write(target);
                }
            }
        }
        for locals in self
            .hir
            .declarations
            .iter()
            .map(|body| body.row_locals.clone())
            .chain(self.hir.flows.iter().filter_map(|node| match &node.kind {
                Flow::QueryNext { locals, .. } => Some(locals.clone()),
                _ => None,
            }))
        {
            let locals = slice(&self.hir.local_lists, locals);
            if let Some(&row) = locals.first() {
                for &local in locals {
                    self.local_rows[local.index()] = Some(row);
                }
                for pair in locals.windows(2) {
                    if let (Origin::Query(_, data), Origin::Query(_, target)) = (
                        self.hir.locals[pair[0].index()].origin,
                        self.hir.locals[pair[1].index()].origin,
                    ) {
                        let (data, target) = (
                            self.hir.bindings[data as usize],
                            self.hir.bindings[target as usize],
                        );
                        if data.term == target.term
                            && matches!(data.kind, BindingKind::Data)
                            && matches!(target.kind, BindingKind::Target)
                        {
                            self.pair_targets[pair[0].index()] = Some(pair[1]);
                        }
                    }
                }
            }
        }

        let mut pending = Vec::new();
        let mut tasks = Vec::new();
        for (owner, decl) in self.hir.declarations.iter().enumerate() {
            let site = Site::Declaration(DeclId::from_index(owner));
            if let Some(query) = decl.query
                && !matches!(
                    self.hir.declaration_info[owner].kind,
                    DeclarationKind::Query | DeclarationKind::System
                )
            {
                self.scan(owner, query, site);
            }
            if let Some(condition) = decl.condition {
                self.standalone(owner, condition, &mut tasks);
                self.summaries[owner].guard_direct = self.summaries[owner].direct.len();
                self.summaries[owner].guard_calls = self.summaries[owner].calls.len();
            }
            if matches!(
                self.hir.declaration_info[owner].kind,
                DeclarationKind::Derive
            ) && let Some(value) = decl.value
            {
                self.standalone(owner, value, &mut tasks);
            }
            pending.extend(decl.root.map(|root| (root, false)));
            while let Some((flow, conditional)) = pending.pop() {
                if self.flow_owner[flow.index()]
                    .replace(DeclId::from_index(owner))
                    .is_some()
                {
                    continue;
                }
                self.flow_conditional[flow.index()] = conditional;
                self.conditional = conditional;
                let start = self.events.len() as u32;
                self.instruction(owner, flow, &mut tasks);
                self.flows[flow.index()] = start..self.events.len() as u32;
                if let [Some(first), second] = self.hir.reachable_successors(flow) {
                    // Only the single-successor prefix is guaranteed to execute.
                    pending.push((
                        first,
                        conditional || second.is_some_and(|next| next != first),
                    ));
                    pending.extend(
                        second
                            .filter(|&next| next != first)
                            .map(|next| (next, true)),
                    );
                }
            }
            self.conditional = false;
        }
        for (index, field) in self.hir.fields.iter().enumerate() {
            if let Some(value) = field.projection_value {
                self.standalone(self.hir.declarations.len() + index, value, &mut tasks);
            }
        }
    }

    fn mark_handle_write(&mut self, target: ValueId) {
        let value = &self.hir.values[target.index()];
        if value.ty == Type::Entity
            && let Operation::Local(local) = value.operation
        {
            self.modified_handles[local.index()] = true;
        }
    }

    fn standalone(&mut self, owner: usize, value: ValueId, tasks: &mut Vec<Task>) {
        let start = self.events.len();
        self.expression(owner, value, AccessMode::Read, tasks);
        if self.events.len() > start {
            self.expression_traces
                .push((owner, start..self.events.len()));
        }
    }

    fn scan(&mut self, owner: usize, query: QueryId, site: Site) {
        self.direct(owner, EffectKind::Scan(query), site);
        if self.hir.queries[query.index()].changed {
            self.direct(owner, EffectKind::ChangedQuery(query), site);
        }
    }

    fn instruction(&mut self, owner: usize, id: FlowId, tasks: &mut Vec<Task>) {
        let site = Site::Flow(id);
        let flow = &self.hir.flows[id.index()].kind;
        let mut value = |pass: &mut Self, value, mode| pass.expression(owner, value, mode, tasks);
        match *flow {
            Flow::Evaluate(id, _) | Flow::Bind(_, id, _) | Flow::Return(Some(id), _) => {
                value(self, id, AccessMode::Read);
            }
            Flow::Return(None, _)
                if self.hir.declarations[owner]
                    .result
                    .is_some_and(|ty| ty != Type::Unit) =>
            {
                self.diagnostics.push(Diagnostic::new(
                    "E310",
                    self.span(site),
                    "a path reaches the end without returning a value",
                ));
            }
            Flow::Branch { condition, .. } => value(self, condition, AccessMode::Read),
            Flow::Present { value: input, .. } => value(self, input, AccessMode::Presence),
            Flow::Assign {
                target,
                op,
                value: rhs,
                ..
            } => {
                if op != Assign::Set {
                    value(self, target, AccessMode::Read);
                } else {
                    self.address_tasks(target, tasks);
                    self.walk(owner, tasks);
                }
                self.expression(owner, rhs, AccessMode::Read, tasks);
                self.record_access(owner, target, AccessMode::Write);
                if let Some(check) = flow.runtime_check(self.hir) {
                    self.checked_assignments.push((id, check));
                }
            }
            Flow::QueryStart { query, .. } => self.scan(owner, query, site),
            Flow::ParallelFor {
                start,
                end,
                partition,
                ..
            } => {
                for arg in partition.into_iter().flatten() {
                    value(self, arg, AccessMode::Read);
                }
                value(self, start, AccessMode::Read);
                value(self, end, AccessMode::Read);
            }
            Flow::Emit(event, ref args, _) => {
                for &arg in slice(&self.hir.operands, args.clone()) {
                    value(self, arg, AccessMode::Read);
                }
                self.direct(owner, EffectKind::Emit(event), site);
            }
            Flow::Transition(state, variant, _) => {
                self.direct(owner, EffectKind::Transition(state, variant), site);
            }
            Flow::Despawn(entity, _) => {
                value(self, entity, AccessMode::Read);
                self.direct(
                    owner,
                    EffectKind::Structure(Structural::Despawn(self.identity(entity))),
                    site,
                );
            }
            Flow::Stop(_) => self.direct(owner, EffectKind::Stop, site),
            _ => {}
        }
    }

    fn expression(&mut self, owner: usize, id: ValueId, mode: AccessMode, tasks: &mut Vec<Task>) {
        tasks.push(Task::Value(id, mode));
        self.walk(owner, tasks);
    }

    fn walk(&mut self, owner: usize, tasks: &mut Vec<Task>) {
        while let Some(task) = tasks.pop() {
            match task {
                Task::Value(id, mode) => self.expand(id, mode, tasks),
                Task::Access(id, mode) => self.record_access(owner, id, mode),
                Task::Borrow(arg, id, mode, call) => {
                    if let Some(access) = self.path(arg) {
                        let parent = self.local_base(arg);
                        self.note_alias(parent, mode);
                        if owner < self.hir.declarations.len()
                            && matches!(
                                self.kind(DeclId::from_index(owner)),
                                DeclarationKind::Function
                            )
                            && matches!(
                                self.out.accesses[access.index()].root,
                                AccessRoot::Data { .. } | AccessRoot::Global(_)
                            )
                            && !parent.is_some_and(|local| self.is_loan(local))
                        {
                            self.direct(
                                owner,
                                EffectKind::Acquire(access, mode, None),
                                Site::Value(id),
                            );
                        }
                        self.events.push(Event::Borrow(Loan {
                            alias: None,
                            access,
                            mode,
                            start: Site::Value(id),
                            parent,
                            until_return: Some(call),
                        }));
                    }
                }
                Task::Call(id, callee) => {
                    self.summaries[owner].calls.push((id, self.conditional));
                    self.events.push(Event::Call(id, callee));
                }
                Task::Conditional(conditional) => self.conditional = conditional,
                Task::Finish(id) => self.value_effect(owner, id),
            }
        }
    }

    fn push_values(tasks: &mut Vec<Task>, values: &[ValueId]) {
        tasks.extend(
            values
                .iter()
                .rev()
                .map(|&id| Task::Value(id, AccessMode::Read)),
        );
    }

    fn expand(&self, id: ValueId, mode: AccessMode, tasks: &mut Vec<Task>) {
        let value = &self.hir.values[id.index()];
        tasks.push(Task::Finish(id));
        match value.operation {
            Operation::Field(..)
            | Operation::Index { .. }
            | Operation::Global(_)
            | Operation::Local(_)
            | Operation::Access(..) => {
                tasks.push(Task::Access(id, mode));
                self.address_tasks(id, tasks);
            }
            Operation::Buffer {
                base,
                op,
                arguments,
            } => {
                let mode = if op.writes() {
                    AccessMode::Write
                } else {
                    AccessMode::Read
                };
                tasks.push(Task::Access(base, mode));
                tasks.extend(
                    arguments
                        .into_iter()
                        .rev()
                        .flatten()
                        .map(|id| Task::Value(id, AccessMode::Read)),
                );
            }
            Operation::QueryIndex { entity, .. } => {
                tasks.push(Task::Value(entity, AccessMode::Read))
            }
            Operation::QueryRows { index, .. } => {
                tasks.extend(index.map(|id| Task::Value(id, AccessMode::Read)));
            }
            Operation::Repeat(item) => tasks.push(Task::Value(item, AccessMode::Read)),
            Operation::Array(ref range) | Operation::Simd(ref range) => {
                Self::push_values(tasks, slice(&self.hir.operands, range.clone()));
            }
            Operation::Unary(_, input) | Operation::Cast(input) => {
                tasks.push(Task::Value(input, AccessMode::Read));
            }
            Operation::Binary(_, left, right) => Self::push_values(tasks, &[left, right]),
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
                otherwise,
            } => {
                match self.hir.known_bool(left) {
                    Some(flag) => {
                        let branch = if flag == evaluate_right_on {
                            Some(right)
                        } else {
                            otherwise
                        };
                        tasks.extend(branch.map(|branch| Task::Value(branch, AccessMode::Read)));
                    }
                    None => {
                        tasks.push(Task::Conditional(self.conditional));
                        tasks.extend(otherwise.map(|branch| Task::Value(branch, AccessMode::Read)));
                        tasks.push(Task::Value(right, AccessMode::Read));
                        tasks.push(Task::Conditional(true));
                    }
                }
                tasks.push(Task::Value(left, AccessMode::Read));
            }
            Operation::Call(callee, ref range) => {
                tasks.push(Task::Call(id, callee));
                for &arg in slice(&self.hir.operands, range.clone()).iter().rev() {
                    match self.hir.values[arg.index()].operation {
                        Operation::Unary(op @ (Unary::Borrow | Unary::BorrowMut), place) => {
                            let mode = if op == Unary::Borrow {
                                AccessMode::Read
                            } else {
                                AccessMode::Write
                            };
                            tasks.push(Task::Borrow(place, arg, mode, id));
                            self.address_tasks(place, tasks);
                        }
                        _ => tasks.push(Task::Value(arg, AccessMode::Read)),
                    }
                }
            }
            Operation::Print { input, .. } => tasks.push(Task::Value(input, AccessMode::Read)),
            Operation::Builtin(_, ref range) | Operation::String(ref range) => {
                Self::push_values(tasks, slice(&self.hir.operands, range.clone()));
            }
            Operation::Record(ref range) => tasks.extend(
                slice(&self.hir.record_fields, range.clone())
                    .iter()
                    .rev()
                    .map(|&(_, value)| Task::Value(value, AccessMode::Read)),
            ),
            Operation::Spawn(_, ref range) => {
                for entry in slice(&self.hir.entries, range.clone()).iter().rev() {
                    tasks.extend(
                        entry
                            .value
                            .map(|value| Task::Value(value, AccessMode::Read)),
                    );
                    Self::key_tasks(entry.key, tasks);
                }
            }
            Operation::Add(entity, entry) => {
                tasks.extend(
                    entry
                        .value
                        .map(|value| Task::Value(value, AccessMode::Read)),
                );
                Self::key_tasks(entry.key, tasks);
                tasks.push(Task::Value(entity, AccessMode::Read));
            }
            Operation::Remove(entity, key) => {
                Self::key_tasks(key, tasks);
                tasks.push(Task::Value(entity, AccessMode::Read));
            }
            _ => {}
        }
    }

    fn address_tasks(&self, mut id: ValueId, tasks: &mut Vec<Task>) {
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Field(base, _) => id = base,
                Operation::Index { base, index, .. } => {
                    tasks.push(Task::Value(index, AccessMode::Read));
                    id = base;
                }
                Operation::Access(entity, key) => {
                    Self::key_tasks(key, tasks);
                    tasks.push(Task::Value(entity, AccessMode::Read));
                    break;
                }
                Operation::Local(_) | Operation::Global(_) => break,
                _ => {
                    tasks.push(Task::Value(id, AccessMode::Read));
                    break;
                }
            }
        }
    }

    fn key_tasks(key: Key, tasks: &mut Vec<Task>) {
        if let Key::Pair { target, .. } = key {
            tasks.push(Task::Value(target, AccessMode::Read));
        }
    }

    fn value_effect(&mut self, owner: usize, id: ValueId) {
        let site = Site::Value(id);
        let value = &self.hir.values[id.index()];
        let effect = match value.operation {
            Operation::Call(function, _)
                if self
                    .hir
                    .engine
                    .as_ref()
                    .is_some_and(|engine| engine.input_kind(function) != 0) =>
            {
                EffectKind::EngineInput
            }
            Operation::Changed(ref sources) => {
                for &source in slice(&self.hir.operands, sources.clone()) {
                    let site = Site::Value(source);
                    if let Some(access) = self.path(source) {
                        if self.is_buffer_access(access) && !self.is_global_access(access) {
                            self.diagnostics.push(Diagnostic::new(
                                "E327",
                                self.span(site),
                                "only the buffers of globals and groups can be watched",
                            ));
                        } else {
                            self.direct(owner, EffectKind::Observe(access), site);
                        }
                    } else {
                        self.diagnostics.push(Diagnostic::new(
                            "E327",
                            self.span(site),
                            "expected an observable change source",
                        ));
                    }
                }
                return;
            }
            Operation::Variant { state, .. } | Operation::Current(state) => {
                EffectKind::State(state)
            }
            Operation::Time { elapsed, .. } => EffectKind::Time { elapsed },
            Operation::Spent => EffectKind::WallClock,
            Operation::QueryIndex { query, .. } | Operation::QueryRows { query, .. } => {
                self.scan(owner, query, site);
                if let Some(check) = value.runtime_check() {
                    self.direct(owner, EffectKind::Check(check), site);
                }
                return;
            }
            Operation::Print { .. } => EffectKind::Print,
            Operation::Spawn(prefab, _) => EffectKind::Structure(Structural::Reserve(prefab)),
            Operation::Add(entity, entry) => {
                EffectKind::Structure(Structural::Add(self.world_path(entity, entry.key)))
            }
            Operation::Remove(entity, key) => {
                EffectKind::Structure(Structural::Remove(self.world_path(entity, key)))
            }
            _ => {
                if let Some(check) = value.runtime_check() {
                    self.direct(owner, EffectKind::Check(check), site);
                }
                return;
            }
        };
        self.direct(owner, effect, site);
        if let Some(check) = value.runtime_check() {
            self.direct(owner, EffectKind::Check(check), site);
        }
    }

    pub(super) fn local_base(&self, mut id: ValueId) -> Option<LocalId> {
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Field(base, _) | Operation::Index { base, .. } => id = base,
                Operation::Local(local) => return Some(local),
                _ => return None,
            }
        }
    }

    pub(super) fn note_alias(&mut self, mut local: Option<LocalId>, mode: AccessMode) {
        while let Some(id) = local {
            if !self.is_loan(id) {
                break;
            }
            let entry = &mut self.alias_modes[id.index()];
            if mode != AccessMode::Presence && *entry != Some(AccessMode::Write) {
                *entry = Some(mode);
            }
            local = self.parent_alias(id);
        }
    }

    pub(super) fn parent_alias(&self, local: LocalId) -> Option<LocalId> {
        match self.hir.locals[local.index()].origin {
            Origin::Presence(value) => self.local_base(value),
            _ => None,
        }
    }

    fn record_access(&mut self, owner: usize, id: ValueId, mode: AccessMode) {
        let Some(path) = self.path(id) else { return };
        let local = self.local_base(id);
        let site = Site::Value(id);
        if self.track_loans {
            self.note_alias(local, mode);
            self.events.push(Event::Access(path, mode, site, local));
        }
        if !matches!(self.out.accesses[path.index()].root, AccessRoot::Local(_)) {
            self.direct(owner, EffectKind::Access(path, mode), site);
        }
    }

    pub(super) fn identity(&self, mut value: ValueId) -> EntityIdentity {
        loop {
            match self.hir.values[value.index()].operation {
                Operation::Global(decl) => {
                    if matches!(self.kind(decl), DeclarationKind::Entity) {
                        return EntityIdentity::Static(decl);
                    }
                    let init = self.hir.declarations[decl.index()].initial_value;
                    if matches!(self.kind(decl), DeclarationKind::Global { mutable: false })
                        && let Some(id) = init
                        && let Constant::Entity(target) = self.hir.constants[id.index()]
                    {
                        return EntityIdentity::Static(target);
                    }
                }
                Operation::Local(local) => {
                    let info = self.hir.locals[local.index()];
                    match info.origin {
                        Origin::Query(_, binding)
                            if matches!(
                                self.hir.bindings[binding as usize].kind,
                                BindingKind::Source
                            ) =>
                        {
                            return EntityIdentity::Row(self.local_rows[local.index()].unwrap());
                        }
                        Origin::Query(_, binding)
                            if matches!(
                                self.hir.bindings[binding as usize].kind,
                                BindingKind::Target
                            ) =>
                        {
                            return EntityIdentity::Local(local);
                        }
                        Origin::Presence(input) => {
                            value = input;
                            continue;
                        }
                        _ => {}
                    }
                    if !self.modified_handles[local.index()]
                        && !matches!(info.origin, Origin::Parameter(PassMode::Exclusive))
                    {
                        if let Some(input) = self.bindings[local.index()] {
                            value = input;
                            continue;
                        }
                        return EntityIdentity::Local(local);
                    }
                }
                _ => {}
            }
            return EntityIdentity::Value(value);
        }
    }

    pub(super) fn local_path(&mut self, local: LocalId) -> AccessId {
        let root = match self.hir.locals[local.index()].origin {
            Origin::Parameter(PassMode::Shared | PassMode::Exclusive) => {
                AccessRoot::Parameter(local)
            }
            Origin::Presence(input) if self.hir.locals[local.index()].ty != Type::Entity => {
                if let Some(path) = self.path(input) {
                    return path;
                }
                AccessRoot::Local(local)
            }
            Origin::Query(query, binding) => {
                let binding = self.hir.bindings[binding as usize];
                let row = EntityIdentity::Row(self.local_rows[local.index()].unwrap());
                if !matches!(binding.kind, BindingKind::Data) {
                    AccessRoot::Local(local)
                } else {
                    let (data, target) = match self.hir.terms[binding.term as usize].selector {
                        Match::Component(data) => (data, None),
                        Match::Pair {
                            relation, target, ..
                        } => (
                            relation,
                            Some(target.map_or_else(
                                || {
                                    self.pair_targets[local.index()]
                                        .map_or(EntityIdentity::Unknown, EntityIdentity::Local)
                                },
                                EntityIdentity::Static,
                            )),
                        ),
                        Match::Source => unreachable!(),
                    };
                    AccessRoot::Data {
                        data,
                        source: row,
                        target,
                        query: Some(query),
                    }
                }
            }
            _ => AccessRoot::Local(local),
        };
        self.intern(AccessPath {
            root,
            fields: FieldPath::Whole,
        })
    }

    fn world_root(&self, entity: ValueId, key: Key) -> AccessRoot {
        AccessRoot::Data {
            data: data_key(key),
            source: self.identity(entity),
            target: match key {
                Key::Component(_) => None,
                Key::Pair { target, .. } => Some(self.identity(target)),
            },
            query: None,
        }
    }

    fn world_path(&mut self, entity: ValueId, key: Key) -> AccessId {
        self.intern(AccessPath {
            root: self.world_root(entity, key),
            fields: FieldPath::Whole,
        })
    }

    /// Whether a path starts at a global of the program.
    pub(super) fn is_global_access(&self, access: AccessId) -> bool {
        matches!(self.out.accesses[access.index()].root, AccessRoot::Global(id)
            if matches!(self.kind(id), DeclarationKind::Global { .. }))
    }

    pub(super) fn is_buffer_access(&self, access: AccessId) -> bool {
        let path = &self.out.accesses[access.index()];
        let mut ty = match path.root {
            AccessRoot::Global(id) => self.hir.declarations[id.index()].result,
            AccessRoot::Data { data, .. } => Some(Type::Record(data)),
            _ => None,
        };
        if let Some(field) = path.fields.iter().next_back() {
            ty = match ty {
                Some(Type::Buffer(_)) => ty,
                _ => Some(self.hir.fields[field.index()].ty),
            };
        }
        ty.is_some_and(|ty| self.hir.owns_buffer(ty))
    }

    pub(super) fn path(&mut self, id: ValueId) -> Option<AccessId> {
        if let Some(path) = self.access_cache[id.index()] {
            return Some(path);
        }
        let mut root = id;
        let mut first = None;
        let mut fields = Vec::new();
        let access = loop {
            match self.hir.values[root.index()].operation {
                Operation::Field(base, field) => {
                    if let Some(previous) = first.replace(field) {
                        fields.push(previous);
                    }
                    root = base;
                }
                Operation::Index { base, .. } => {
                    // Unknown buffer indices can alias, but distinct fields cannot.
                    // The path of a component stops at its buffer.
                    if !self.hir.global_buffer(base) {
                        first = None;
                        fields.clear();
                    }
                    root = base;
                }
                Operation::Local(local) => {
                    let base = self.local_path(local);
                    if first.is_none() {
                        self.access_cache[id.index()] = Some(base);
                        return Some(base);
                    }
                    let base = &self.out.accesses[base.index()];
                    for &field in base.fields.iter().rev() {
                        if let Some(previous) = first.replace(field) {
                            fields.push(previous);
                        }
                    }
                    break base.root;
                }
                Operation::Global(decl) => break AccessRoot::Global(decl),
                Operation::Access(entity, key) => {
                    if first.is_none() {
                        let path = self.world_path(entity, key);
                        self.access_cache[id.index()] = Some(path);
                        return Some(path);
                    }
                    break self.world_root(entity, key);
                }
                _ => return None,
            }
        };
        let fields = match first {
            None => FieldPath::Whole,
            Some(field) if fields.is_empty() => FieldPath::Field(field),
            Some(field) => {
                fields.push(field);
                fields.reverse();
                fields.into()
            }
        };
        let path = self.intern(AccessPath {
            root: access,
            fields,
        });
        self.access_cache[id.index()] = Some(path);
        Some(path)
    }
}
