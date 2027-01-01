//! Checks what a program saves and plans its fields.
use crate::ir::{Constant, FieldId, Hir, Type};
use crate::source::{Diagnostic, Diagnostics, ImportResolver, Source};
use crate::syntax::ast::{Ast, DeclId, PersistField};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Plan {
    pub game: String,
    pub anchor: Option<crate::source::Span>,
    pub fields: Vec<PersistField>,
    /// The program steps back in its edits.
    pub steps: bool,
    pub api: BTreeMap<String, DeclId>,
    /// Each saved relation, with the function that counts its changes.
    pub relations: Vec<(usize, DeclId)>,
    pub variants: BTreeMap<usize, String>,
    pub world: Vec<WorldField>,
    pub member_names: BTreeMap<usize, String>,
    /// The field in question is a generated table, where numbers stand for
    /// entities.
    numbered: bool,
}

#[cfg(feature = "native")]
impl Plan {
    /// The type of a stored field.
    pub fn ty(&self, hir: &Hir, field: &PersistField) -> Type {
        field.path.last().map_or_else(
            || hir.declarations[field.id.index()].result.unwrap(),
            |id| hir.fields[id.index()].ty,
        )
    }

    /// The stored fields that a write to a path of a global changes.
    pub fn parts<'a>(
        &'a self,
        global: DeclId,
        path: &'a [FieldId],
    ) -> impl Iterator<Item = usize> + 'a {
        let own = move |field: &PersistField| field.id == global;
        let inside = self
            .fields
            .iter()
            .any(|field| own(field) && !field.path.is_empty() && path.starts_with(&field.path));
        self.fields
            .iter()
            .enumerate()
            .filter(move |(_, field)| {
                own(field)
                    && if inside {
                        !field.path.is_empty() && path.starts_with(&field.path)
                    } else {
                        field.path.is_empty() || field.path.starts_with(path)
                    }
            })
            .map(|(index, _)| index)
    }
}

/// Where a value stands: on its own, or in a record or an array.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Text and buffers are stored as fields of their own.
    Split,
    Whole,
    Nested,
}

fn supported(hir: &Hir, ty: Type, place: Place, plan: &mut Plan, depth: u32) -> bool {
    if depth > 64 {
        return false;
    }
    match ty {
        Type::Bool | Type::Int { .. } | Type::Float { .. } | Type::Duration => true,
        Type::String => place != Place::Nested,
        Type::Entity => plan.numbered,
        Type::Enum(id) => {
            let names = hir.declarations[id.index()]
                .variants
                .clone()
                .map(|n| hir.variant_names[n as usize].as_ref())
                .collect::<Vec<&str>>()
                .join(",");
            plan.variants.insert(id.index(), names);
            true
        }
        Type::Record(id) => {
            let members = hir.declarations[id.index()].fields.clone();
            let inner = if place == Place::Split {
                place
            } else {
                Place::Nested
            };
            !members.is_empty()
                && members
                    .into_iter()
                    .all(|i| supported(hir, hir.fields[i as usize].ty, inner, plan, depth + 1))
        }
        Type::Buffer(_) if place == Place::Nested => false,
        Type::Buffer(id) | Type::Array(id) => supported(
            hir,
            hir.arrays[id.index()].element,
            Place::Nested,
            plan,
            depth + 1,
        ),
        _ => false,
    }
}

/// Whether a record keeps something once its text and buffers are apart.
fn plain(hir: &Hir, ty: Type) -> bool {
    match ty {
        Type::String | Type::Buffer(_) => false,
        Type::Record(id) => (hir.declarations[id.index()].fields.clone())
            .any(|field| plain(hir, hir.fields[field as usize].ty)),
        _ => true,
    }
}

/// Store each text and buffer of a record as a field of its own.
fn split(hir: &Hir, field: &PersistField, ty: Type, path: &mut Vec<FieldId>, plan: &mut Plan) {
    let Type::Record(id) = ty else {
        if matches!(ty, Type::String | Type::Buffer(_)) {
            let mut part = field.clone();
            for id in path.iter() {
                let name = &plan.member_names[&id.index()];
                part.key.extend([".", name]);
                part.storage_key.extend([".", name]);
            }
            part.path.clone_from(path);
            plan.fields.push(part);
        }
        return;
    };
    for raw in hir.declarations[id.index()].fields.clone() {
        path.push(FieldId(raw));
        split(hir, field, hir.fields[raw as usize].ty, path, plan);
        path.pop();
    }
}

pub(super) fn plan(
    source: &Source<'_>,
    ast: &Ast<'_>,
    hir: &Hir,
    errors: &mut Diagnostics,
) -> Plan {
    let mut plan = Plan::default();
    let Some(anchor) = ast.persist_import else {
        return plan;
    };
    plan.anchor = Some(anchor);
    plan.steps = ast.persist_steps;
    let path = source.path_at(0);
    plan.game = match ImportResolver::new(path).game_id() {
        Ok(Some(id))
            if id.len() <= 128
                && !id.starts_with('.')
                && !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
        {
            id.to_owned()
        }
        Ok(None) => {
            let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
            let hash = path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .fold(0xcbf29ce484222325u64, |h, &b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
                });
            format!("recs-dev-{hash:016x}")
        }
        _ => {
            errors.push(Diagnostic::new(
                "E209",
                anchor,
                "invalid recs.toml or game.id",
            ));
            return plan;
        }
    };
    for (id, node) in ast.declarations() {
        if let crate::syntax::ast::Decl::Struct { fields, .. }
        | crate::syntax::ast::Decl::Relation { fields, .. } = node.kind
        {
            for (field, raw) in ast
                .fields(fields)
                .iter()
                .zip(hir.declarations[id.index()].fields.clone())
            {
                plan.member_names.insert(
                    raw as usize,
                    ast.spelling(source, field.name.symbol).unwrap().to_string(),
                );
            }
        }
    }
    plan.api = ast.persist_api.iter().cloned().collect();
    for &(name, revision) in &ast.persist_pairs {
        let relation = ast.declarations().find(|(_, node)| {
            matches!(node.kind, crate::syntax::ast::Decl::Relation { name: other, .. }
                if other.symbol == name.symbol)
        });
        if let Some((id, _)) = relation {
            plan.relations.push((id.index(), revision));
        }
    }
    for field in &ast.persist {
        let decl = &hir.declarations[field.id.index()];
        let ty = decl.result.unwrap();
        plan.numbered = ast.kept_tables.contains(&field.id);
        if (field.scope == 0 && matches!(ty, Type::Buffer(_) | Type::Array(_) | Type::Record(_)))
            || !supported(hir, ty, Place::Split, &mut plan, 0)
        {
            errors.push(Diagnostic::new(
                "E209",
                field.field.span,
                "unsupported persistent field type",
            ));
        }
        if let Some((lo, hi)) = field.range {
            let valid = match (&hir.constants[decl.initial_value.unwrap().index()], ty) {
                (Constant::F32(v), Type::Float { .. }) => (lo as f32..=hi as f32).contains(v),
                (Constant::F64(v), Type::Float { .. }) => (lo..=hi).contains(v),
                (Constant::Int(v), Type::Int { bits, signed }) => {
                    let (min, max) = crate::ir::integer_bounds(signed, bits);
                    lo.fract() == 0.
                        && hi.fract() == 0.
                        && lo as i128 >= min
                        && hi as i128 <= max
                        && (lo as i128..=hi as i128).contains(v)
                }
                _ => false,
            };
            if !valid {
                errors.push(Diagnostic::new(
                    "E209",
                    field.field.span,
                    "invalid numeric range or default outside range",
                ));
            }
        }
        let whole = plan.fields.len();
        plan.fields.push(field.clone());
        if let Type::Record(_) = ty {
            split(hir, field, ty, &mut Vec::new(), &mut plan);
            // Nothing is left for the record itself.
            if plan.fields.len() > whole + 1 && !plain(hir, ty) {
                plan.fields.remove(whole);
            }
        }
    }
    for (id, node) in ast.declarations() {
        if ast.kept.is_empty() || !matches!(node.kind, crate::syntax::ast::Decl::Entity { .. }) {
            continue;
        }
        let entries = hir.declarations[id.index()].initial_entries.clone();
        if hir.initial_entries[entries.start as usize..entries.end as usize]
            .iter()
            .any(|entry| {
                matches!(entry.key, crate::ir::StaticKey::Component(tag) if ast.kept.contains(&tag))
            })
        {
            errors.push(
                Diagnostic::new("E209", node.span, "a saved prefab has only spawned instances")
                    .help("spawn it on SaveCreated"),
            );
        }
    }
    plan.numbered = false;
    if !ast.selections.is_empty() {
        world(source, ast, hir, errors, &mut plan);
    }
    plan
}

pub(crate) struct WorldField {
    pub entity: DeclId,
    pub component: DeclId,
    pub member: u32,
    pub key: String,
}

fn world(source: &Source<'_>, ast: &Ast<'_>, hir: &Hir, errors: &mut Diagnostics, plan: &mut Plan) {
    use crate::{ir::StaticKey, syntax::ast::Decl};
    let names = ast
        .declarations()
        .filter_map(|(id, node)| match node.kind {
            Decl::Struct { name, .. } => Some((ast.spelling(source, name.symbol)?, id)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    let Some(&marker) = names.get("Persistent") else {
        return;
    };
    let mut keys = BTreeMap::new();
    let mut selected = BTreeMap::new();
    let mut refused = std::collections::HashMap::new();
    for &(group, component, field) in &ast.selections {
        let name = ast.spelling(source, component.symbol).unwrap();
        let Some(&id) = names.get(name) else {
            errors.push(Diagnostic::new(
                "E209",
                component.span,
                "expected a component for world persistence",
            ));
            continue;
        };
        let Decl::Struct { fields, .. } = ast.declaration(id).kind else {
            unreachable!()
        };
        let mut found = false;
        for (def, index) in ast
            .fields(fields)
            .iter()
            .zip(hir.declarations[id.index()].fields.clone())
        {
            if field.is_some_and(|field| field.symbol != def.name.symbol) {
                continue;
            }
            found = true;
            let ty = hir.fields[index as usize].ty;
            let fits = !matches!(ty, Type::Buffer(_)) && supported(hir, ty, Place::Whole, plan, 0);
            // The instances of a saved prefab have tables that keep more.
            if !fits && ast.kept_components.contains(&component.symbol) {
                refused.insert(id, component.span);
                continue;
            }
            if id == marker || !fits {
                errors.push(Diagnostic::new(
                    "E209",
                    component.span,
                    "unsupported persistent component field",
                ));
                continue;
            }
            let key = format!(
                "{}.{}.{}",
                ast.spelling(source, group.symbol).unwrap(),
                name,
                ast.spelling(source, def.name.symbol).unwrap()
            );
            if selected.insert(index, (key, id)).is_some() {
                errors.push(Diagnostic::new(
                    "E209",
                    component.span,
                    "duplicate persistent component field",
                ));
            }
        }
        if !found {
            errors.push(Diagnostic::new(
                "E209",
                component.span,
                "no matching component field",
            ));
        }
    }
    for (entity, node) in ast.declarations() {
        if !matches!(node.kind, Decl::Entity { .. }) {
            continue;
        }
        let d = &hir.declarations[entity.index()];
        let entries =
            &hir.initial_entries[d.initial_entries.start as usize..d.initial_entries.end as usize];
        let Some(value) = entries
            .iter()
            .find(|e| e.key == StaticKey::Component(marker))
            .and_then(|e| e.value)
        else {
            continue;
        };
        if entries.iter().any(|e| {
            ["Window", "WindowSize", "WindowInput"].iter().any(|name| {
                names
                    .get(name)
                    .is_some_and(|&id| e.key == StaticKey::Component(id))
            })
        }) {
            errors.push(Diagnostic::new(
                "E209",
                node.span,
                "window resources cannot belong to a saved session",
            ));
            continue;
        }
        let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
            continue;
        };
        let Constant::String(key) =
            &hir.constants[hir.constant_fields[fields.start as usize].index()]
        else {
            continue;
        };
        if key.is_empty() || key.contains('\0') || keys.insert(key, entity).is_some() {
            errors.push(Diagnostic::new(
                "E209",
                node.span,
                "Persistent.id must be nonempty and unique",
            ));
            continue;
        }
        for (&component, &span) in &refused {
            if (entries.iter()).any(|e| e.key == StaticKey::Component(component)) {
                errors.push(
                    Diagnostic::new("E209", span, "unsupported persistent component field").note(
                        node.span,
                        "only spawned instances keep buffers and entities",
                    ),
                );
            }
        }
        for (&member, (prefix, component)) in &selected {
            let component = *component;
            if entries
                .iter()
                .any(|e| e.key == StaticKey::Component(component))
            {
                plan.world.push(WorldField {
                    entity,
                    component,
                    member,
                    key: format!("{prefix}@{key}"),
                });
            }
        }
    }
}
