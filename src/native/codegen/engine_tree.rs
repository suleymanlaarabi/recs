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
    writable: bool,
    motion: u32,
    local: Pose,
    world: Pose,
    parent: usize,
    child: usize,
    sibling: usize,
}

// The mask is part of the engine ABI. Zero is a writable full pose.
// Immutable locals move only through an ancestor.
#[derive(Clone, Copy)]
struct LocalLayout(u8);

impl LocalLayout {
    const POSITION: u8 = 2;
    const ROTATION: u8 = 4;
    const UNIFORM: u8 = 8;
    const SCALE: u8 = 16;

    fn select(node: &Node) -> Self {
        if node.writable {
            return Self(0);
        }
        let p = node.local;
        let mut mask = 1;
        if p.position.map(f32::to_bits) != [0; 3] {
            mask |= Self::POSITION;
        }
        if p.rotation.map(f32::to_bits) != Pose::default().rotation.map(f32::to_bits) {
            mask |= Self::ROTATION;
        }
        if p.scale != [1.; 3] {
            let [x, y, z] = p.scale.map(f32::to_bits);
            mask |= if x == y && y == z {
                Self::UNIFORM
            } else {
                Self::SCALE
            };
        }
        Self(mask)
    }

    fn fields(self, pose: &Pose) -> [&[f32]; 3] {
        let has = |bit| self.0 == 0 || self.0 & bit != 0;
        [
            if has(Self::POSITION) {
                &pose.position
            } else {
                &[]
            },
            if has(Self::ROTATION) {
                &pose.rotation
            } else {
                &[]
            },
            if has(Self::SCALE) {
                &pose.scale
            } else if has(Self::UNIFORM) {
                &pose.scale[..1]
            } else {
                &[]
            },
        ]
    }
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
) -> Option<(String, bool)> {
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
        nodes[index].writable = nodes[index].moving;
        if let Some(column) = world.tables[location.table].column(transform) {
            nodes[index].local = Pose::read(
                module.constants,
                module.constant_fields,
                column.values[location.row as usize],
            );
        }
    }
    for &(entity, entry) in module
        .relations
        .get(&parent.index())
        .into_iter()
        .flat_map(|r| &r.initial)
    {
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
    // A compact header adds four bytes to each fully variable record.
    // Charge that overhead against the omitted immutable fields first.
    let compact = nodes
        .iter()
        .filter(|n| n.moving)
        .map(|n| {
            36i64
                - LocalLayout::select(n)
                    .fields(&n.local)
                    .iter()
                    .map(|f| std::mem::size_of_val(*f) as i64)
                    .sum::<i64>()
        })
        .sum::<i64>()
        >= 64;
    let stride = if compact { 16 } else { 52 };
    let mut locals = Vec::new();
    let mut motion = Vec::new();
    for node in &mut nodes {
        if !pose_values(node.world).all(f32::is_finite) {
            return None;
        }
        if node.moving {
            let pose = node.local;
            if !pose_values(pose).all(f32::is_finite) {
                return None;
            }
            let mut layout = 0u8;
            if compact {
                motion.extend(u32::try_from(locals.len()).ok()?.to_le_bytes());
                let selected = LocalLayout::select(node);
                layout = selected.0;
                for field in selected.fields(&pose) {
                    locals.extend(field.iter().flat_map(|v| v.to_le_bytes()));
                }
            } else {
                motion.extend(pose_values(pose).flat_map(f32::to_le_bytes));
            }
            motion.extend((node.child as u32).to_le_bytes());
            motion.extend((node.sibling as u32).to_le_bytes());
            motion.extend([0, 0, layout, 0]);
            node.motion = (motion.len() / stride) as u32;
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
    if compact {
        if locals.is_empty() {
            out.push_str("#define eng_fixed_locals NULL\n");
        } else {
            images.table(
                &mut out,
                "",
                "unsigned char",
                "eng_fixed_locals",
                locals.len(),
                locals,
            );
        }
    }
    if motion.is_empty() {
        out.push_str("#define eng_fixed_motion NULL\n");
    } else {
        images.table(
            &mut out,
            "",
            "eng_motion",
            "eng_fixed_motion",
            motion.len() / stride,
            motion,
        );
    }
    Some((out, compact))
}
