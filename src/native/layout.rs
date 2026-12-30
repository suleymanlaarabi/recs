//! Size and alignment of the types of the target.
use crate::ir::{ArrayType, DeclarationKind, Hir, Type};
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

    pub fn of(ty: Type, records: &[Option<Self>], arrays: &[ArrayType]) -> Self {
        match ty {
            Type::Array(id) => {
                let array = arrays[id.index()];
                let element = Self::of(array.element, records, arrays);
                Self {
                    size: element.size.saturating_mul(u64::from(array.length)),
                    align: element.align,
                    owned: false,
                }
            }
            Type::Buffer(_) => Self {
                size: 16,
                align: 8,
                owned: true,
            },
            Type::Unit | Type::Bool | Type::Enum(_) => Self::plain(1),
            Type::AudioClip
            | Type::AvatarModel
            | Type::AnimationClip
            | Type::MeshFile
            | Type::Texture => Self::plain(4),
            Type::Duration | Type::Entity => Self::plain(8),
            Type::Int { bits, .. } | Type::Float { bits } => Self::plain(u64::from(bits) / 8),
            Type::Simd { lanes } => Self::plain(u64::from(lanes) * 4),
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
    pub arrays: Vec<ArrayType>,
}

impl Layouts {
    pub fn compute(hir: &Hir) -> Result<Self, Error> {
        let mut result = Self {
            records: vec![None; hir.declarations.len()],
            offsets: vec![0; hir.fields.len()],
            order: Vec::new(),
            arrays: hir.arrays.clone(),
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
                    let mut ty = hir.fields[field as usize].ty;
                    while let Type::Array(id) = ty {
                        ty = hir.arrays[id.index()].element;
                    }
                    if let Type::Record(dep) = ty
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
                    if member.size == u64::MAX {
                        return Err(Error::TooLarge(id));
                    }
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
        Layout::of(ty, &self.records, &self.arrays)
    }
}

pub(super) fn align_up(size: u64, align: u64) -> Option<u64> {
    size.checked_add(align - 1)
        .map(|end| end & !(align - 1))
        .filter(|&end| end <= i64::MAX as u64)
}
