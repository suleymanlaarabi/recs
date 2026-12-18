//! Choose render-only templates or independently addressable ECS rows.
use super::pose::Pose;
use crate::ir::{
    Constant, ConstantId, DeclarationKind, Engine, Hir, InstanceSet, Match, QueryId, SceneFloat,
    StaticKey,
};
use crate::syntax::ast::Filter;

#[derive(Clone, Copy, Default)]
pub(super) struct Bloom {
    pub color: [u8; 3],
    pub intensity: f32,
}

pub(super) struct LocalLight {
    pub pose: Pose,
    pub color: [u8; 3],
    pub intensity: f32,
    pub range: f32,
    pub priority: i32,
    pub angle: f32,
    pub volume: f32,
    pub shadows: bool,
    pub layers: u64,
}

pub(super) struct Leaf {
    pub pose: Pose,
    pub color: [u8; 3],
    pub layers: u64,
    pub mesh: usize,
    pub bloom: Bloom,
    pub casts: bool,
}

/// The meshes below one template root, in its local space.
pub(super) struct Cells {
    pub leaves: Vec<Leaf>,
    pub lights: Vec<LocalLight>,
    pub count: u32,
    pub root: Pose,
    /// Columns for position, rotation and scale. Absent ones use the root.
    pub columns: [Option<Vec<f32>>; 10],
    pub expressions: [Option<SceneFloat>; 10],
    pub ranges: Vec<(u32, u32)>,
}

/// Remove every instance set from the initial world, or return `None` when
/// one of them needs individual entities.
#[cfg(test)]
pub(super) fn freeze(hir: &mut Hir) -> Option<Vec<Cells>> {
    let scene = freeze_selected(hir).ok()?;
    scene.batches.is_empty().then_some(scene.cells)
}

#[derive(Default)]
pub(super) struct Scene {
    pub cells: Vec<Cells>,
    pub batches: Vec<super::rows::Batch>,
}

pub(super) fn freeze_selected(hir: &mut Hir) -> Result<Scene, Vec<crate::source::Span>> {
    let mut scene = Scene::default();
    let mut rejected = Vec::new();
    let mut next = hir.declarations.len();
    for set in std::mem::take(&mut hir.instances) {
        let start = scene.cells.len();
        if !set
            .declarations
            .clone()
            .any(|id| observed(hir, id as usize))
            && plan(hir, &set, &mut scene.cells).is_some()
        {
            for index in set.declarations {
                hir.declaration_info[index as usize].kind = DeclarationKind::Prefab;
            }
            continue;
        }
        // Planning may have emitted earlier roots before rejecting a later one.
        scene.cells.truncate(start);
        let extra = (set.count as usize - 1) * set.declarations.len();
        if next + extra <= u32::MAX as usize
            && let Some(batch) = super::rows::Batch::prepare(hir, &set, next)
        {
            scene.batches.push(batch);
            next += extra;
        } else {
            rejected.push(set.span);
        }
    }
    if rejected.is_empty() {
        Ok(scene)
    } else {
        Err(rejected)
    }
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
    for index in set.declarations.clone() {
        let index = index as usize;
        let mut local = None;
        let mut parent = None;
        let mut color = [255; 3];
        let mut layers = 1;
        let mut bloom = Bloom::default();
        let mut casts = true;
        let mut lights = Vec::new();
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
            if Some(id) == engine.water || Some(id) == engine.trail || Some(id) == engine.particles
            {
                return None;
            }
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
            } else if Some(id) == engine.no_shadow_cast {
                casts = false;
            } else if [
                engine.color,
                engine.layers,
                engine.bloom,
                engine.point_light,
                engine.spot_light,
            ]
            .contains(&Some(id))
            {
                let field = |value, offset: usize| {
                    let Constant::Record { fields, .. } = &hir.constants[ConstantId::index(value)]
                    else {
                        unreachable!();
                    };
                    hir.constant_fields[fields.start as usize + offset]
                };
                let get = |value, offset| &hir.constants[field(value, offset).index()];
                let read_color = |value| {
                    std::array::from_fn(|axis| match get(value, axis) {
                        Constant::Int(byte) => *byte as u8,
                        _ => unreachable!(),
                    })
                };
                let value = data.value?;
                let number = |offset| match get(value, offset) {
                    Constant::F32(number) => *number,
                    _ => unreachable!(),
                };
                if Some(id) == engine.color {
                    color = read_color(value);
                } else if Some(id) == engine.layers {
                    let Constant::Int(mask) = get(value, 0) else {
                        unreachable!()
                    };
                    layers = *mask as u64;
                } else if Some(id) == engine.bloom {
                    let intensity = number(1);
                    if !(0. ..=16.).contains(&intensity) {
                        return None;
                    }
                    bloom = Bloom {
                        color: read_color(field(value, 0)),
                        intensity,
                    };
                } else {
                    let spot = Some(id) == engine.spot_light;
                    let Constant::Int(priority) = get(value, 3) else {
                        unreachable!()
                    };
                    let light = LocalLight {
                        pose: Pose::default(),
                        color: read_color(field(value, 0)),
                        intensity: number(1),
                        range: number(2),
                        priority: *priority as i32,
                        volume: if spot { number(6) } else { 0. },
                        angle: if spot { number(4) } else { 0. },
                        shadows: spot && matches!(get(value, 5), Constant::Bool(true)),
                        layers: 0,
                    };
                    if !light.intensity.is_finite()
                        || light.intensity < 0.
                        || !light.range.is_finite()
                        || light.range <= 0.
                        || !(0.0..=1.0).contains(&light.volume)
                        || spot && !(light.angle > 0. && light.angle < 180.)
                    {
                        return None;
                    }
                    lights.push(light);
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
                    lights: Vec::new(),
                    count: set.count,
                    root: pose,
                    columns: Default::default(),
                    expressions: Default::default(),
                    ranges: set.ranges.clone(),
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
                for (target, expr) in cells
                    .expressions
                    .iter_mut()
                    .zip(columns.iter().flat_map(|value| &value.expressions))
                {
                    if !matches!(expr.expression, crate::ir::SceneExpr::Constant(_)) {
                        *target = Some(expr.clone());
                    }
                }
                output.push(cells);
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
                        bloom,
                        casts,
                    });
                }
            }
            for mut light in lights {
                if !finite {
                    return None;
                }
                light.pose = pose?;
                light.layers = layers;
                output[node.root].lights.push(light);
            }
        }
        nodes.push(node);
    }
    for cells in &output[start..] {
        cells.validate()?;
    }
    output.retain(|cells| !cells.leaves.is_empty() || !cells.lights.is_empty());
    Some(())
}

impl Cells {
    pub fn fields(&self) -> [f32; 10] {
        let [x, y, z] = self.root.position;
        let [a, b, c, d] = self.root.rotation;
        let [sx, sy, sz] = self.root.scale;
        [x, y, z, a, b, c, d, sx, sy, sz]
    }

    fn values(&self, axis: usize) -> impl Iterator<Item = f32> + '_ {
        let fixed = self.fields()[axis];
        self.columns[axis]
            .iter()
            .flatten()
            .copied()
            .chain(self.expressions[axis].iter().flat_map(|expr| expr.bounds))
            .chain(
                (self.columns[axis].is_none() && self.expressions[axis].is_none()).then_some(fixed),
            )
    }

    pub fn irregular(&self) -> bool {
        self.columns.iter().any(Option::is_some)
    }

    /// Either winding can occur when the range proof cannot determine the sign.
    pub fn mirrored(&self) -> bool {
        if self.irregular() {
            return (0..self.count as usize).any(|row| {
                (0..3)
                    .filter(|&axis| {
                        self.columns[axis + 7]
                            .as_ref()
                            .map_or(self.root.scale[axis], |c| c[row])
                            < 0.
                    })
                    .count()
                    % 2
                    == 1
            });
        }
        (7..10)
            .filter(|&axis| self.values(axis).any(|v| v < 0.))
            .count()
            % 2
            == 1
    }

    fn uniform_scale(&self) -> bool {
        let axes = &self.columns[7..];
        let exprs = &self.expressions[7..];
        if exprs.iter().any(Option::is_some) {
            return exprs[0].is_some() && exprs[0] == exprs[1] && exprs[1] == exprs[2];
        }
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
        let nonzero = (7..10).all(|axis| {
            self.values(axis).all(|value| value != 0.)
                && self.expressions[axis].as_ref().is_none_or(|expr| {
                    let [lo, hi] = expr.bounds;
                    lo > 0. || hi < 0.
                })
        });
        let rotations = if self.expressions[3..7].iter().any(Option::is_some) {
            // Prove the quaternion norm remains normal before normalizing it.
            let (mut min, mut max) = (0., 0.);
            for axis in 3..7 {
                let [lo, hi] = self.expressions[axis]
                    .as_ref()
                    .map_or([self.fields()[axis]; 2], |expr| expr.bounds);
                let closest = if lo <= 0. && hi >= 0. {
                    0.
                } else {
                    lo.abs().min(hi.abs())
                };
                let farthest = lo.abs().max(hi.abs());
                min += closest * closest;
                max += farthest * farthest;
            }
            min.sqrt().is_normal() && max.is_finite()
        } else if self.columns[3..7].iter().all(Option::is_none) {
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
        // Template composition must also keep the expanded world poses finite.
        let max_scale = (7..10)
            .map(|axis| self.values(axis).map(f32::abs).fold(0., f32::max))
            .fold(0., f32::max);
        let max_position = (0..3)
            .map(|axis| self.values(axis).map(f32::abs).fold(0., f32::max))
            .fold(0., f32::max);
        let finite_world = self.leaves.iter().all(|leaf| {
            let max = f64::from(f32::MAX);
            let scale = f64::from(max_scale);
            let offset = leaf
                .pose
                .position
                .iter()
                .map(|&x| f64::from(x).abs())
                .sum::<f64>();
            let largest = leaf
                .pose
                .scale
                .iter()
                .map(|&x| f64::from(x).abs())
                .fold(0., f64::max);
            // Bound the offset rotated by a normalized quaternion, with room
            // for rounding during each product and addition.
            f64::from(max_position) + offset * scale * 2. <= max && largest * scale <= max
        });
        (finite && nonzero && rotations && finite_world).then_some(())
    }
}
