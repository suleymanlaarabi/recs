//! Compare observed values directly at each publication.
mod rows;
use super::{Fault, Machine, Result, Root, Value};
use crate::ir::{AccessRoot, Constant, DeclarationKind, Hir, Operation, ValueId};
use crate::native::oracle::{
    Address, member,
    world::{Handle, Row},
};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::{HashMap, HashSet};

struct Group {
    consumer: DeclId,
    condition: ValueId,
    sources: Vec<Address>,
}

#[derive(Default)]
pub(in crate::native::oracle) struct Reads {
    values: Vec<Address>,
    membership: Vec<Root>,
    states: Vec<(DeclId, u32)>,
}

#[derive(Default)]
pub(super) struct Reactions {
    groups: Vec<Group>,
    pending: HashSet<ValueId>,
    observed: Vec<DeclId>,
    published: HashMap<DeclId, Value>,
    writes: Vec<Address>,
    calculating: HashSet<DeclId>,
    derived_reads: HashMap<DeclId, Reads>,
    pub(super) capturing: Option<Reads>,
    rows: rows::RowReactions,
}

impl Reactions {
    pub fn new(hir: &Hir) -> Self {
        let mut result = Self::default();
        let subscriptions: HashMap<_, _> = hir
            .analysis
            .subscriptions
            .iter()
            .map(|subscription| (subscription.site, subscription))
            .collect();
        for (index, value) in hir.values.iter().enumerate() {
            let Operation::Changed(ref args) = value.operation else {
                continue;
            };
            let condition = ValueId(index as u32);
            let Some(first) = subscriptions.get(&hir.operands[args.start as usize]) else {
                continue;
            };
            if let Some(query) = hir.declarations[first.consumer.index()].query {
                result
                    .rows
                    .add(first.consumer, query, condition, args.clone());
                continue;
            }
            let mut sources = Vec::new();
            for i in args.clone() {
                let path =
                    &hir.analysis.accesses[subscriptions[&hir.operands[i as usize]].access.index()];
                if let AccessRoot::Global(id) = path.root {
                    if matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Derive
                    ) {
                        result.observed.push(id);
                    }
                    sources.push(Address {
                        root: Root::Global(id),
                        fields: path.fields.to_vec(),
                    });
                }
            }
            if !sources.is_empty() {
                result.groups.push(Group {
                    consumer: first.consumer,
                    condition,
                    sources,
                });
                result.pending.insert(condition);
            }
        }
        result.observed.sort_unstable_by_key(|id| id.index());
        result.observed.dedup();
        result
    }

    pub fn eligible(&self, id: DeclId) -> bool {
        let mut reactive = false;
        for group in self.groups.iter().filter(|group| group.consumer == id) {
            reactive = true;
            if self.pending.contains(&group.condition) {
                return true;
            }
        }
        !reactive
    }

    pub fn acknowledge(&mut self, id: DeclId) {
        for group in &self.groups {
            if group.consumer == id {
                self.pending.remove(&group.condition);
            }
        }
    }
}

impl Machine<'_> {
    pub(in crate::native::oracle) fn pending_reaction(&self, id: ValueId) -> bool {
        self.host.reactions.pending.contains(&id) || self.pending_row(id)
    }

    pub(super) fn initialize_reactions(&mut self) -> Result<()> {
        self.host.reactions.published = self.observed_values()?;
        self.update_row_reactions()
    }

    fn observed_values(&mut self) -> Result<HashMap<DeclId, Value>> {
        let mut values = HashMap::new();
        for id in self.host.reactions.observed.clone() {
            self.host.reactions.capturing = Some(Reads::default());
            let value = self.derived(id);
            let reads = self.host.reactions.capturing.take().unwrap();
            self.host.reactions.derived_reads.insert(id, reads);
            values.insert(id, value?);
        }
        Ok(values)
    }

    pub(super) fn notify(&mut self) -> Result<()> {
        self.update_row_reactions()?;
        let next = self.observed_values()?;
        let reactions = &mut self.host.reactions;
        for group in &reactions.groups {
            if group.sources.iter().any(|source| {
                let Root::Global(id) = source.root else {
                    unreachable!()
                };
                if let Some(next) = next.get(&id) {
                    let previous = &reactions.published[&id];
                    !equal(
                        field_value(self.hir, next, source),
                        field_value(self.hir, previous, source),
                    )
                } else {
                    reactions.writes.iter().any(|write| write.overlaps(source))
                }
            }) {
                reactions.pending.insert(group.condition);
            }
        }
        reactions.writes.clear();
        reactions.published = next;
        Ok(())
    }

    pub(in crate::native::oracle) fn derived(&mut self, id: DeclId) -> Result<Value> {
        if !self.host.reactions.calculating.insert(id) {
            return Err(Fault {
                code: "R015",
                span: self.hir.declaration_info[id.index()].span,
            });
        }
        let result = self.standalone(self.hir.declarations[id.index()].value.unwrap());
        self.host.reactions.calculating.remove(&id);
        result
    }

    pub(in crate::native::oracle) fn capture_read(&mut self, address: &Address) {
        if let Some(reads) = &mut self.host.reactions.capturing
            && !matches!(address.root, Root::Local(..))
        {
            reads.values.push(address.clone());
        }
    }

    pub(in crate::native::oracle) fn capture_state(&mut self, machine: DeclId, variant: u32) {
        if let Some(reads) = &mut self.host.reactions.capturing {
            reads.states.push((machine, variant));
        }
    }

    pub(in crate::native::oracle) fn capture_presence(&mut self, root: Root) {
        if let Some(reads) = &mut self.host.reactions.capturing {
            reads.membership.push(root);
        }
    }

    pub(in crate::native::oracle) fn record_write(
        &mut self,
        address: &Address,
        span: Span,
    ) -> Result<()> {
        if let Some(consumer) = self.feedback_consumer()
            && (self
                .host
                .reactions
                .groups
                .iter()
                .filter(|group| group.consumer == consumer)
                .flat_map(|group| &group.sources)
                .any(|source| address.overlaps(source))
                || self
                    .feedback_reads(consumer, self.feedback_row())
                    .any(|reads| reads.values.iter().any(|source| address.overlaps(source))))
        {
            return Err(Fault { code: "R013", span });
        }
        if matches!(address.root, Root::Data(..) | Root::Pair(_)) {
            self.host.touch(address.root);
        }
        if !matches!(address.root, Root::Local(..)) {
            self.host.reactions.writes.push(address.clone());
        }
        Ok(())
    }

    fn feedback_consumer(&self) -> Option<DeclId> {
        self.host
            .reacting
            .filter(|consumer| self.hir.analysis.dynamic_feedback.contains(consumer))
    }

    pub(in crate::native::oracle) fn feedback_row(&self) -> Option<&Row> {
        self.frames
            .iter()
            .rev()
            .find_map(|frame| frame.row.as_ref())
    }

    fn feedback_reads<'a>(
        &'a self,
        consumer: DeclId,
        row: Option<&'a Row>,
    ) -> impl Iterator<Item = &'a Reads> {
        let globals = self
            .host
            .reactions
            .groups
            .iter()
            .filter(move |group| group.consumer == consumer)
            .flat_map(|group| &group.sources)
            .filter_map(|source| {
                let Root::Global(id) = source.root else {
                    unreachable!()
                };
                self.host.reactions.derived_reads.get(&id)
            });
        globals.chain(self.host.reactions.rows.reads(consumer, row))
    }

    pub(super) fn check_state_feedback(&self, request: &super::Request) -> Result<()> {
        if let Some(consumer) = self.feedback_consumer()
            && self
                .feedback_reads(consumer, request.row.as_ref())
                .any(|reads| {
                    reads.states.iter().any(|&(machine, variant)| {
                        machine == request.machine
                            && (variant == request.destination
                                || variant == self.host.state(machine))
                    })
                })
        {
            return Err(Fault {
                code: "R013",
                span: request.span,
            });
        }
        Ok(())
    }

    pub(in crate::native::oracle) fn check_structural_feedback(
        &self,
        row: Option<&Row>,
        entity: Handle,
        key: Option<Root>,
        span: Span,
    ) -> Result<()> {
        if let Some(consumer) = self.feedback_consumer()
            && self.feedback_reads(consumer, row).any(|reads| {
                reads
                    .membership
                    .iter()
                    .copied()
                    .chain(reads.values.iter().map(|address| address.root))
                    .any(|source| {
                        if let Some(key) = key {
                            source == key
                        } else {
                            match source {
                                Root::Data(source, _) => source == entity,
                                Root::Pair((source, _, target)) => {
                                    source == entity || target == entity
                                }
                                _ => false,
                            }
                        }
                    })
            })
        {
            return Err(Fault { code: "R013", span });
        }
        Ok(())
    }
}

fn field_value<'a>(hir: &Hir, mut value: &'a Value, address: &Address) -> &'a Value {
    for &field in &address.fields {
        let Value::Record(owner, fields) = value else {
            unreachable!()
        };
        value = &fields[member(hir, *owner, field)];
    }
    value
}

pub(in crate::native::oracle) fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Scalar(Constant::F32(a)), Value::Scalar(Constant::F32(b))) => {
            a.to_bits() == b.to_bits()
        }
        (Value::Scalar(Constant::F64(a)), Value::Scalar(Constant::F64(b))) => {
            a.to_bits() == b.to_bits()
        }
        (Value::Record(a, left), Value::Record(b, right)) => {
            a == b
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| equal(left, right))
        }
        _ => left == right,
    }
}
