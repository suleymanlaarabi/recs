//! Bake immutable parent links and initial local/world poses into the executable.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::{Known, StaticKey, Work};
use crate::native::low::Module;
use crate::native::pose::Pose;

// The mesh runs of the query emitter. Their definition moves here when the
// C emitter goes away.
pub(in super::super) use crate::native::codegen::bindings::{MeshRuns, Run};

fn pose_values(pose: Pose) -> impl Iterator<Item = f32> {
    pose.position
        .into_iter()
        .chain(pose.rotation)
        .chain(pose.scale)
}

#[derive(Default, Clone)]
struct Node {
    moving: bool,
    baked: bool,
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

// Skip only contiguous runs with a fixed packed length and one batch.
// Emissive meshes, layers, dynamic colors and mirrored geometry use the regular path.
fn mesh_runs(module: &Module<'_>, nodes: &[Node], runs: &mut MeshRuns) {
    use crate::ir::Engine;
    let engine = module.engine.unwrap();
    let Some(work) = engine.work(Work::Meshes) else {
        return;
    };
    let Some(function) = &module.functions[work.index()] else {
        return;
    };

    for scan in function.scans.clone() {
        // Only primitive scans bind Color. An entity may also appear in
        // an effects scan, which must still execute for every row.
        if !module.scans[scan].bindings.iter().any(|&(_, binding)| {
            matches!(binding, crate::native::world::Binding::Column(id) if Some(id) == engine.id(Known::Color))
        }) {
            continue;
        }
        for &table in module.scans[scan].tables.iter() {
            let storage = &module.world.tables[table];
            let has =
                |id: Option<crate::syntax::ast::DeclId>| id.is_some_and(|id| storage.contains(id));
            if storage.entities.len() < 64
                || has(engine.id(Known::RenderLayers))
                || has(engine.id(Known::Bloom))
                || has(engine.id(Known::Water))
                || has(engine.id(Known::Trail))
                || has(engine.id(Known::Avatar))
                || has(engine.id(Known::MeshData))
                || engine
                    .surfaces
                    .iter()
                    .any(|s| storage.contains(s.component))
                || (has(engine.id(Known::Color))
                    && module.tint_tables.as_ref().is_none_or(|t| t[table]))
            {
                continue;
            }
            let shape = engine.id(Known::Shape);
            let mut meshes = engine
                .meshes
                .iter()
                .chain([&shape])
                .enumerate()
                .filter(|(_, id)| has(**id));
            let Some((mesh, Some(key))) = meshes.next() else {
                continue;
            };
            if meshes.next().is_some() || !module.commands.settled(table) {
                continue;
            }
            // A shape never changes: neighbors with one shape share a run.
            let shapes = (engine.id(Known::Shape) == Some(*key))
                .then(|| storage.column(*key))
                .flatten();
            let shape = |row: usize| match shapes {
                Some(column) => engine
                    .shape_of(
                        &module.constants,
                        &module.constant_fields,
                        column.values[row],
                    )
                    .expect("shapes are numbered"),
                None => mesh,
            };
            let casts = !has(engine.id(Known::NoShadowCast))
                && module.engine_effects & Engine::SHADOWS != 0;
            let mut first = 0;
            for row in 0..=storage.entities.len() {
                if let Some(&id) = storage.entities.get(row) {
                    let node = &nodes[module.world.location(id).index as usize];
                    if !node.baked
                        && !node.moving
                        && node.world.scale.iter().all(|&scale| scale > 0.)
                    {
                        if row == first || shape(row) == shape(first) {
                            continue;
                        }
                        if row - first >= 64 {
                            runs.entry(scan).or_default().push(Run {
                                table,
                                first,
                                count: row - first,
                                mesh: shape(first),
                                casts,
                            });
                        }
                        first = row;
                        continue;
                    }
                }
                if row - first >= 64 {
                    runs.entry(scan).or_default().push(Run {
                        table,
                        first,
                        count: row - first,
                        mesh: shape(first),
                        casts,
                    });
                }
                first = row + 1;
            }
        }
    }
}

// Merge exact rectangular unions only. The render overrides never alter ECS
// transforms, child placement, entity identity, or individual material writers.
fn bake_boxes(module: &Module<'_>, nodes: &mut [Node]) -> Vec<u8> {
    use crate::ir::Constant;

    let engine = module.engine.unwrap();
    let mut overrides = Vec::new();
    if let (Some(cube), Some(tint), Some(written)) = (
        engine.meshes[0],
        engine.id(Known::Color),
        &module.tint_tables,
    ) && module.fixed_meshes
    {
        for (index, table) in module.world.tables.iter().enumerate() {
            if written[index]
                || !module.commands.settled(index)
                || engine
                    .id(Known::Window)
                    .is_some_and(|id| table.contains(id))
                || !table.contains(cube)
                || engine.meshes[1..]
                    .iter()
                    .chain([&engine.id(Known::Shape)])
                    .flatten()
                    .any(|&id| table.contains(id))
                || [
                    engine.id(Known::RenderLayers),
                    engine.id(Known::Bloom),
                    engine.id(Known::Water),
                    engine.id(Known::Trail),
                    engine.id(Known::Avatar),
                    engine.id(Known::MeshData),
                ]
                .into_iter()
                .flatten()
                .chain(engine.surfaces.iter().map(|surface| surface.component))
                .any(|id| table.contains(id))
            {
                continue;
            }
            let Some(colors) = table.column(tint) else {
                continue;
            };
            let mut boxes = Vec::new();
            for (&id, &color) in table.entities.iter().zip(&colors.values) {
                let slot = module.world.location(id).index;
                let node = &nodes[slot as usize];
                let pose = node.world;
                if node.moving
                    || pose.rotation != [0., 0., 0., 1.]
                    || !pose.scale.iter().all(|&s| s > 0.)
                {
                    continue;
                }
                let Constant::Record { fields, .. } = &module.constants[color.index()] else {
                    continue;
                };
                let rgb: [u8; 3] = std::array::from_fn(|i| {
                    let field = module.constant_fields[fields.start as usize + i];
                    let Constant::Int(byte) = module.constants[field.index()] else {
                        unreachable!()
                    };
                    byte as u8
                });
                boxes.push((slot, rgb, pose));
            }
            for axis in 0..3 {
                let a = (axis + 1) % 3;
                let b = (axis + 2) % 3;
                let key = |(_, color, p): &(_, [u8; 3], Pose)| {
                    (
                        *color,
                        [p.position[a], p.position[b], p.scale[a], p.scale[b]].map(f32::to_bits),
                    )
                };
                boxes.sort_unstable_by(|l, r| {
                    key(l)
                        .cmp(&key(r))
                        .then_with(|| l.2.position[axis].total_cmp(&r.2.position[axis]))
                });
                let mut last = 0;
                for i in 1..boxes.len() {
                    let (_, _, p) = boxes[last];
                    let (slot, _, q) = boxes[i];
                    let lo = p.position[axis] - p.scale[axis] * 0.5;
                    let hi = q.position[axis] + q.scale[axis] * 0.5;
                    let center = (lo + hi) * 0.5;
                    let extent = hi - lo;
                    if key(&boxes[last]) == key(&boxes[i])
                        && p.position[axis] + p.scale[axis] * 0.5
                            == q.position[axis] - q.scale[axis] * 0.5
                        && extent.is_normal()
                        && center - extent * 0.5 == lo
                        && center + extent * 0.5 == hi
                    {
                        boxes[last].2.position[axis] = center;
                        boxes[last].2.scale[axis] = extent;
                        boxes[i].2.scale = [0.; 3];
                        overrides.push((slot, None));
                    } else {
                        last = i;
                    }
                }
                boxes.retain(|b| b.2.scale[0] != 0.);
            }
            for (slot, _, p) in boxes {
                let original = nodes[slot as usize].world;
                if p.scale != original.scale || p.position != original.position {
                    overrides.push((slot, Some(p)));
                }
            }
        }
    }
    overrides.sort_unstable_by_key(|x| x.0);
    // eng_box_edit: a slot, then a position and a scale. A merged box has
    // a zero scale.
    let mut out = Vec::with_capacity(overrides.len() * 28);
    for (slot, pose) in overrides {
        nodes[slot as usize].baked = true;
        let (position, scale) = pose.map_or(([0.; 3], [0.; 3]), |p| (p.position, p.scale));
        out.extend(slot.to_le_bytes());
        out.extend(position.into_iter().chain(scale).flat_map(f32::to_le_bytes));
    }
    out
}

/// The tree, when no work can change its links.
pub(in super::super) struct Tree {
    pub compact: bool,
    pub boxes: Vec<u8>,
    pub nodes: Vec<u8>,
    pub locals: Vec<u8>,
    pub motion: Vec<u8>,
}

impl Tree {
    pub(in super::super) fn motion_index(&self, slot: u32) -> u32 {
        let start = slot as usize * 48 + 44;
        u32::from_le_bytes(self.nodes[start..start + 4].try_into().unwrap())
    }
}

pub(in super::super) fn initial_tree(module: &Module<'_>, runs: &mut MeshRuns) -> Option<Tree> {
    let engine = module.engine?;
    let parent = engine.parent?;
    let transform = engine.id(Known::Transform3d)?;
    let world = &module.world;
    if world.entities.is_empty() {
        return None;
    }
    // A transform writer can move every descendant, including meshes whose
    // own local transform is never written. Only omit storage of settled rows.
    let tables = module.pose_tables.as_ref();
    let mut nodes = vec![Node::default(); world.entities.len()];
    for (index, &id) in world.entities.iter().enumerate() {
        let location = world.location(id);
        nodes[index].moving = !module.commands.settled(location.table)
            || tables.is_none_or(|written| written[location.table]);
        nodes[index].writable = nodes[index].moving;
        // Hiding a branch reaches descendants through the same records.
        nodes[index].moving |= engine
            .id(Known::Visible)
            .is_some_and(|id| world.tables[location.table].contains(id));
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
    let boxes = bake_boxes(module, &mut nodes);
    mesh_runs(module, &nodes, runs);
    let mut data = vec![0; nodes.len() * 48];
    crate::native::codegen::data::fill_rows(&mut data, 48, |row, bytes| {
        let node = &nodes[row];
        for (field, value) in bytes.chunks_exact_mut(4).zip(pose_values(node.world)) {
            field.copy_from_slice(&value.to_le_bytes());
        }
        bytes[40..44].copy_from_slice(&(node.parent as u32).to_le_bytes());
        bytes[44..].copy_from_slice(&node.motion.to_le_bytes());
    });
    Some(Tree {
        compact,
        boxes,
        nodes: data,
        locals,
        motion,
    })
}

impl Gen<'_> {
    /// Define the baked tree tables. The engine writes nodes, locals and
    /// motion records in place.
    pub(in super::super) fn engine_tree(&mut self, tree: &Tree) {
        // Every record is made of four-byte fields.
        if !tree.boxes.is_empty() {
            self.table_global("eng_box_edits", U32, &tree.boxes, true);
        }
        self.table_global("eng_fixed_nodes", U32, &tree.nodes, false);
        if !tree.locals.is_empty() {
            self.table_global("eng_fixed_locals", U32, &tree.locals, false);
        }
        if !tree.motion.is_empty() {
            self.table_global("eng_fixed_motion", U32, &tree.motion, false);
        }
    }
}
