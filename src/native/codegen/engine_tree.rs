//! Bake immutable parent links and initial local/world poses into the executable.
use super::super::low::Module;
use crate::ir::{Constant, ConstantId, StaticKey};
use std::fmt::Write;

#[derive(Clone, Copy)]
struct Pose {
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        }
    }
}

impl Pose {
    fn read(module: &Module<'_>, value: ConstantId) -> Self {
        let field = |id: ConstantId, offset: usize| {
            let Constant::Record { fields, .. } = &module.constants[id.index()] else {
                unreachable!()
            };
            module.constant_fields[fields.start as usize + offset]
        };
        let number = |vector, axis| {
            let Constant::F32(value) = module.constants[field(field(value, vector), axis).index()]
            else {
                unreachable!()
            };
            value
        };
        Self {
            position: std::array::from_fn(|i| number(0, i)),
            rotation: std::array::from_fn(|i| number(1, i)),
            scale: std::array::from_fn(|i| number(2, i)),
        }
    }

    // Match eng_compose. Rotate the scaled offset with the unit quaternion.
    fn compose(self, local: Self) -> Option<Self> {
        let norm = self.rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_normal() {
            return None;
        }
        let [x, y, z, w] = self.rotation.map(|v| v / norm);
        let [a, b, c, d] = local.rotation;
        let [u, v, t] = std::array::from_fn(|i| self.scale[i] * local.position[i]);
        let offset = [
            (1. - 2. * (y * y + z * z)) * u + 2. * (x * y - z * w) * v + 2. * (x * z + y * w) * t,
            2. * (x * y + z * w) * u + (1. - 2. * (x * x + z * z)) * v + 2. * (y * z - x * w) * t,
            2. * (x * z - y * w) * u + 2. * (y * z + x * w) * v + (1. - 2. * (x * x + y * y)) * t,
        ];
        Some(Self {
            position: std::array::from_fn(|i| self.position[i] + offset[i]),
            rotation: [
                w * a + x * d + y * c - z * b,
                w * b - x * c + y * d + z * a,
                w * c + x * b - y * a + z * d,
                w * d - x * a - y * b - z * c,
            ],
            scale: std::array::from_fn(|i| self.scale[i] * local.scale[i]),
        })
    }

    fn emit(self, out: &mut String) -> Option<()> {
        out.push('{');
        for values in [&self.position[..], &self.rotation, &self.scale] {
            out.push('{');
            for v in values {
                if !v.is_finite() {
                    return None;
                }
                write!(out, "{v:?}f,").unwrap();
            }
            out.push_str("},");
        }
        out.push('}');
        Some(())
    }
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
            nodes[index].local = Pose::read(module, column.values[location.row as usize]);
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
    let mut out = String::from("static eng_node eng_fixed_nodes[ENG_FIXED_NODES] = {\n");
    for node in nodes {
        out.push('{');
        node.local.emit(&mut out)?;
        out.push(',');
        node.world.emit(&mut out)?;
        writeln!(
            out,
            ", {}, {}, {}, 0, false, true}},",
            node.parent, node.child, node.sibling
        )
        .unwrap();
    }
    out.push_str("};\n");
    Some(out)
}
