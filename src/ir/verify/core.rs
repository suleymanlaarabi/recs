//! Checks declarations, queries, keys and world entries.
use super::*;
use crate::syntax::ast::Filter;

impl Verify<'_, '_> {
    pub(super) fn core(&self) -> Result {
        let hir = self.hir;
        row("declarations", 0, None).check(
            hir.declarations.len() == hir.declaration_info.len()
                && hir.declarations.len() == hir.call_groups.len(),
            "declaration tables have different lengths",
        )?;
        for (i, field) in hir.persist.fields.iter().enumerate() {
            let at = row("persistent fields", i, field.field.span);
            at.check(
                matches!(
                    self.kind(at, field.id)?,
                    DeclarationKind::Global { mutable: true }
                ) && field.scope <= 2,
                "invalid persistence binding",
            )?;
        }
        for (i, field) in hir.persist.world.iter().enumerate() {
            let at = row("persistent components", i, None);
            self.entity(at, field.entity)?;
            at.check(
                !field.key.is_empty()
                    && hir
                        .fields
                        .get(field.member as usize)
                        .is_some_and(|f| f.owner == field.component),
                "invalid persistent component field",
            )?;
        }
        for (index, (decl, info)) in hir
            .declarations
            .iter()
            .zip(&hir.declaration_info)
            .enumerate()
        {
            let at = row("declarations", index, info.span);
            at.check(
                !(decl.constant_function || decl.inline_function)
                    || matches!(info.kind, DeclarationKind::Function),
                "function policy attached to a non-function declaration",
            )?;
            self.declaration(at, decl, info.kind)?;
        }
        for (index, &span) in hir.variants.iter().enumerate() {
            self.span(row("variants", index, span), span)?;
        }
        for (index, order) in hir.orders.iter().enumerate() {
            let at = row("orders", index, order.span);
            self.span(at, order.span)?;
            if let OrderTarget::Declaration(id) = order.kind.1 {
                self.work_or_phase(at, id)?;
            }
        }
        for (index, field) in hir.fields.iter().enumerate() {
            let at = row("fields", index, field.span);
            self.span(at, field.span)?;
            self.ty(at, field.ty)?;
            let owner = at.get(&hir.declarations, field.owner.index())?;
            at.check(
                owner.fields.contains(&(index as u32)),
                "field outside its owner",
            )?;
            for id in [field.default, field.projection_value]
                .into_iter()
                .flatten()
            {
                self.value_type(at, id, field.ty)?;
            }
            at.check(
                field.has_default == field.default.is_some(),
                "missing field default",
            )?;
            if let Some(id) = field.prepared {
                at.check(field.has_default, "prepared field has no default")?;
                self.prepared(at, id, field.ty)?;
            }
        }
        self.queries()?;
        for (index, local) in hir.locals.iter().enumerate() {
            let at = row("locals", index, local.span);
            self.span(at, local.span)?;
            self.ty(at, local.ty)?;
            at.check(
                local.previous.is_none_or(|id| id.index() < index),
                "invalid lexical parent",
            )?;
            match local.origin {
                Origin::Owned | Origin::Parameter(_) => {}
                Origin::Presence(id) => {
                    let value = self.value(at, id)?;
                    let Place::Optional { mutable } = value.place else {
                        return at.check(false, "invalid presence origin");
                    };
                    let place = Place::Addressable {
                        mutable,
                        alias: value.ty != Type::Entity,
                    };
                    at.check(
                        value.ty == local.ty
                            && (local.place == place || local.place == place.read_only()),
                        "invalid presence origin",
                    )?;
                }
                Origin::Query(id, binding) => {
                    let query = at.get(&hir.queries, id.index())?;
                    at.check(
                        query.bindings.contains(&binding),
                        "query origin outside bindings",
                    )?;
                    let descriptor = at.get(&hir.bindings, binding as usize)?;
                    at.check(
                        local.ty == descriptor.ty
                            && (local.place == descriptor.place
                                || local.place == descriptor.place.read_only()),
                        "invalid query local",
                    )?;
                }
                Origin::Event(id) => {
                    self.event(at, id)?;
                    at.check(local.ty == Type::Record(id), "invalid event local")?;
                }
            }
        }
        for (index, id) in hir.local_lists.iter().enumerate() {
            row("local_lists", index, None).get(&hir.locals, id.index())?;
        }
        for (index, &id) in hir.operands.iter().enumerate() {
            self.value(row("operands", index, None), id)?;
        }
        for (index, &(field, value)) in hir.record_fields.iter().enumerate() {
            let at = row("record_fields", index, None);
            self.value_type(at, value, at.get(&hir.fields, field.index())?.ty)?;
        }
        for (index, entry) in hir.entries.iter().enumerate() {
            self.entry(row("entries", index, entry.span), *entry)?;
        }
        for (index, entry) in hir.initial_entries.iter().enumerate() {
            let at = row("initial_entries", index, entry.span);
            self.span(at, entry.span)?;
            let owner = match entry.key {
                StaticKey::Component(id) => {
                    self.component(at, id, false)?;
                    id
                }
                StaticKey::Pair(id, target) => {
                    self.relation(at, id)?;
                    self.entity(at, target)?;
                    id
                }
            };
            self.entry_shape(at, owner, entry.value.is_some())?;
            if let Some(id) = entry.value {
                self.prepared(at, id, Type::Record(owner))?;
            }
        }
        for (index, constant) in hir.constants.iter().enumerate() {
            let at = row("constants", index, None);
            match constant {
                Constant::Entity(id) => self.entity(at, *id)?,
                Constant::Record { owner, fields } => {
                    self.ty(at, Type::Record(*owner))?;
                    let values = at.slice(&hir.constant_fields, fields)?;
                    let fields = at.slice(&hir.fields, &hir.declarations[owner.index()].fields)?;
                    at.check(values.len() == fields.len(), "wrong prepared record arity")?;
                    for (&id, field) in values.iter().zip(fields) {
                        at.check(id.index() < index, "invalid constant dependency")?;
                        self.prepared(at, id, field.ty)?;
                    }
                }
                Constant::Array { ty, items } => {
                    self.ty(at, Type::Array(*ty))?;
                    let array = hir.arrays[ty.index()];
                    let values = at.slice(&hir.constant_fields, items)?;
                    at.check(
                        values.len() == array.length as usize,
                        "wrong prepared array length",
                    )?;
                    for &id in values {
                        at.check(id.index() < index, "invalid constant dependency")?;
                        self.prepared(at, id, array.element)?;
                    }
                }
                _ => {}
            }
        }
        for (index, id) in hir.constant_fields.iter().enumerate() {
            row("constant_fields", index, None).get(&hir.constants, id.index())?;
        }
        let mut record_seen = vec![usize::MAX; hir.fields.len()];
        for (index, value) in hir.values.iter().enumerate() {
            let at = row("values", index, value.span);
            self.span(at, value.span)?;
            self.ty(at, value.ty)?;
            self.operation(at, value, &mut record_seen)?;
        }
        self.flows()
    }

    fn declaration(&self, at: Row, decl: &Declaration, kind: DeclarationKind) -> Result {
        let hir = self.hir;
        self.span(at, at.span.unwrap())?;
        if let Some(span) = decl.name {
            self.span(at, span)?;
        }
        at.slice(&hir.fields, &decl.fields)?;
        at.slice(&hir.variants, &decl.variants)?;
        at.slice(&hir.initial_entries, &decl.initial_entries)?;
        at.slice(&hir.orders, &decl.order)?;
        let params = at.slice(&hir.locals, &decl.parameters)?;
        at.check(
            params
                .iter()
                .all(|param| matches!(param.origin, Origin::Parameter(_))),
            "signature contains a non-parameter local",
        )?;
        at.check(
            (hir.call_groups[at.index] as usize) < hir.declarations.len(),
            "invalid call group",
        )?;
        if let Some(ty) = decl.result {
            self.ty(at, ty)?;
        }
        if let Some(id) = decl.root {
            at.get(&hir.flows, id.index())?;
        }
        if let Some(id) = decl.value {
            self.value_type(
                at,
                id,
                decl.result.ok_or_else(|| at.error("missing result type"))?,
            )?;
        }
        if let Some(id) = decl.initial_value {
            self.prepared(
                at,
                id,
                decl.result.ok_or_else(|| at.error("missing result type"))?,
            )?;
        }
        if let Some(id) = decl.condition {
            self.value_type(at, id, Type::Bool)?;
        }
        if let Some(id) = decl.period {
            self.value_type(at, id, Type::Duration)?;
        }
        if let Some(id) = decl.prepared_period {
            self.prepared(at, id, Type::Duration)?;
        }
        at.check(
            decl.period.is_some() == decl.prepared_period.is_some(),
            "missing prepared cadence",
        )?;
        if let Some(id) = decl.times {
            self.value_type(at, id, crate::ir::U32)?;
        }
        if let Some(id) = decl.prepared_times {
            self.prepared(at, id, crate::ir::U32)?;
        }
        if let Some(phase) = decl.phase {
            self.phase(at, phase)?;
        }
        if let Some(id) = decl.base {
            self.prefab(at, id)?;
        }
        at.slice(&hir.local_lists, &decl.row_locals)?;
        if let Some(query) = decl.query {
            at.get(&hir.queries, query.index())?;
            if !matches!(kind, DeclarationKind::Query) {
                self.query_locals(at, query, &decl.row_locals)?;
            }
        } else {
            at.check(decl.row_locals.is_empty(), "row locals without a query")?;
        }
        if let Some(trigger) = decl.trigger {
            match trigger {
                Trigger::Event(id, local) => {
                    self.event(at, id)?;
                    let local = at.get(&hir.locals, local.index())?;
                    at.check(
                        matches!(local.origin, Origin::Event(event) if event == id),
                        "wrong event binding",
                    )?;
                }
                Trigger::State { state, variant, .. } => self.variant(at, state, variant)?,
            }
        }
        at.check(
            match kind {
                DeclarationKind::Function => decl.result.is_some() && decl.root.is_some(),
                DeclarationKind::Global { .. } => {
                    decl.value.is_some() && decl.initial_value.is_some()
                }
                DeclarationKind::Derive => decl.value.is_some(),
                DeclarationKind::System => decl.root.is_some() && decl.trigger.is_none(),
                DeclarationKind::Handler => decl.root.is_some() && decl.trigger.is_some(),
                DeclarationKind::Query | DeclarationKind::Projection => decl.query.is_some(),
                _ => true,
            },
            "missing declaration payload",
        )
    }

    pub(super) fn work(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(
                self.kind(at, id)?,
                DeclarationKind::System | DeclarationKind::Handler
            ),
            "expected scheduled work",
        )
    }

    fn work_or_phase(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(
                self.kind(at, id)?,
                DeclarationKind::Phase | DeclarationKind::System | DeclarationKind::Handler
            ),
            "invalid order target",
        )
    }

    pub(super) fn event(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(self.kind(at, id)?, DeclarationKind::Event),
            "expected event",
        )
    }

    pub(super) fn entity(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(self.kind(at, id)?, DeclarationKind::Entity),
            "expected static entity",
        )
    }

    pub(super) fn prefab(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(self.kind(at, id)?, DeclarationKind::Prefab),
            "expected prefab",
        )
    }

    fn component(&self, at: Row, id: DeclId, projection: bool) -> Result {
        let kind = self.kind(at, id)?;
        at.check(
            matches!(kind, DeclarationKind::Component | DeclarationKind::Tag)
                || projection && matches!(kind, DeclarationKind::Projection),
            "expected component or tag",
        )
    }

    fn relation(&self, at: Row, id: DeclId) -> Result {
        at.check(
            matches!(self.kind(at, id)?, DeclarationKind::Relation { .. }),
            "expected relation",
        )
    }

    pub(super) fn key(&self, at: Row, key: Key, projection: bool) -> Result<DeclId> {
        match key {
            Key::Component(id) => {
                self.component(at, id, projection)?;
                Ok(id)
            }
            Key::Pair { relation, target } => {
                self.relation(at, relation)?;
                self.value_type(at, target, Type::Entity)?;
                Ok(relation)
            }
        }
    }

    fn entry_shape(&self, at: Row, id: DeclId, has_value: bool) -> Result {
        let has_data = match self.kind(at, id)? {
            DeclarationKind::Component => true,
            DeclarationKind::Relation { .. } => {
                !self.hir.declarations[id.index()].fields.is_empty()
            }
            _ => false,
        };
        at.check(has_data == has_value, "entry data does not match its key")
    }

    pub(super) fn entry(&self, at: Row, entry: Entry) -> Result {
        self.span(at, entry.span)?;
        let id = self.key(at, entry.key, false)?;
        self.entry_shape(at, id, entry.value.is_some())?;
        if let Some(value) = entry.value {
            self.value_type(at, value, Type::Record(id))?;
        }
        Ok(())
    }

    fn prepared(&self, at: Row, id: ConstantId, ty: Type) -> Result {
        self.constant_type(at, at.get(&self.hir.constants, id.index())?, ty)
    }

    pub(super) fn constant_type(&self, at: Row, constant: &Constant, ty: Type) -> Result {
        let valid = match (constant, ty) {
            (Constant::EmptyBuffer, Type::Buffer(_))
            | (Constant::Unit, Type::Unit)
            | (Constant::Bool(_), Type::Bool)
            | (Constant::F32(_), Type::Float { bits: 32 })
            | (Constant::F64(_), Type::Float { bits: 64 })
            | (Constant::Simd4(_), Type::Simd { lanes: 4 })
            | (Constant::Simd8(_), Type::Simd { lanes: 8 })
            | (Constant::Duration(_), Type::Duration)
            | (Constant::String(_), Type::String) => true,
            (
                Constant::Int(value),
                Type::Int {
                    signed,
                    bits: bits @ (8 | 16 | 32 | 64),
                },
            ) => {
                let (min, max) = integer_bounds(signed, bits);
                (min..=max).contains(value)
            }
            (Constant::Entity(id), Type::Entity) => {
                self.entity(at, *id)?;
                true
            }
            // The handle of no entity, until a search finds one.
            (Constant::Int(0), Type::Entity) => true,
            (Constant::Int(value), Type::AudioClip) => {
                usize::try_from(*value).is_ok_and(|index| index < self.hir.audio_clips.len())
            }
            (Constant::Int(value), Type::AvatarModel) => {
                usize::try_from(*value).is_ok_and(|index| index < self.hir.avatar_models.len())
            }
            (Constant::Int(value), Type::AnimationClip) => {
                usize::try_from(*value).is_ok_and(|index| index < self.hir.animation_clips.len())
            }
            (Constant::Int(value), Type::MeshFile) => {
                usize::try_from(*value).is_ok_and(|index| index < self.hir.mesh_files.len())
            }
            (Constant::Int(value), Type::Texture) => {
                usize::try_from(*value).is_ok_and(|index| index < self.hir.textures.len())
            }
            (Constant::Int(value), Type::Enum(_)) => self
                .hir
                .integer_range(ty)
                .is_some_and(|(min, max)| (min..=max).contains(value)),
            (Constant::Record { owner, .. }, Type::Record(id)) => *owner == id,
            (Constant::Array { ty, .. }, Type::Array(id)) => *ty == id,
            _ => false,
        };
        at.check(valid, "constant does not match its type")
    }

    fn queries(&self) -> Result {
        let hir = self.hir;
        for (index, term) in hir.terms.iter().enumerate() {
            let at = row("terms", index, term.span);
            self.span(at, term.span)?;
            match term.selector {
                Match::Source => {}
                Match::Component(id) => self.component(at, id, true)?,
                Match::Pair {
                    relation, target, ..
                } => {
                    self.relation(at, relation)?;
                    if let Some(id) = target {
                        self.entity(at, id)?;
                    }
                }
            }
        }
        for (index, binding) in hir.bindings.iter().enumerate() {
            let at = row("bindings", index, binding.span);
            self.span(at, binding.span)?;
            self.ty(at, binding.ty)?;
            let term = at.get(&hir.terms, binding.term as usize)?;
            let ty = match (binding.kind, term.selector) {
                (BindingKind::Source, Match::Source)
                | (BindingKind::Target, Match::Pair { target: None, .. }) => Type::Entity,
                (BindingKind::Data, Match::Component(id) | Match::Pair { relation: id, .. }) => {
                    Type::Record(id)
                }
                _ => return Err(at.error("binding kind does not match the selector")),
            };
            at.check(
                binding.ty == ty
                    && term.filter != Filter::Excluded
                    && matches!(binding.place, Place::Optional { .. })
                        == (term.filter == Filter::Optional),
                "binding does not match the term",
            )?;
        }
        for (index, query) in hir.queries.iter().enumerate() {
            let at = row("queries", index, None);
            let terms = at.slice(&hir.terms, &query.terms)?;
            let bindings = at.slice(&hir.bindings, &query.bindings)?;
            at.check(
                bindings
                    .iter()
                    .all(|binding| query.terms.contains(&binding.term)),
                "binding outside query terms",
            )?;
            at.check(
                query.changed == terms.iter().any(|term| term.filter == Filter::Changed),
                "incorrect changed flag",
            )?;
        }
        Ok(())
    }

    pub(super) fn query_locals(&self, at: Row, query: QueryId, range: &Range<u32>) -> Result {
        let hir = self.hir;
        let query_desc = at.get(&hir.queries, query.index())?;
        let locals = at.slice(&hir.local_lists, range)?;
        at.check(
            locals.len() == query_desc.bindings.len(),
            "query arity mismatch",
        )?;
        for (&local, binding) in locals.iter().zip(query_desc.bindings.clone()) {
            let local = at.get(&hir.locals, local.index())?;
            at.check(
                matches!(local.origin, Origin::Query(id, index) if id == query && index == binding),
                "row local does not match query binding",
            )?;
        }
        Ok(())
    }
}
