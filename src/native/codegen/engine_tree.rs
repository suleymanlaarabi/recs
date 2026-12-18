//! Bake immutable parent links and initial local/world poses into the executable.
use super::super::low::Module;
use crate::ir::StaticKey;
use crate::native::pose::Pose;

fn pose_values(pose: Pose) -> impl Iterator<Item = f32> {
    pose.position
        .into_iter()
        .chain(pose.rotation)
        .chain(pose.scale)
}

#[derive(Default, Clone)]
struct Node {
    moving: bool,
    motion: u32,
    local: Pose,
    world: Pose,
    parent: usize,
    child: usize,
    sibling: usize,
}

pub(super) type MeshRuns = std::collections::BTreeMap<usize, Vec<Run>>;

pub(super) struct Run {
    pub table: usize,
    pub first: usize,
    pub count: usize,
    pub mesh: usize,
    pub casts: bool,
}

// Skip only contiguous runs with a fixed packed length and one batch.
// Emissive meshes, layers, dynamic colors and mirrored geometry use the regular path.
fn mesh_runs(module: &Module<'_>, nodes: &[Node], runs: &mut MeshRuns) {
    use crate::ir::Engine;
    let engine = module.engine.unwrap();
    let Some(work) = engine.host_work[Engine::MESHES] else {
        return;
    };
    let Some(function) = &module.functions[work.index()] else {
        return;
    };
    if !module.commands.migrates() {
        return;
    }
    for scan in function.scans.clone() {
        // Only primitive scans bind Color. An entity may also appear in
        // an effects scan, which must still execute for every row.
        if !module.scans[scan].bindings.iter().any(|&(_, binding)| {
            matches!(binding, crate::native::world::Binding::Column(id) if Some(id) == engine.color)
        }) {
            continue;
        }
        for &table in module.scans[scan].tables.iter() {
            let storage = &module.world.tables[table];
            let has =
                |id: Option<crate::syntax::ast::DeclId>| id.is_some_and(|id| storage.contains(id));
            if storage.entities.len() < 64
                || has(engine.layers)
                || has(engine.bloom)
                || has(engine.water)
                || has(engine.trail)
                || (has(engine.color) && module.tint_tables.as_ref().is_none_or(|t| t[table]))
            {
                continue;
            }
            let mut meshes = engine.meshes.iter().enumerate().filter(|(_, id)| has(**id));
            let Some((mesh, Some(key))) = meshes.next() else {
                continue;
            };
            if meshes.next().is_some() || !module.commands.fixed_membership(*key) {
                continue;
            }
            let casts = !has(engine.no_shadow_cast) && module.engine_effects & Engine::SHADOWS != 0;
            let mut first = 0;
            for row in 0..=storage.entities.len() {
                if let Some(&id) = storage.entities.get(row) {
                    let node = &nodes[module.world.location(id).index as usize];
                    if !node.moving && node.world.scale.iter().all(|&scale| scale > 0.) {
                        continue;
                    }
                }
                if row - first >= 64 {
                    runs.entry(scan).or_default().push(Run {
                        table,
                        first,
                        count: row - first,
                        mesh,
                        casts,
                    });
                }
                first = row + 1;
            }
        }
    }
}

pub(super) fn initial_tree(
    module: &Module<'_>,
    runs: &mut MeshRuns,
    images: &mut super::data::Images,
) -> Option<String> {
    let engine = module.engine?;
    let parent = engine.parent?;
    let transform = engine.transform?;
    let world = &module.world;
    if world.entities.is_empty() {
        return None;
    }
    // A transform writer can move every descendant, including meshes whose
    // own local transform is never written. Only omit storage with stable membership.
    let tables = module
        .pose_tables
        .as_ref()
        .filter(|_| module.commands.fixed_membership(transform));
    let mut nodes = vec![Node::default(); world.entities.len()];
    for (index, &id) in world.entities.iter().enumerate() {
        let location = world.location(id);
        nodes[index].moving = tables.is_none_or(|(_, mask)| mask[location.table]);
        if let Some(column) = world.tables[location.table].column(transform) {
            nodes[index].local = Pose::read(
                module.constants,
                module.constant_fields,
                column.values[location.row as usize],
            );
        }
    }
    for &(entity, entry) in &module.relations.get(&parent.index())?.initial {
        let StaticKey::Pair(_, target) = entry.key else {
            unreachable!()
        };
        let index = world.location(entity).index as usize;
        let target = world.location(target).index as usize;
        nodes[index].parent = target + 1;
        nodes[index].sibling = nodes[target].child;
        nodes[target].child = index + 1;
    }
    let mut pending = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        if node.parent == 0 {
            pending.push(i);
        }
    }
    while let Some(i) = pending.pop() {
        let parent = nodes[i].parent;
        nodes[i].world = if parent == 0 {
            nodes[i].local
        } else {
            nodes[i].moving |= nodes[parent - 1].moving;
            nodes[parent - 1].world.compose(nodes[i].local)?
        };
        let mut child = nodes[i].child;
        while child != 0 {
            pending.push(child - 1);
            child = nodes[child - 1].sibling;
        }
    }
    let mut motion = Vec::new();
    for node in &mut nodes {
        if !pose_values(node.world).all(f32::is_finite) {
            return None;
        }
        if node.moving {
            for value in pose_values(node.local) {
                if !value.is_finite() {
                    return None;
                }
                motion.extend(value.to_le_bytes());
            }
            motion.extend((node.child as u32).to_le_bytes());
            motion.extend((node.sibling as u32).to_le_bytes());
            motion.extend([0, 0, 0, 0]);
            node.motion = (motion.len() / 52) as u32;
        }
    }
    mesh_runs(module, &nodes, runs);
    let mut out = String::new();
    let size = nodes.len() * 48;
    images.generate(
        &mut out,
        "",
        "eng_node",
        "eng_fixed_nodes",
        nodes.len(),
        size,
        move || {
            let mut data = vec![0; size];
            super::data::fill_rows(&mut data, 48, |row, bytes| {
                let node = &nodes[row];
                for (field, value) in bytes.chunks_exact_mut(4).zip(pose_values(node.world)) {
                    field.copy_from_slice(&value.to_le_bytes());
                }
                bytes[40..44].copy_from_slice(&(node.parent as u32).to_le_bytes());
                bytes[44..].copy_from_slice(&node.motion.to_le_bytes());
            });
            data
        },
    );
    if motion.is_empty() {
        out.push_str("#define eng_fixed_motion NULL\n");
    } else {
        images.table(
            &mut out,
            "",
            "eng_motion",
            "eng_fixed_motion",
            motion.len() / 52,
            motion,
        );
    }
    Some(out)
}
