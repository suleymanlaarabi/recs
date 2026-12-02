//! Reference row subscriptions keyed by complete query matches.
use super::{Address, Machine, Reads, Result, Root, Value, equal};
use crate::ir::{LocalId, Operation, QueryId, Site, ValueId};
use crate::native::oracle::{Binding, Frame, world::Row};
use crate::syntax::ast::DeclId;
use std::collections::HashMap;
use std::ops::Range;

struct RowGroup {
    consumer: DeclId,
    query: QueryId,
    condition: ValueId,
    operands: Range<u32>,
    rows: HashMap<Row, Observation>,
}

struct Observation {
    values: Vec<Option<Value>>,
    reads: Reads,
    pending: bool,
}

#[derive(Default)]
pub(super) struct RowReactions {
    groups: Vec<RowGroup>,
}

impl RowReactions {
    pub(super) fn reads<'a>(
        &'a self,
        consumer: DeclId,
        row: Option<&'a Row>,
    ) -> impl Iterator<Item = &'a Reads> {
        self.groups
            .iter()
            .filter(move |group| group.consumer == consumer)
            .filter_map(move |group| group.rows.get(row?).map(|scope| &scope.reads))
    }

    pub fn add(
        &mut self,
        consumer: DeclId,
        query: QueryId,
        condition: ValueId,
        operands: Range<u32>,
    ) {
        self.groups.push(RowGroup {
            consumer,
            query,
            condition,
            operands,
            rows: HashMap::new(),
        });
    }
}

impl super::Reactions {
    pub(in crate::native::oracle) fn touch_structure(&mut self, root: Root) {
        self.writes.push(Address {
            root,
            fields: Vec::new(),
        });
    }
}

impl Machine<'_> {
    pub(super) fn pending_row(&self, condition: ValueId) -> bool {
        let Some(row) = self.frames.last().and_then(|frame| frame.row.as_ref()) else {
            return false;
        };
        self.host
            .reactions
            .rows
            .groups
            .iter()
            .find(|group| group.condition == condition)
            .and_then(|group| group.rows.get(row))
            .is_some_and(|scope| scope.pending)
    }

    pub(in crate::native::oracle) fn acknowledge_row(&mut self, consumer: DeclId) {
        let Some(row) = self.frames.last().and_then(|frame| frame.row.as_ref()) else {
            return;
        };
        for group in &mut self.host.reactions.rows.groups {
            if group.consumer == consumer
                && let Some(scope) = group.rows.get_mut(row)
            {
                scope.pending = false;
            }
        }
    }

    pub(super) fn update_row_reactions(&mut self) -> Result<()> {
        let mut groups = std::mem::take(&mut self.host.reactions.rows.groups);
        for group in &mut groups {
            let mut previous = std::mem::take(&mut group.rows);
            for row in self.matching(group.query) {
                self.host.reactions.capturing = Some(Reads::default());
                let result = self.observe_row(group, row.clone());
                let reads = self.host.reactions.capturing.take().unwrap();
                let (values, written) = result?;
                let pending = previous.remove(&row).is_none_or(|old| {
                    old.pending
                        || written
                        || old.values.iter().zip(&values).any(|(before, after)| {
                            match (before, after) {
                                (Some(before), Some(after)) => !equal(before, after),
                                (None, None) => false,
                                _ => true,
                            }
                        })
                });
                group.rows.insert(
                    row,
                    Observation {
                        values,
                        reads,
                        pending,
                    },
                );
            }
        }
        self.host.reactions.rows.groups = groups;
        Ok(())
    }

    fn observe_row(&mut self, group: &RowGroup, row: Row) -> Result<(Vec<Option<Value>>, bool)> {
        let locals = self.hir.declarations[group.consumer.index()]
            .row_locals
            .clone();
        self.frames.push(Frame::default());
        let result =
            self.bind_row(Site::Value(group.condition), group.query, locals, row)
                .and_then(|()| {
                    let mut values = Vec::with_capacity(group.operands.len());
                    let mut written = false;
                    for operand in group.operands.clone() {
                        let id = self.hir.operands[operand as usize];
                        if self.source_local(id).is_some_and(|local| {
                            matches!(self.frame().locals[&local], Binding::Absent)
                        }) {
                            values.push(None);
                            continue;
                        }
                        let address = self.address(id);
                        written |= self
                            .host
                            .reactions
                            .writes
                            .iter()
                            .any(|write| write.overlaps(&address));
                        values.push(Some(self.value(id)?));
                    }
                    Ok((values, written))
                });
        self.frames.pop();
        result
    }

    fn source_local(&self, mut id: ValueId) -> Option<LocalId> {
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Field(base, _) => id = base,
                Operation::Local(local) => return Some(local),
                _ => return None,
            }
        }
    }
}
