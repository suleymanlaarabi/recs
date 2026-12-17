//! Bake immutable parent links and initial local/world poses into the executable.
use super::super::low::Module;
use crate::ir::StaticKey;
use crate::native::pose::Pose;

fn write_pose(pose: Pose, output: &mut Vec<u8>) -> Option<()> {
    for value in pose.position.into_iter().chain(pose.rotation).chain(pose.scale) {
        if !value.is_finite() { return None; }
        output.extend(value.to_le_bytes());
    }
    Some(())
}

#[derive(Default, Clone)]
struct Node {
    moving: bool,
    local: Pose,
    world: Pose,
    parent: usize,
    child: usize,
    sibling: usize,
}

pub(super) fn initial_tree(module: &Module<'_>) -> Option<String> {
    let engine = module.engine?;
    let parent = engine.parent?;
    let transform = engine.transform?;
    let world = &module.world;
    if world.entities.is_empty() {
        return None;
    }
    // A transform writer can move every descendant, including meshes whose
    // own local transform is never written. Only omit storage with stable membership.
    let tables = module.pose_tables.as_ref().filter(|_| module.commands.fixed_membership(transform));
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
    let mut data = Vec::with_capacity(nodes.len() * 48);
    let mut motion = Vec::new();
    for node in &nodes {
        write_pose(node.world, &mut data)?;
        data.extend((node.parent as u32).to_le_bytes());
        let index = if node.moving {
            write_pose(node.local, &mut motion)?;
            motion.extend((node.child as u32).to_le_bytes());
            motion.extend((node.sibling as u32).to_le_bytes());
            motion.extend([0, 0, 0, 0]);
            (motion.len() / 52) as u32
        } else { 0 };
        data.extend(index.to_le_bytes());
    }
    let mut out = String::new();
    super::data::table(&mut out, "", "eng_node", "eng_fixed_nodes", nodes.len(), &data);
    if motion.is_empty() {
        out.push_str("#define eng_fixed_motion NULL\n");
    } else {
        super::data::table(&mut out, "", "eng_motion", "eng_fixed_motion", motion.len() / 52, &motion);
    }
    Some(out)
}
