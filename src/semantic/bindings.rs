//! Resolves tween targets and the components that UI bindings read.
use super::*;

// Follow the single entity argument of each clip through its play sites.
// A dynamic caller makes the field dynamic, even when other calls are static.
pub(super) fn resolve_tween_targets(ast: &Ast<'_>, hir: &mut Hir, diagnostics: &mut Diagnostics) {
    let engine = hir.engine.as_mut().unwrap();
    let mut calls = HashMap::<_, Vec<ValueId>>::default();
    for value in &hir.values {
        if let Operation::Call(id, ref args) = value.operation
            && !args.is_empty()
        {
            calls
                .entry(id)
                .or_default()
                .push(hir.operands[args.start as usize]);
        }
    }
    let clips: HashMap<_, _> = ast
        .animations
        .iter()
        .map(|&id| (hir.declarations[id.index()].parameters.start, id))
        .collect();
    for track in &engine.tweens {
        if engine.snapshot(track.component) {
            diagnostics.push(Diagnostic::new(
                "E338",
                track.span,
                "computed engine components are read-only",
            ));
            continue;
        }
        let mut pending = calls.get(&track.start).cloned().unwrap_or_default();
        let mut targets = Vec::new();
        let mut visited = std::collections::HashSet::new();
        while let Some(value) = pending.pop() {
            match hir.values[value.index()].operation {
                Operation::Literal(Constant::Entity(id)) => targets.push(id),
                Operation::Global(id)
                    if matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Entity
                    ) =>
                {
                    targets.push(id)
                }
                Operation::Local(local) if clips.contains_key(&local.0) => {
                    let clip = clips[&local.0];
                    if visited.insert(clip)
                        && let Some(sites) = calls.get(&clip)
                    {
                        pending.extend(sites);
                    }
                }
                _ => {
                    targets.clear();
                    break;
                }
            }
        }
        if !targets.is_empty() {
            targets.sort_unstable_by_key(|id| id.index());
            targets.dedup();
            engine.tween_targets.insert(track.tick, targets);
        }
    }
}

pub(super) fn check_ui_bindings(ast: &Ast<'_>, hir: &mut Hir, diagnostics: &mut Diagnostics) {
    let ids: HashMap<_, _> = ast
        .declarations()
        .filter_map(|(id, node)| decl_name(node.kind).map(|name| (name.symbol, id)))
        .collect();
    let mut bindings = Vec::new();
    let tags: std::collections::HashSet<_> =
        ast.ui_bindings.iter().map(|(tag, _, _)| ids[tag]).collect();
    let mut owners = HashMap::<_, Vec<DeclId>>::default();
    for (id, node) in ast.declarations() {
        if let Decl::Entity { .. } = node.kind {
            let range = &hir.declarations[id.index()].initial_entries;
            for entry in &hir.initial_entries[range.start as usize..range.end as usize] {
                if let StaticKey::Component(tag) = entry.key
                    && tags.contains(&tag)
                {
                    owners.entry(tag).or_default().push(id);
                }
            }
        }
    }
    let engine = hir.engine.as_ref().unwrap();
    for &(tag, projection, writer) in &ast.ui_bindings {
        let reactive = projection != writer;
        let tag = ids[&tag];
        let writer = ids[&writer];
        let span = hir.declaration_info[writer.index()].span;
        for effect in hir.effects(hir.analysis.bodies[writer.index()].effects.clone()) {
            if let EffectKind::Access(path, AccessMode::Write) = effect.kind {
                let access = &hir.analysis.accesses[path.index()];
                if let AccessRoot::Data { data, .. } = access.root {
                    let field = access.fields.first().copied();
                    bindings.push(UiBinding {
                        writer,
                        reactive,
                        tag,
                        component: data,
                        field,
                        span,
                    });
                }
            }
        }
    }
    let mut destinations: HashMap<_, Vec<usize>> = HashMap::default();
    for (index, b) in bindings.iter().enumerate() {
        for &owner in owners.get(&b.tag).into_iter().flatten() {
            destinations
                .entry((owner, b.component))
                .or_default()
                .push(index);
        }
    }
    let mut edges = Vec::new();
    for (index, &(_, projection, _)) in ast.ui_bindings.iter().enumerate() {
        // A loop evaluates its value in the system that writes it.
        let projection = ids[&projection];
        let info = &hir.declarations[projection.index()];
        let mut pending = vec![if info.fields.is_empty() {
            hir.analysis.bodies[projection.index()].effects.clone()
        } else {
            hir.analysis.projection_bodies[info.fields.start as usize]
                .effects
                .clone()
        }];
        let mut visited = std::collections::HashSet::new();
        while let Some(range) = pending.pop() {
            for effect in hir.effects(range) {
                let (EffectKind::Access(path, AccessMode::Read)
                | EffectKind::Acquire(path, AccessMode::Read, _)) = effect.kind
                else {
                    continue;
                };
                let access = &hir.analysis.accesses[path.index()];
                if let AccessRoot::Global(id) = access.root
                    && visited.insert(id)
                {
                    pending.push(hir.analysis.bodies[id.index()].effects.clone());
                }
                let AccessRoot::Data { data, source, .. } = access.root else {
                    continue;
                };
                if [Known::UiLayout, Known::UiClip]
                    .map(|known| engine.id(known))
                    .contains(&Some(data))
                {
                    diagnostics.push(
                        Diagnostic::new(
                            "E339",
                            effect.span,
                            "UI bindings cannot read layout outputs",
                        )
                        .note(
                            hir.declaration_info[projection.index()].span,
                            "binding declared here",
                        ),
                    );
                }
                let reads = match &source {
                    EntityIdentity::Static(owner) => std::slice::from_ref(owner),
                    EntityIdentity::Row(_) => bindings
                        .get(index)
                        .and_then(|b| owners.get(&b.tag))
                        .map_or(&[][..], Vec::as_slice),
                    _ => &[],
                };
                for &owner in reads {
                    let Some(sources) = destinations.get(&(owner, data)) else {
                        continue;
                    };
                    for &dependency in sources {
                        if access.fields.first().is_none_or(|f| {
                            bindings[dependency].field.is_none_or(|bound| *f == bound)
                        }) {
                            edges.push((index, dependency));
                        }
                    }
                }
            }
        }
    }
    let groups = graph::strongly_connected(ast.ui_bindings.len(), edges.iter().copied());
    for (a, b) in edges {
        if groups[a] == groups[b]
            && let Some(binding) = bindings.get(a)
        {
            diagnostics.push(
                Diagnostic::new("E339", binding.span, "cyclic property binding")
                    .note(bindings[b].span, "dependency in this cycle"),
            );
        }
    }
    for effect in &hir.analysis.effects {
        let path = match effect.kind {
            EffectKind::Access(path, AccessMode::Write)
            | EffectKind::Structure(Structural::Remove(path) | Structural::Add(path)) => path,
            _ => continue,
        };
        let access = &hir.analysis.accesses[path.index()];
        let AccessRoot::Data {
            data,
            source: EntityIdentity::Static(owner),
            ..
        } = access.root
        else {
            continue;
        };
        if let Some(fields) = destinations.get(&(owner, data))
            && let Some(binding) = fields.iter().map(|&i| &bindings[i]).find(|b| {
                access
                    .fields
                    .first()
                    .is_none_or(|f| b.field.is_none_or(|bound| *f == bound))
            })
        {
            diagnostics.push(
                Diagnostic::new(
                    "E339",
                    effect.span,
                    "cannot overwrite or remove a bound property",
                )
                .note(binding.span, "binding declared here")
                .note(
                    hir.declaration_info[owner.index()].span,
                    "owner instantiated here",
                ),
            );
        }
    }
    hir.engine.as_mut().unwrap().bindings = bindings;
}
