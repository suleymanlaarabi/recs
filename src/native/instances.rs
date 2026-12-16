//! Entities of a scene loop that no program work can observe. They need no
//! ECS storage. Rendering reads one template and the pose of each root.
use super::pose::Pose;
use crate::ir::{Constant, DeclarationKind, Engine, Hir, InstanceSet, Match, QueryId, StaticKey};
use crate::syntax::ast::Filter;

pub(super) struct Leaf {
    pub pose: Pose,
    pub color: [u8; 3],
    pub layers: u64,
    pub mesh: usize,
}

/// The meshes below one template root, in its local space.
pub(super) struct Cells {
    pub leaves: Vec<Leaf>,
    pub count: u32,
    pub root: Pose,
    /// Columns for position, rotation and scale. Absent ones use the root.
    pub columns: [Option<Vec<f32>>; 10],
}

/// Remove every instance set from the initial world, or return `None` when
/// one of them needs individual entities.
pub(super) fn freeze(hir: &mut Hir) -> Option<Vec<Cells>> {
    let mut cells = Vec::new();
    for set in &hir.instances {
        let members = set.declarations.start as usize..set.declarations.end as usize;
        if members.clone().any(|index| observed(hir, index)) {
            return None;
        }
        plan(hir, set, &mut cells)?;
    }
    for set in std::mem::take(&mut hir.instances) {
        for index in set.declarations {
            // The representative only serves as a template from here on.
            hir.declaration_info[index as usize].kind = DeclarationKind::Prefab;
        }
    }
    Some(cells)
}

fn entries(hir: &Hir, index: usize) -> impl Iterator<Item = (u32, crate::ir::InitialEntry)> + '_ {
    hir.declarations[index]
        .initial_entries
        .clone()
        .map(|entry| (entry, hir.initial_entries[entry as usize]))
}

// Loop entities have no static name. A program can only obtain their handles
// from a query row. Without a match, no access or command can reach them.
fn observed(hir: &Hir, entity: usize) -> bool {
    let engine = hir.engine.as_ref();
    let host_data = entries(hir, entity).any(|(_, entry)| match entry.key {
        StaticKey::Component(id) => engine.is_some_and(|engine| {
            engine
                .resources
                .get(&id)
                .is_some_and(|mask| mask & Engine::SYNC_MASK != 0)
                || [engine.camera, engine.light].contains(&Some(id))
                || engine.snapshot(id)
        }),
        StaticKey::Pair(id, _) => engine.is_some_and(|engine| engine.view == Some(id)),
    });
    host_data || (0..hir.queries.len()).any(|query| matches(hir, QueryId(query as u32), entity))
}

// Excluded pairs, projections and unknown selectors count as matches.
fn matches(hir: &Hir, query: QueryId, entity: usize) -> bool {
    let terms = hir.queries[query.index()].terms.clone();
    let terms = &hir.terms[terms.start as usize..terms.end as usize];
    let anchor = hir.engine.as_ref().and_then(|engine| engine.anchor);
    if !terms.is_empty() && terms.iter().all(|term| Some(term.span) == anchor) {
        return false;
    }
    terms.iter().all(|term| {
        let (key, pair) = match term.selector {
            Match::Source => return true,
            Match::Component(id) => (id, false),
            Match::Pair { relation, .. } => (relation, true),
        };
        let present = entries(hir, entity).any(|(_, entry)| match entry.key {
            StaticKey::Component(id) => !pair && id == key,
            StaticKey::Pair(id, _) => pair && id == key,
        });
        let projection = matches!(
            hir.declaration_info[key.index()].kind,
            DeclarationKind::Projection
        );
        match term.filter {
            Filter::Required | Filter::Changed => present || projection,
            Filter::Excluded => !present || pair || projection,
            Filter::Optional => true,
        }
    })
}

struct Node {
    root: usize,
    pose: Pose,
    /// The pose of a parent keeps the axes of its root.
    aligned: bool,
}

fn plan(hir: &Hir, set: &InstanceSet, output: &mut Vec<Cells>) -> Option<()> {
    let first = set.declarations.start as usize;
    let Some(engine) = &hir.engine else {
        return Some(());
    };
    let Some(transform) = engine.transform else {
        return Some(());
    };
    let start = output.len();
    let mut nodes: Vec<Node> = Vec::with_capacity(set.declarations.len());
    let mut roots = Vec::new();
    for index in set.declarations.clone() {
        let index = index as usize;
        let mut local = None;
        let mut parent = None;
        let mut color = [255; 3];
        let mut layers = 1;
        let mut meshes = [false; Engine::PRIMITIVES.len()];
        for (entry, data) in entries(hir, index) {
            let varying = set.varying.iter().any(|value| value.entry == entry);
            let id = match data.key {
                StaticKey::Component(id) => id,
                StaticKey::Pair(id, target) => {
                    if Some(id) == engine.parent {
                        parent = Some(target.index().checked_sub(first)?);
                    }
                    continue;
                }
            };
            let role = engine.resources.contains_key(&id);
            if varying && role && id != transform {
                return None;
            }
            if id == transform {
                local = Some((
                    entry,
                    Pose::read(&hir.constants, &hir.constant_fields, data.value?),
                ));
            } else if let Some(mesh) = engine.meshes.iter().position(|&mesh| mesh == Some(id)) {
                meshes[mesh] = true;
            } else if role && let Some(value) = data.value {
                let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
                    return None;
                };
                let number = |offset: u32| {
                    let id = hir.constant_fields[(fields.start + offset) as usize];
                    match hir.constants[id.index()] {
                        Constant::Int(value) => Some(value as u64),
                        _ => None,
                    }
                };
                if fields.len() == 3 {
                    color = [number(0)? as u8, number(1)? as u8, number(2)? as u8];
                } else {
                    layers = number(0)?;
                }
            }
        }
        let pose = local.map_or_else(Pose::default, |(_, pose)| pose);
        let columns =
            local.and_then(|(entry, _)| set.varying.iter().find(|value| value.entry == entry));
        let node = match parent {
            None => {
                let mut cells = Cells {
                    leaves: Vec::new(),
                    count: set.count,
                    root: pose,
                    columns: Default::default(),
                };
                for (target, bits) in cells
                    .columns
                    .iter_mut()
                    .zip(columns.iter().flat_map(|value| &value.columns))
                {
                    if bits.iter().any(|&value| value != bits[0]) {
                        *target = Some(
                            bits.iter()
                                .map(|&value| f32::from_bits(value as u32))
                                .collect(),
                        );
                    }
                }
                output.push(cells);
                roots.push(local.is_some());
                Node {
                    root: output.len() - 1,
                    pose: Pose::default(),
                    aligned: true,
                }
            }
            Some(parent) => {
                if columns.is_some() {
                    return None;
                }
                let parent = nodes.get(parent)?;
                let cells = &output[parent.root];
                // Component-wise scale commutes with a rotation only when it
                // is uniform. Otherwise the template depends on the root.
                if !(parent.aligned || cells.uniform_scale()) {
                    return None;
                }
                Node {
                    root: parent.root,
                    pose: parent.pose.compose(pose)?,
                    aligned: parent.aligned && pose.rotation == [0., 0., 0., 1.],
                }
            }
        };
        if local.is_some() && layers != 0 {
            let finite = node
                .pose
                .position
                .iter()
                .chain(&node.pose.scale)
                .all(|v| v.is_finite());
            let pose = node.pose.normalized();
            for mesh in (0..meshes.len()).filter(|&mesh| meshes[mesh]) {
                if !finite {
                    return None;
                }
                if !node.pose.scale.contains(&0.) {
                    output[node.root].leaves.push(Leaf {
                        pose: pose?,
                        color,
                        layers,
                        mesh,
                    });
                }
            }
        }
        nodes.push(node);
    }
    for cells in &output[start..] {
        cells.validate()?;
    }
    output.retain(|cells| !cells.leaves.is_empty());
    Some(())
}

impl Cells {
    fn values(&self, axis: usize) -> impl Iterator<Item = f32> + '_ {
        let base = match axis {
            0..3 => self.root.position[axis],
            3..7 => self.root.rotation[axis - 3],
            _ => self.root.scale[axis - 7],
        };
        let column = self.columns[axis].as_deref().unwrap_or_default();
        let fixed = column.is_empty().then_some(base);
        column.iter().copied().chain(fixed)
    }

    /// An odd number of negative axes reverses triangle winding.
    pub fn mirrored(&self, row: usize) -> bool {
        (0..3)
            .map(|axis| {
                self.columns[axis + 7]
                    .as_ref()
                    .map_or(self.root.scale[axis], |column| column[row])
            })
            .product::<f32>()
            < 0.
    }

    fn uniform_scale(&self) -> bool {
        let axes = &self.columns[7..];
        if axes.iter().all(Option::is_none) {
            let [x, y, z] = self.root.scale;
            return x == y && y == z;
        }
        axes[0].is_some() && axes[0] == axes[1] && axes[1] == axes[2]
    }

    // Leave invalid poses to the ordinary path and its runtime errors.
    fn validate(&self) -> Option<()> {
        let finite = [0, 1, 2, 7, 8, 9]
            .into_iter()
            .all(|axis| self.values(axis).all(f32::is_finite));
        let nonzero = (7..10).all(|axis| self.values(axis).all(|value| value != 0.));
        let rotations = if self.columns[3..7].iter().all(Option::is_none) {
            self.root.normalized().is_some()
        } else {
            (0..self.count as usize).all(|row| {
                let rotation = std::array::from_fn(|axis| {
                    self.columns[axis + 3]
                        .as_ref()
                        .map_or(self.root.rotation[axis], |column| column[row])
                });
                Pose {
                    rotation,
                    ..Pose::default()
                }
                .normalized()
                .is_some()
            })
        };
        (finite && nonzero && rotations).then_some(())
    }
}
