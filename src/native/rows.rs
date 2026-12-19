//! Repeated ECS rows have world IDs, but no program declarations. The first
//! copy uses the template's IDs. Subsequent copies occupy disjoint ID ranges.
use super::ecs;
use crate::ir::{
    Constant, ConstantId, DeclarationKind, Hir, InitialEntry, InstanceSet, SceneExpr, SceneFloat,
    StaticKey, Type, Varying,
};
use crate::syntax::ast::{Binary, DeclId};
use std::ops::Range;

pub(super) struct Batch {
    templates: Range<usize>,
    retained: Vec<usize>,
    ranks: Vec<Option<usize>>,
    first_copy: usize,
    count: usize,
    // Only entries with varying data or local handles need a value per copy.
    patches: Vec<(u32, Vec<ConstantId>)>,
}

impl Batch {
    pub fn prepare(hir: &mut Hir, set: &InstanceSet, first_copy: usize) -> Option<Self> {
        let templates = set.declarations.start as usize..set.declarations.end as usize;
        let retained: Vec<_> = templates
            .clone()
            .filter(|&i| matches!(hir.declaration_info[i].kind, DeclarationKind::Entity))
            .collect();
        let mut ranks = vec![None; templates.len()];
        for (rank, &i) in retained.iter().enumerate() {
            ranks[i - templates.start] = Some(rank);
        }
        let mut batch = Self {
            retained,
            ranks,
            templates,
            first_copy,
            count: set.count as usize,
            patches: Vec::new(),
        };
        let mut varying: Vec<_> = set.varying.iter().collect();
        varying.sort_unstable_by_key(|value| value.entry);
        let mut varying = varying.into_iter().peekable();
        for &index in &batch.retained {
            for entry in hir.declarations[index].initial_entries.clone() {
                let initial = hir.initial_entries[entry as usize];
                let Some(value) = initial.value else { continue };
                while varying.next_if(|v| v.entry < entry).is_some() {}
                let input = varying.next_if(|v| v.entry == entry);
                if input.is_none() && !batch.local_handle(hir, value) {
                    continue;
                }
                let (StaticKey::Component(owner) | StaticKey::Pair(owner, _)) = initial.key;
                // Some engine resources have validation or feature selection
                // dependent on their values. Keep their general evaluation.
                if input.is_some()
                    && hir.engine.as_ref().is_some_and(|e| {
                        [e.bloom, e.spot_light, e.trail, e.water, e.particles]
                            .contains(&Some(owner))
                    })
                {
                    return None;
                }
                let mut values = Vec::with_capacity(batch.count - 1);
                for copy in 1..batch.count {
                    let mut fields = Scalars {
                        input,
                        copy,
                        ranges: &set.ranges,
                        field: 0,
                    };
                    let constant = batch.constant(hir, value, Type::Record(owner), &mut fields)?;
                    values.push(constant);
                }
                batch.patches.push((entry, values));
            }
        }
        Some(batch)
    }

    fn local_handle(&self, hir: &Hir, value: ConstantId) -> bool {
        match &hir.constants[value.index()] {
            Constant::Entity(id) => self.templates.contains(&id.index()),
            Constant::Record { fields, .. } | Constant::Array { items: fields, .. } => fields
                .clone()
                .any(|i| self.local_handle(hir, hir.constant_fields[i as usize])),
            _ => false,
        }
    }

    pub(super) fn remap(&self, id: DeclId, copy: usize) -> DeclId {
        if self.templates.contains(&id.index()) {
            DeclId::from_index(
                self.first_copy
                    + (copy - 1) * self.retained.len()
                    + self.ranks[id.index() - self.templates.start].expect("retained target"),
            )
        } else {
            id
        }
    }

    fn constant(
        &self,
        hir: &mut Hir,
        id: ConstantId,
        ty: Type,
        fields: &mut Scalars<'_>,
    ) -> Option<ConstantId> {
        let value = match hir.constants[id.index()] {
            Constant::Entity(target) => Constant::Entity(self.remap(target, fields.copy)),
            Constant::Record {
                owner,
                fields: ref range,
            } => {
                let range = range.clone();
                let first = hir.declarations[owner.index()].fields.start;
                let start = hir.constant_fields.len();
                let end = start.checked_add(range.len())?;
                let output = u32::try_from(start).ok()?..u32::try_from(end).ok()?;
                hir.constant_fields
                    .extend_from_within(range.start as usize..range.end as usize);
                for i in 0..range.len() {
                    let ty = hir.fields[first as usize + i].ty;
                    let old = hir.constant_fields[start + i];
                    hir.constant_fields[start + i] = self.constant(hir, old, ty, fields)?;
                }
                Constant::Record {
                    owner,
                    fields: output,
                }
            }
            Constant::Array { ty, ref items } => {
                let range = items.start as usize..items.end as usize;
                let start = hir.constant_fields.len();
                let end = start.checked_add(range.len())?;
                let items = u32::try_from(start).ok()?..u32::try_from(end).ok()?;
                hir.constant_fields.extend_from_within(range);
                for i in start..end {
                    let old = hir.constant_fields[i];
                    hir.constant_fields[i] =
                        self.constant(hir, old, hir.arrays[ty.index()].element, fields)?;
                }
                Constant::Array { ty, items }
            }
            _ if fields.input.is_none() => return Some(id),
            _ => fields.next(ty)?,
        };
        let id = ConstantId(hir.constants.len().try_into().ok()?);
        hir.constants.push(value);
        Some(id)
    }
}

struct Scalars<'a> {
    input: Option<&'a Varying>,
    copy: usize,
    ranges: &'a [(u32, u32)],
    field: usize,
}

pub(super) fn evaluate(expr: &SceneFloat, ranges: &[(u32, u32)], copy: usize) -> f32 {
    Scalars {
        input: None,
        copy,
        ranges,
        field: 0,
    }
    .float(expr)
}

impl Scalars<'_> {
    fn next(&mut self, ty: Type) -> Option<Constant> {
        let input = self.input?;
        let index = self.field;
        self.field += 1;
        if let Some(expr) = input.expressions.get(index) {
            return Some(Constant::F32(self.float(expr)));
        }
        let bits = *input.columns.get(index)?.get(self.copy)?;
        Some(match ty {
            Type::Bool => Constant::Bool(bits != 0),
            Type::Int { signed: true, .. } => Constant::Int(bits as i64 as i128),
            Type::Int { .. } | Type::Enum(_) => Constant::Int(bits as i128),
            Type::Duration => Constant::Duration(bits),
            Type::Float { bits: 32 } => Constant::F32(f32::from_bits(bits as u32)),
            Type::Float { bits: 64 } => Constant::F64(f64::from_bits(bits)),
            _ => return None,
        })
    }

    fn float(&self, expr: &SceneFloat) -> f32 {
        match &expr.expression {
            SceneExpr::Constant(value) => *value,
            SceneExpr::Index(axis, negative) => {
                let (start, end) = self.ranges[*axis];
                let mut index = self.copy as u32;
                for &(lo, hi) in &self.ranges[axis + 1..] {
                    index /= hi - lo;
                }
                let value = start + index % (end - start);
                if *negative {
                    (-(value as i64)) as f32
                } else {
                    value as f32
                }
            }
            SceneExpr::Negate(value) => -self.float(value),
            SceneExpr::Binary(op, left, right) => {
                let (a, b) = (self.float(left), self.float(right));
                match op {
                    Binary::Add => a + b,
                    Binary::Subtract => a - b,
                    Binary::Multiply => a * b,
                    Binary::Divide => a / b,
                    _ => unreachable!("checked scene expression"),
                }
            }
        }
    }
}

pub(super) struct Row<'a> {
    pub id: DeclId,
    pub template: DeclId,
    pub entries: Range<u32>,
    pub repeat: Option<Repeat>,
    batch: Option<&'a Batch>,
    copy: usize,
}

/// Position of a row inside a retained batch: copy `copy` of batch `batch`,
/// whose copies are `period` world slots apart.
#[derive(Clone, Copy)]
pub(super) struct Repeat {
    pub batch: usize,
    pub copy: u32,
    pub period: u32,
}

impl Row<'_> {
    pub fn patches(&self) -> impl Iterator<Item = (u32, ConstantId)> + '_ {
        let changes = self.batch.map_or(&[][..], |batch| batch.patches.as_slice());
        let start = changes.partition_point(|p| p.0 < self.entries.start);
        changes[start..]
            .iter()
            .take_while(|p| p.0 < self.entries.end)
            .map(|(entry, values)| (*entry, values[self.copy - 1]))
    }

    pub fn entry(&self, hir: &Hir, index: u32) -> InitialEntry {
        let mut entry = hir.initial_entries[index as usize];
        if let Some(batch) = self.batch {
            if let StaticKey::Pair(_, target) = &mut entry.key {
                *target = batch.remap(*target, self.copy);
            }
            if let Ok(i) = batch.patches.binary_search_by_key(&index, |p| p.0) {
                entry.value = Some(batch.patches[i].1[self.copy - 1]);
            }
        }
        entry
    }
}

impl ecs::Module<'_> {
    pub fn valid_batches(&self) -> bool {
        let mut end = 0;
        let mut first = self.hir.declarations.len();
        for b in &self.batches {
            if b.templates.start < end
                || b.first_copy != first
                || b.retained.is_empty()
                || b.count == 0
                || b.ranks.len() != b.templates.len()
                || !b
                    .templates
                    .clone()
                    .filter(|&i| {
                        matches!(self.hir.declaration_info[i].kind, DeclarationKind::Entity)
                    })
                    .eq(b.retained.iter().copied())
                || b.retained
                    .iter()
                    .enumerate()
                    .any(|(rank, &i)| b.ranks[i - b.templates.start] != Some(rank))
                || b.patches
                    .iter()
                    .any(|(_, values)| values.len() != b.count - 1)
            {
                return false;
            }
            end = b.templates.end;
            let Some(next) = (b.count - 1)
                .checked_mul(b.retained.len())
                .and_then(|n| first.checked_add(n))
            else {
                return false;
            };
            first = next;
        }
        first <= u32::MAX as usize
    }

    pub fn world_slots(&self) -> usize {
        self.batches
            .last()
            .map_or(self.hir.declarations.len(), |b| {
                b.first_copy + (b.count - 1) * b.retained.len()
            })
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        let hir = self.hir;
        let mut batches = self.batches.iter().enumerate().peekable();
        let mut index = 0;
        let mut copy = 0;
        let mut rank = 0;
        std::iter::from_fn(move || {
            while index < hir.declarations.len() {
                if let Some((_, b)) = batches.peek()
                    && index == b.templates.start
                {
                    index = b.retained[0];
                }
                let template = DeclId::from_index(index);
                let (number, batch) = batches
                    .peek()
                    .copied()
                    .filter(|(_, b)| b.templates.contains(&index))
                    .unzip();
                let row = Row {
                    id: if copy == 0 {
                        template
                    } else {
                        batch.unwrap().remap(template, copy)
                    },
                    template,
                    entries: hir.declarations[index].initial_entries.clone(),
                    repeat: batch.zip(number).map(|(b, batch)| Repeat {
                        batch,
                        copy: copy as u32,
                        period: b.retained.len() as u32,
                    }),
                    batch: batch.filter(|_| copy != 0),
                    copy,
                };
                index += 1;
                if let Some(batch) = batch {
                    rank += 1;
                    if rank < batch.retained.len() {
                        index = batch.retained[rank];
                    } else {
                        rank = 0;
                        index = batch.templates.end;
                    }
                }
                if let Some(batch) = batch
                    && index == batch.templates.end
                {
                    copy += 1;
                    if copy == batch.count {
                        copy = 0;
                        batches.next();
                    } else {
                        index = batch.retained[0];
                    }
                }
                if matches!(
                    hir.declaration_info[template.index()].kind,
                    DeclarationKind::Entity
                ) {
                    return Some(row);
                }
            }
            None
        })
    }
}
