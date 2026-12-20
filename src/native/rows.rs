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
    patches: Vec<(u32, Range<u32>)>,
    patch_offsets: Vec<usize>,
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
            patch_offsets: vec![0],
        };
        let mut varying = set.varying.iter().peekable();
        let mut edits = Vec::new();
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
                let mut fields = Scalars {
                    input,
                    copy: 0,
                    ranges: &set.ranges,
                    field: 0,
                };
                let values =
                    batch.column(hir, value, Type::Record(owner), &mut fields, &mut edits)?;
                if !values.is_empty() {
                    batch.patches.push((entry, values));
                }
            }
            batch.patch_offsets.push(batch.patches.len());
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

    // Visit each field once. A changed field gets a contiguous interval of
    // constants in copy order. An empty interval reuses the template field.
    fn column(
        &self,
        hir: &mut Hir,
        id: ConstantId,
        ty: Type,
        fields: &mut Scalars<'_>,
        edits: &mut Vec<(usize, u32)>,
    ) -> Option<Range<u32>> {
        let copies = self.count - 1;
        let interval = |start: usize| {
            Some(u32::try_from(start).ok()?..u32::try_from(start.checked_add(copies)?).ok()?)
        };
        match hir.constants[id.index()] {
            Constant::Entity(target) => {
                if !self.templates.contains(&target.index()) {
                    return Some(0..0);
                }
                let output = interval(hir.constants.len())?;
                let base = self.remap(target, 1).index();
                hir.constants.extend(
                    (0..copies).map(|i| {
                        Constant::Entity(DeclId::from_index(base + i * self.retained.len()))
                    }),
                );
                Some(output)
            }
            Constant::Record {
                fields: ref range, ..
            }
            | Constant::Array {
                items: ref range, ..
            } => {
                let range = range.clone();
                let mark = edits.len();
                for (offset, field) in range.clone().enumerate() {
                    let child = hir.constant_fields[field as usize];
                    let ty = match hir.constants[id.index()] {
                        Constant::Record { owner, .. } => {
                            hir.fields
                                [hir.declarations[owner.index()].fields.start as usize + offset]
                                .ty
                        }
                        Constant::Array { ty, .. } => hir.arrays[ty.index()].element,
                        _ => unreachable!(),
                    };
                    let values = self.column(hir, child, ty, fields, edits)?;
                    if !values.is_empty() {
                        edits.push((offset, values.start));
                    }
                }
                if mark == edits.len() {
                    return Some(0..0);
                }
                let output = interval(hir.constants.len())?;
                let start = hir.constant_fields.len();
                let size = copies.checked_mul(range.len())?;
                u32::try_from(start.checked_add(size)?).ok()?;
                hir.constant_fields.reserve(size);
                hir.constants.reserve(copies);
                for i in 0..copies {
                    let at = hir.constant_fields.len();
                    hir.constant_fields
                        .extend_from_within(range.start as usize..range.end as usize);
                    for &(offset, base) in &edits[mark..] {
                        hir.constant_fields[at + offset] = ConstantId(base + i as u32);
                    }
                    let fields = at as u32..hir.constant_fields.len() as u32;
                    hir.constants.push(match hir.constants[id.index()] {
                        Constant::Record { owner, .. } => Constant::Record { owner, fields },
                        Constant::Array { ty, .. } => Constant::Array { ty, items: fields },
                        _ => unreachable!(),
                    });
                }
                edits.truncate(mark);
                Some(output)
            }
            _ => {
                let Some(input) = fields.input else {
                    return Some(0..0);
                };
                let index = fields.field;
                fields.field += 1;
                if let Some(expr) = input.expressions.get(index) {
                    if matches!(expr.expression, SceneExpr::Constant(_)) {
                        return Some(0..0);
                    }
                } else {
                    let values = input.columns.get(index)?;
                    if values.len() != self.count {
                        return None;
                    }
                    if values.iter().all(|&bits| bits == values[0]) {
                        return Some(0..0);
                    }
                }
                let output = interval(hir.constants.len())?;
                hir.constants.reserve(copies);
                for copy in 1..self.count {
                    fields.copy = copy;
                    hir.constants.push(fields.scalar(index, ty)?);
                }
                Some(output)
            }
        }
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
    fn scalar(&self, index: usize, ty: Type) -> Option<Constant> {
        let input = self.input?;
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
    pub fn copies(&self) -> usize {
        self.batch.map_or(1, |batch| batch.count)
    }

    pub fn patches(&self) -> impl Iterator<Item = (u32, ConstantId)> + '_ {
        let changes = self.batch.map_or(&[][..], |batch| {
            let rank = batch.ranks[self.template.index() - batch.templates.start].unwrap();
            &batch.patches[batch.patch_offsets[rank]..batch.patch_offsets[rank + 1]]
        });
        changes
            .iter()
            .map(|(entry, values)| (*entry, ConstantId(values.start + (self.copy - 1) as u32)))
    }

    pub fn entry(&self, hir: &Hir, index: u32) -> InitialEntry {
        let mut entry = hir.initial_entries[index as usize];
        if let Some(batch) = self.batch {
            if let StaticKey::Pair(_, target) = &mut entry.key {
                *target = batch.remap(*target, self.copy);
            }
            if let Ok(i) = batch.patches.binary_search_by_key(&index, |p| p.0) {
                entry.value = Some(ConstantId(
                    batch.patches[i].1.start + (self.copy - 1) as u32,
                ));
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
                || b.patch_offsets.len() != b.retained.len() + 1
                || b.patch_offsets.first() != Some(&0)
                || b.patch_offsets.last() != Some(&b.patches.len())
                || !b.patch_offsets.is_sorted()
                || b.retained.iter().enumerate().any(|(rank, &i)| {
                    let entries = self.hir.declarations[i].initial_entries.clone();
                    b.patches[b.patch_offsets[rank]..b.patch_offsets[rank + 1]]
                        .iter()
                        .any(|(entry, _)| !entries.contains(entry))
                })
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
                || b.patches.iter().any(|(_, values)| {
                    values.len() != b.count - 1 || values.end as usize > self.hir.constants.len()
                })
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
