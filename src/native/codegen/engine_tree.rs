//! Bake immutable parent links and initial local/world poses into the executable.
use super::super::low::Module;
use crate::ir::StaticKey;
use crate::native::pose::Pose;

/// Append the node in the layout of `eng_node`.
fn write_node(node: &Node, output: &mut Vec<u8>) -> Option<()> {
    for pose in [node.local, node.world] {
        for value in [&pose.position[..], &pose.rotation, &pose.scale].concat() {
            if !value.is_finite() {
                return None;
            }
            output.extend(value.to_le_bytes());
        }
    }
    for link in [node.parent, node.child, node.sibling] {
        output.extend((link as u32).to_le_bytes());
    }
    let (consumers, queued, initialized) = (0, 0, 1);
    output.extend([consumers, queued, initialized, 0]);
    Some(())
}

#[derive(Default, Clone)]
struct Node {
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
    let mut nodes = vec![Node::default(); world.entities.len()];
    for (index, &id) in world.entities.iter().enumerate() {
        let location = world.location(id);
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
            nodes[parent - 1].world.compose(nodes[i].local)?
        };
        let mut child = nodes[i].child;
        while child != 0 {
            pending.push(child - 1);
            child = nodes[child - 1].sibling;
        }
    }
    let mut data = Vec::with_capacity(nodes.len() * 96);
    for node in &nodes {
        write_node(node, &mut data)?;
    }
    let mut out = String::from("_Static_assert(sizeof(eng_node) == 96, \"node layout\");\n");
    super::data::table(
        &mut out,
        "",
        "eng_node",
        "eng_fixed_nodes",
        nodes.len(),
        &data,
    );
    Some(out)
}
