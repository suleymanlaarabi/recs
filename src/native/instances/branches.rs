//! Select disjoint render-only subtrees before allocating ECS rows.
use super::{Cells, Leaf, Pose, entries, fields, observed, plan, radius, reach};
use crate::ir::{
    Constant, ConstantId, DeclarationKind, Hir, InstanceSet, Known, Match, SceneFloat, StaticKey,
};
use std::collections::{HashMap, HashSet};

// Initial constants are stored in a flat arena, so this also sees handles
// nested inside records and arrays, including prepared prefab arguments.
pub(super) struct Index {
    /// No command can change a parent link or what the renderer reads.
    stable_links: bool,
    /// No command can create or delete an entity.
    fixed_population: bool,
    writers: HashSet<crate::ir::QueryId>,
    written: HashSet<usize>,
    folded_counts: HashSet<usize>,
    referenced: HashSet<usize>,
    observations: HashMap<Vec<(bool, usize)>, bool>,
}

impl Index {
    pub(super) fn new(hir: &Hir) -> Self {
        use crate::ir::{EffectKind, Operation};
        let mut referenced = HashSet::new();
        // Follow live payloads only. Evaluation also interns transient entity
        // constants while resolving Parent targets.
        let mut pending = hir
            .initial_entries
            .iter()
            .filter_map(|e| e.value)
            .chain(hir.declarations.iter().filter_map(|d| d.initial_value))
            .chain(hir.fields.iter().filter_map(|f| f.prepared))
            .collect::<Vec<_>>();
        let mut visited = vec![false; hir.constants.len()];
        while let Some(value) = pending.pop() {
            if std::mem::replace(&mut visited[value.index()], true) {
                continue;
            }
            match &hir.constants[value.index()] {
                Constant::Entity(id) => {
                    referenced.insert(id.index());
                }
                Constant::Record { fields, .. } | Constant::Array { items: fields, .. } => pending
                    .extend_from_slice(
                        &hir.constant_fields[fields.start as usize..fields.end as usize],
                    ),
                _ => {}
            }
        }
        for value in &hir.values {
            if let Operation::Literal(Constant::Entity(id)) | Operation::Global(id) =
                value.operation
            {
                // Implicit parent references carry the declaration name span.
                if hir.declarations[id.index()].name == Some(value.span) {
                    continue;
                }
                referenced.insert(id.index());
            }
        }
        for term in &hir.terms {
            if let Match::Pair {
                target: Some(id), ..
            } = term.selector
            {
                referenced.insert(id.index());
            }
        }
        let parent = hir.engine.as_ref().and_then(|e| e.parent);
        for entry in &hir.initial_entries {
            if let StaticKey::Pair(key, target) = entry.key
                && Some(key) != parent
            {
                referenced.insert(target.index());
            }
        }
        use crate::ir::{AccessMode, AccessRoot, EntityIdentity, Structural};
        let mut stable_links = true;
        let mut fixed_population = true;
        let mut writers = HashSet::new();
        let mut written = HashSet::new();
        // Work summaries include transitive calls. Unused helpers (such
        // as UI tree deletion) cannot invalidate a fixed hierarchy.
        for effect in hir
            .analysis
            .bodies
            .iter()
            .filter(|body| body.boundary.is_some())
            .flat_map(|body| hir.effects(body.effects.clone()))
        {
            if Some(effect.span) == hir.engine.as_ref().and_then(|e| e.anchor) {
                continue;
            }
            if let EffectKind::Structure(structure) = effect.kind {
                let changed = match structure {
                    Structural::Add(path) | Structural::Remove(path) => {
                        hir.analysis.accesses[path.index()].root.resource()
                    }
                    Structural::Reserve(_) | Structural::Despawn(_) => {
                        fixed_population = false;
                        None
                    }
                };
                stable_links &= changed.is_some_and(|id| {
                    hir.engine
                        .as_ref()
                        .is_none_or(|engine| engine.ignores(hir, id))
                });
            }
            if let EffectKind::Access(path, AccessMode::Write) = effect.kind
                && let AccessRoot::Data {
                    data,
                    source,
                    query,
                    ..
                } = hir.analysis.accesses[path.index()].root
                && Some(data) == hir.engine.as_ref().and_then(|e| e.id(Known::Transform3d))
            {
                if let EntityIdentity::Static(entity) = source {
                    written.insert(entity.index());
                } else if let Some(q) = query {
                    writers.insert(q);
                }
            }
        }
        Self {
            stable_links,
            fixed_population,
            writers,
            written,
            folded_counts: HashSet::new(),
            referenced,
            observations: HashMap::new(),
        }
    }

    // A count of the complete, structurally fixed world observes cardinality
    // but no handles. Include symbolic copies before removing render-only rows.
    pub(super) fn fold_counts(&mut self, hir: &mut Hir) {
        use crate::ir::{Flow, Operation};
        if !self.fixed_population || hir.engine.is_none() {
            return;
        }
        let entities = hir
            .declaration_info
            .iter()
            .filter(|d| matches!(d.kind, DeclarationKind::Entity))
            .count() as u64;
        let Some(count) = hir
            .instances
            .iter()
            .try_fold(entities, |n, set| {
                n.checked_add(u64::from(set.count - 1) * set.declarations.len() as u64)
            })
            .filter(|&n| n <= u32::MAX as u64)
        else {
            return;
        };
        for value in &mut hir.values {
            if let Operation::QueryRows {
                query, index: None, ..
            } = value.operation
                && hir.queries[query.index()].terms.is_empty()
            {
                self.folded_counts.insert(query.index());
                value.operation = Operation::Literal(Constant::Int(count.into()));
            }
        }
        for flow in &hir.flows {
            if let Flow::QueryStart { query, .. } = flow.kind {
                self.folded_counts.remove(&query.index());
            }
        }
        for value in &hir.values {
            if let Operation::QueryRows { query, .. } = value.operation {
                self.folded_counts.remove(&query.index());
            }
        }
    }

    pub(super) fn observed(&mut self, hir: &Hir, id: usize) -> bool {
        if self.referenced.contains(&id) {
            return true;
        }
        let signature = entries(hir, id)
            .map(|(_, entry)| match entry.key {
                StaticKey::Component(key) => (false, key.index()),
                StaticKey::Pair(key, _) => (true, key.index()),
            })
            .collect();
        *self
            .observations
            .entry(signature)
            .or_insert_with(|| observed(hir, id, &self.folded_counts))
    }

    pub(super) fn extract(
        &mut self,
        hir: &mut Hir,
        set: &InstanceSet,
        ids: &[usize],
        output: &mut Vec<Cells>,
    ) {
        let Some(engine) = hir.engine.as_ref() else {
            return;
        };
        let Some(transform) = engine.id(Known::Transform3d) else {
            return;
        };
        let offsets: HashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let varying = |entry| set.varying.binary_search_by_key(&entry, |v| v.entry).ok();
        let mut nodes = vec![Branch::default(); ids.len()];
        let mut order = Vec::new();
        for (i, &id) in ids.iter().enumerate() {
            let mut blocked = self.observed(hir, id);
            let mut parent = None;
            let mut local = Pose::default();
            let mut variable = None;
            let toggled = entries(hir, id).any(
                |(_, e)| matches!(e.key, StaticKey::Component(key) if Some(key) == engine.id(Known::Visible)),
            );
            for (entry, data) in entries(hir, id) {
                match data.key {
                    StaticKey::Pair(key, target) if Some(key) == engine.parent => {
                        parent = offsets.get(&target.index()).copied();
                        blocked |= parent.is_none();
                    }
                    StaticKey::Pair(..) => blocked = true,
                    StaticKey::Component(key) if key == transform => {
                        let Some(value) = data.value else {
                            blocked = true;
                            continue;
                        };
                        local = Pose::read(&hir.constants, &hir.constant_fields, value);
                        variable = varying(entry);
                    }
                    StaticKey::Component(key) => {
                        blocked |= varying(entry).is_some()
                            || !(engine.meshes.contains(&Some(key))
                                || engine.id(Known::Shape) == Some(key)
                                || [
                                    engine.id(Known::Color),
                                    engine.id(Known::RenderLayers),
                                    engine.id(Known::Bloom),
                                    engine.id(Known::NoShadowCast),
                                ]
                                .contains(&Some(key))
                                || matches!(
                                    hir.declaration_info[key.index()].kind,
                                    DeclarationKind::Tag
                                ));
                    }
                }
            }
            nodes[i].parent = parent;
            nodes[i].local = local;
            nodes[i].variable = variable;
            nodes[i].blocked = blocked;
            nodes[i].fixed = !blocked && variable.is_none();
            // Keep stationary geometry in the ordinary cached mesh pass.
            nodes[i].moving = blocked
                && (toggled
                    || self.written.contains(&id)
                    || self.writers.iter().any(|&q| super::matches(hir, q, id)));
            if let Some(p) = parent {
                nodes[i].sibling = nodes[p].child;
                nodes[p].child = Some(i);
            } else {
                order.push(i);
            }
        }
        // Parent edges form a forest. Nodes unreachable from roots (including
        // cycles) are left alone. Being retained for a child does not imply motion.
        let mut cursor = 0;
        while cursor < order.len() {
            let i = order[cursor];
            cursor += 1;
            let mut child = nodes[i].child;
            while let Some(c) = child {
                nodes[c].blocked |= nodes[i].blocked;
                nodes[c].moving |= nodes[i].moving;
                order.push(c);
                child = nodes[c].sibling;
            }
        }
        for &i in order.iter().rev() {
            nodes[i].retain |= nodes[i].blocked;
            if nodes[i].retain
                && let Some(p) = nodes[i].parent
            {
                nodes[p].retain = true;
            }
        }
        // A fixed subtree may be baked only if no animated or observed
        // descendant needs its parent. Keep rotated intermediates as anchors:
        // a future nonuniform root scale need not commute with their rotation.
        if self.stable_links && engine.hierarchy() {
            for &i in order.iter().rev() {
                if !nodes[i].fixed
                    || (nodes[i].child.is_some()
                        && nodes[i].local.rotation != Pose::default().rotation)
                {
                    nodes[i].fixed = false;
                    if let Some(p) = nodes[i].parent {
                        nodes[p].fixed = false;
                    }
                }
            }
            for &i in &order {
                if !nodes[i].moving || nodes[i].covered || nodes[i].child.is_none() {
                    continue;
                }
                let mut children = Vec::new();
                let mut cursor = i;
                let mut next = 0;
                loop {
                    let mut child = nodes[cursor].child;
                    while let Some(c) = child {
                        if nodes[c].fixed {
                            children.push(c);
                        }
                        child = nodes[c].sibling;
                    }
                    if next == children.len() {
                        break;
                    }
                    cursor = children[next];
                    next += 1;
                }
                if children.is_empty() {
                    continue;
                }
                children.sort_unstable();
                let mut staged = Vec::new();
                let root = ids[i];
                if plan(
                    hir,
                    set,
                    std::iter::once(root).chain(children.iter().map(|&c| ids[c])),
                    None,
                    Some(root),
                    &mut staged,
                )
                .is_none()
                {
                    continue;
                }
                let [cells] = staged.as_slice() else { continue };
                if !cells.lights.is_empty() || cells.leaves.len() < 2 || !local_group(&cells.leaves)
                {
                    continue;
                }
                // Bound products on the normal placement path. Extreme
                // parent values are validated separately by the runtime.
                if cells.leaves.iter().any(|leaf| {
                    leaf.pose
                        .position
                        .iter()
                        .chain(&leaf.pose.scale)
                        .any(|v| v.abs() > 1e16)
                }) {
                    continue;
                }
                for c in children {
                    nodes[c].covered = true;
                    hir.declaration_info[ids[c]].kind = DeclarationKind::Prefab;
                }
                output.extend(staged);
            }
        }
        let ordinary = set.declarations.is_empty();
        // Intern local payload and ordered child edges in postorder. The
        // root's pose belongs to its placement, never to its descriptor.
        let mut descriptors = HashMap::new();
        let mut uses = Vec::<usize>::new();
        for &i in order.iter().rev() {
            if nodes[i].retain {
                continue;
            }
            let mut payload = Vec::new();
            for (_, entry) in entries(hir, ids[i]) {
                let StaticKey::Component(key) = entry.key else {
                    continue;
                };
                payload.push(key.index() as u64);
                if key != transform
                    && let Some(value) = entry.value
                {
                    render_fields(hir, value, &mut payload);
                }
            }
            let mut children = Vec::new();
            let mut child = nodes[i].child;
            while let Some(c) = child {
                children.push((
                    nodes[c].descriptor,
                    fields(nodes[c].local).map(f32::to_bits),
                ));
                nodes[i].size += nodes[c].size;
                child = nodes[c].sibling;
            }
            children.reverse();
            let id = *descriptors.entry((payload, children)).or_insert_with(|| {
                uses.push(0);
                uses.len() - 1
            });
            nodes[i].descriptor = id;
            nodes[i].size += 1;
            uses[id] += 1;
        }
        // In a large forest, keep the direct mesh pass for small groups.
        // Cell culling, placement uploads and extra draws are paid per view
        // and per shadow pass even when very few leaves are visible.
        let large = ids.len() > 1024;
        let mut candidates = Vec::new();
        let mut remaining = vec![0usize; uses.len()];
        for &i in &order {
            if nodes[i].retain || nodes[i].parent.is_some_and(|p| nodes[p].covered) {
                nodes[i].covered = !nodes[i].retain;
                continue;
            }
            let descriptor = nodes[i].descriptor;
            if nodes[i].size > 512
                || ordinary && uses[descriptor] < 2
                || large && (uses[descriptor] < 256 || nodes[i].size < 2)
            {
                continue;
            }
            let mut branch = vec![i];
            let mut cursor = 0;
            while cursor < branch.len() {
                let mut child = nodes[branch[cursor]].child;
                cursor += 1;
                while let Some(c) = child {
                    branch.push(c);
                    child = nodes[c].sibling;
                }
            }
            branch.sort_unstable();
            let mut staged = Vec::new();
            if plan(
                hir,
                set,
                branch.iter().map(|&j| ids[j]),
                Some(ids[i]),
                None,
                &mut staged,
            )
            .is_none()
            {
                continue;
            }
            let [cells] = staged.as_mut_slice() else {
                continue;
            };
            if !cells.lights.is_empty() || placement(set, &nodes, i, cells).is_none() {
                continue;
            }
            // A sparse cell submits every leaf as soon as its bound enters
            // the frustum. Try smaller subtrees instead, in the same pass.
            if !local_group(&cells.leaves) {
                continue;
            }
            if large {
                let draws = cells
                    .leaves
                    .iter()
                    .map(super::group)
                    .collect::<HashSet<_>>()
                    .len();
                if cells.leaves.len() < 2 * draws {
                    continue;
                }
            }
            if large && cells.count > 32 && cells.expressions.iter().any(Option::is_some) {
                // Avoid a separate evaluator and draw for each occurrence.
                continue;
            }
            // A small explicit column costs less than a specialized pose
            // evaluator and interval function for every detached root.
            if large && cells.count <= 32 {
                for (axis, expression) in cells.expressions.iter_mut().enumerate() {
                    if let Some(expr) = expression.take() {
                        cells.columns[axis] = Some(
                            (0..cells.count as usize)
                                .map(|row| crate::native::rows::evaluate(&expr, &cells.ranges, row))
                                .collect(),
                        );
                    }
                }
            }
            nodes[i].covered = true;
            remaining[descriptor] += 1;
            candidates.push((i, branch, staged.pop().unwrap()));
        }
        candidates.sort_unstable_by_key(|&(i, _, _)| i);
        for (i, branch, cells) in candidates {
            let copies = remaining[nodes[i].descriptor] as u64;
            let placements = copies * u64::from(set.count);
            let leaves = cells.leaves.len() as u64;
            // Conservative target sizes: fixed node plus local transform,
            // bloom-stride leaf plus one group, all ten placement axes.
            let rows = placements
                .saturating_mul(branch.len() as u64)
                .saturating_mul(88);
            let cost = (208 + leaves * 88).saturating_add(placements.saturating_mul(40));
            if ordinary && (copies < 2 || rows <= cost) {
                continue;
            }
            // Bound draw overhead for scenes containing many tiny groups.
            if large && (copies < 256 || copies * leaves < 1024) {
                continue;
            }
            for j in branch {
                hir.declaration_info[ids[j]].kind = DeclarationKind::Prefab;
            }
            output.push(cells);
        }
    }
}

// Only engine colors, layers and bloom carry data on the supported path.
// Fields of each component have fixed types and lengths.
fn render_fields(hir: &Hir, value: ConstantId, payload: &mut Vec<u64>) {
    match &hir.constants[value.index()] {
        Constant::Record { fields, .. } => {
            for i in fields.clone() {
                render_fields(hir, hir.constant_fields[i as usize], payload);
            }
        }
        Constant::Int(v) => payload.push(*v as u64),
        Constant::F32(v) => payload.push(u64::from(v.to_bits())),
        _ => unreachable!("unsupported render payload"),
    }
}

fn local_group(leaves: &[Leaf]) -> bool {
    let mut bound = 0f32;
    let mut occupied = 0f32;
    for leaf in leaves {
        let radius = radius(leaf);
        bound = bound.max(reach(leaf));
        occupied += radius * radius;
    }
    bound.is_finite() && occupied.is_finite() && bound * bound <= 64. * occupied
}

#[derive(Clone, Default)]
struct Branch {
    parent: Option<usize>,
    child: Option<usize>,
    sibling: Option<usize>,
    local: Pose,
    variable: Option<usize>,
    fixed: bool,
    moving: bool,
    blocked: bool,
    retain: bool,
    descriptor: usize,
    size: usize,
    covered: bool,
}

// Compose stationary ancestors from the top down. A varying translation
// remains symbolic, with each successive offset added in hierarchy order.
fn placement(set: &InstanceSet, nodes: &[Branch], root: usize, cells: &mut Cells) -> Option<()> {
    use crate::ir::SceneExpr;
    if nodes[root].parent.is_none() {
        return Some(());
    }
    let mut path = vec![root];
    while let Some(p) = nodes[*path.last()?].parent {
        if path.len() == 32 {
            return None;
        }
        path.push(p);
    }
    let top = path.pop()?;
    let mut world = nodes[top].local;
    if let Some(index) = nodes[top].variable {
        let input = &set.varying[index];
        if input.expressions.len() == 10 {
            if input.expressions[3..]
                .iter()
                .any(|e| !matches!(e.expression, SceneExpr::Constant(_)))
            {
                return None;
            }
            for (axis, expr) in input.expressions[..3].iter().enumerate() {
                if !matches!(expr.expression, SceneExpr::Constant(_)) {
                    cells.expressions[axis] = Some(expr.clone());
                }
            }
        } else if input.columns.len() == 10 && set.count <= 32 {
            // A translation outside the symbolic subset can still be checked
            // exhaustively on small domains.
            let varying = |col: &Vec<u64>| col.iter().any(|&v| v != col[0]);
            if input.columns[3..].iter().any(varying) {
                return None;
            }
            for (axis, col) in input.columns[..3].iter().enumerate() {
                if varying(col) {
                    cells.columns[axis] =
                        Some(col.iter().map(|&v| f32::from_bits(v as u32)).collect());
                }
            }
        } else {
            return None;
        }
    }
    while let Some(i) = path.pop() {
        if nodes[i].variable.is_some() || world.scale.contains(&0.) {
            return None;
        }
        let local = nodes[i].local;
        let delta = Pose {
            position: [0.; 3],
            ..world
        }
        .compose(local)?
        .position;
        world = world.compose(local)?;
        for (axis, offset) in delta.into_iter().enumerate() {
            if let Some(column) = &mut cells.columns[axis] {
                for value in column {
                    *value += offset;
                }
            }
            if let Some(expr) = cells.expressions[axis].take() {
                cells.expressions[axis] = Some(SceneFloat {
                    bounds: expr.bounds.map(|x| x + offset),
                    expression: SceneExpr::Binary(
                        crate::syntax::ast::Binary::Add,
                        Box::new(expr),
                        Box::new(SceneFloat::constant(offset)),
                    ),
                });
            }
        }
    }

    cells.root = world;
    if nodes[root].child.is_some() && !cells.uniform_scale() {
        return None;
    }
    cells.validate(&cells.leaves)
}
