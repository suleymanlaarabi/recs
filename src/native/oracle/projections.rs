//! Reference projection membership and field reads.
use super::{Address, Fault, Frame, Machine, Result, Root, Value, host::equal, member};
use crate::ir::{DeclarationKind, FieldId, Hir, Match, Site};
use crate::native::oracle::world::{Handle, Row};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{HashMap, HashSet};

pub(super) struct Projections {
    order: Vec<DeclId>,
    rows: HashMap<(Handle, DeclId), Row>,
    evaluating: HashSet<(Handle, FieldId)>,
    versioned: HashSet<DeclId>,
    published: HashMap<(Handle, DeclId), Value>,
}

impl Projections {
    pub fn new(hir: &Hir) -> Self {
        let mut unresolved: Vec<_> = hir
            .declaration_info
            .iter()
            .enumerate()
            .filter(|(_, info)| matches!(info.kind, DeclarationKind::Projection))
            .map(|(index, _)| DeclId::from_index(index))
            .collect();
        let mut available = HashSet::new();
        let mut order = Vec::new();
        while !unresolved.is_empty() {
            let previous = unresolved.len();
            unresolved.retain(|&id| {
                let query = hir.declarations[id.index()].query.unwrap();
                for index in hir.queries[query.index()].terms.clone() {
                    let term = hir.terms[index as usize];
                    if term.filter != Filter::Optional
                        && let Match::Component(source) = term.selector
                        && matches!(
                            hir.declaration_info[source.index()].kind,
                            DeclarationKind::Projection
                        )
                        && !available.contains(&source)
                    {
                        return true;
                    }
                }
                order.push(id);
                available.insert(id);
                false
            });
            assert_ne!(
                previous,
                unresolved.len(),
                "verified projection membership cycle"
            );
        }
        Self {
            order,
            rows: HashMap::new(),
            evaluating: HashSet::new(),
            versioned: hir
                .analysis
                .changed_consumers
                .iter()
                .flat_map(|&(_, query)| {
                    hir.queries[query.index()]
                        .terms
                        .clone()
                        .filter_map(|index| {
                            let term = hir.terms[index as usize];
                            if term.filter == Filter::Changed
                                && let Match::Component(id) = term.selector
                                && matches!(
                                    hir.declaration_info[id.index()].kind,
                                    DeclarationKind::Projection
                                )
                            {
                                return Some(id);
                            }
                            None
                        })
                })
                .collect(),
            published: HashMap::new(),
        }
    }

    pub fn contains(&self, entity: Handle, projection: DeclId) -> bool {
        self.rows.contains_key(&(entity, projection))
    }
}

impl Machine<'_> {
    pub(super) fn publish_projection_changes(&mut self) -> Result<()> {
        if self.projections.versioned.is_empty() {
            return Ok(());
        }
        let mut keys: Vec<_> = self
            .projections
            .rows
            .keys()
            .copied()
            .filter(|&(_, id)| self.projections.versioned.contains(&id))
            .collect();
        keys.sort_unstable_by_key(|&(entity, id)| (id.index(), entity));
        let mut previous = std::mem::take(&mut self.projections.published);
        for (entity, id) in keys {
            let root = Root::Data(entity, id);
            let value = self.read_value(&Address {
                root,
                fields: Vec::new(),
            })?;
            if previous
                .remove(&(entity, id))
                .is_none_or(|old| !equal(&old, &value))
            {
                self.host.touch(root);
            }
            self.projections.published.insert((entity, id), value);
        }
        for (entity, id) in previous.into_keys() {
            self.host.remove(Root::Data(entity, id));
        }
        Ok(())
    }

    pub(super) fn refresh_projection_membership(&mut self) {
        self.projections.rows.clear();
        for &id in &self.projections.order {
            let query = self.hir.declarations[id.index()].query.unwrap();
            for row in self.matching(query) {
                assert!(
                    self.projections
                        .rows
                        .insert((row.source, id), row)
                        .is_none()
                );
            }
        }
    }

    pub(super) fn read_value(&mut self, address: &Address) -> Result<Value> {
        let Root::Data(entity, id) = address.root else {
            return Ok(self.read(address).clone());
        };
        if !matches!(
            self.hir.declaration_info[id.index()].kind,
            DeclarationKind::Projection
        ) {
            return Ok(self.read(address).clone());
        }
        let Some((&first, rest)) = address.fields.split_first() else {
            let fields = self.hir.declarations[id.index()]
                .fields
                .clone()
                .map(|field| self.project_field(entity, FieldId(field)))
                .collect::<Result<_>>()?;
            return Ok(Value::Record(id, fields));
        };
        let mut value = self.project_field(entity, first)?;
        for &field in rest {
            let Value::Record(owner, mut fields) = value else {
                unreachable!()
            };
            value = fields.swap_remove(member(self.hir, owner, field));
        }
        Ok(value)
    }

    fn project_field(&mut self, entity: Handle, field: FieldId) -> Result<Value> {
        let descriptor = &self.hir.fields[field.index()];
        if !self.projections.evaluating.insert((entity, field)) {
            return Err(Fault {
                code: "R015",
                span: descriptor.span,
            });
        }
        let projection = &self.hir.declarations[descriptor.owner.index()];
        let expression = descriptor.projection_value.unwrap();
        let row = self.projections.rows[&(entity, descriptor.owner)].clone();
        self.frames.push(Frame::default());
        let result = self
            .bind_row(
                Site::Value(expression),
                projection.query.unwrap(),
                projection.row_locals.clone(),
                row,
            )
            .and_then(|()| self.value(expression));
        self.frames.pop();
        self.projections.evaluating.remove(&(entity, field));
        result
    }
}
