use crate::ir::{DeclarationKind, Hir, Type};
use crate::syntax::ast::DeclId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Layout {
    pub size: u64,
    pub align: u64,
    pub owned: bool,
}

impl Layout {
    fn plain(size: u64) -> Self {
        Self {
            size,
            align: size,
            owned: false,
        }
    }

    pub fn of(ty: Type, records: &[Option<Self>]) -> Self {
        match ty {
            Type::Unit | Type::Bool => Self::plain(1),
            Type::Duration | Type::Entity => Self::plain(8),
            Type::Int { bits, .. } | Type::Float { bits } => Self::plain(u64::from(bits) / 8),
            Type::String => Self {
                size: 24,
                align: 8,
                owned: true,
            },
            Type::Record(id) => records[id.index()].expect("laid out record"),
            Type::Error => unreachable!("verified type"),
        }
    }
}

#[derive(Debug)]
pub(super) enum Error {
    Cycle,
    TooLarge(DeclId),
    WorldTooLarge(DeclId),
}

#[derive(Default)]
pub(super) struct Layouts {
    pub records: Vec<Option<Layout>>,
    pub offsets: Vec<u64>,
    /// Dependencies precede records that embed them.
    pub order: Vec<DeclId>,
}

impl Layouts {
    pub fn compute(hir: &Hir) -> Result<Self, Error> {
        let mut result = Self {
            records: vec![None; hir.declarations.len()],
            offsets: vec![0; hir.fields.len()],
            order: Vec::new(),
        };
        let mut active = vec![false; hir.declarations.len()];
        let mut stack = Vec::new();
        for (index, info) in hir.declaration_info.iter().enumerate() {
            if !matches!(
                info.kind,
                DeclarationKind::Component
                    | DeclarationKind::Relation { .. }
                    | DeclarationKind::Event
                    | DeclarationKind::Projection
            ) || result.records[index].is_some()
            {
                continue;
            }
            stack.push((
                DeclId::from_index(index),
                hir.declarations[index].fields.clone(),
            ));
            active[index] = true;
            while let Some((id, pending)) = stack.last_mut() {
                if let Some(field) = pending.next() {
                    if let Type::Record(dep) = hir.fields[field as usize].ty
                        && result.records[dep.index()].is_none()
                    {
                        if std::mem::replace(&mut active[dep.index()], true) {
                            return Err(Error::Cycle);
                        }
                        stack.push((dep, hir.declarations[dep.index()].fields.clone()));
                    }
                    continue;
                }
                let id = *id;
                stack.pop();
                let mut layout = Layout {
                    size: 0,
                    align: 1,
                    owned: false,
                };
                for field in hir.declarations[id.index()].fields.clone() {
                    let index = field as usize;
                    let member = result.get(hir.fields[index].ty);
                    let offset = align_up(layout.size, member.align).ok_or(Error::TooLarge(id))?;
                    result.offsets[index] = offset;
                    layout.size = offset.checked_add(member.size).ok_or(Error::TooLarge(id))?;
                    layout.align = layout.align.max(member.align);
                    layout.owned |= member.owned;
                }
                layout.size =
                    align_up(layout.size.max(1), layout.align).ok_or(Error::TooLarge(id))?;
                result.records[id.index()] = Some(layout);
                result.order.push(id);
            }
        }
        Ok(result)
    }

    pub fn get(&self, ty: Type) -> Layout {
        Layout::of(ty, &self.records)
    }
}

pub(super) fn align_up(size: u64, align: u64) -> Option<u64> {
    size.checked_add(align - 1)
        .map(|end| end & !(align - 1))
        .filter(|&end| end <= i64::MAX as u64)
}
