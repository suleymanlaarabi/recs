//! Choose render-only templates or independently addressable ECS rows.
use super::pose::Pose;
use crate::ir::{
    Constant, ConstantId, DeclarationKind, Engine, Hir, InstanceSet, Known, Match, QueryId,
    SceneFloat, StaticKey,
};
use crate::syntax::ast::Filter;
use std::collections::HashMap;
mod branches;
mod spatial;
use branches::Index;

#[derive(Clone, Copy)]
pub(super) struct Bloom {
    pub color: [u8; 3],
    pub intensity: f32,
}

impl Default for Bloom {
    fn default() -> Self {
        Self {
            color: [255; 3],
            intensity: 0.,
        }
    }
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
    /// The bounding sphere of a mesh of the program: its center, then its
    /// radius. A primitive fills its unit box and has none.
    pub bounds: [f32; 4],
    pub bloom: Bloom,
    pub casts: bool,
}

// Leaves of a group share one draw. Their radii stay within a factor of two
// so one level of detail suits them all.
pub(super) fn group(leaf: &Leaf) -> (usize, u64, i32, bool, bool) {
    (
        leaf.mesh,
        leaf.layers,
        radius(leaf).log2().ceil() as i32,
        leaf.casts,
        leaf.bloom.intensity > 0.,
    )
}

pub(super) fn radius(leaf: &Leaf) -> f32 {
    let [x, y, z] = leaf.pose.scale;
    if leaf.bounds[3] > 0. {
        return leaf.bounds[3] * x.abs().max(y.abs()).max(z.abs());
    }
    (x * x + y * y + z * z).sqrt() * 0.5
}

/// The distance from the root of a template that covers a leaf.
pub(super) fn reach(leaf: &Leaf) -> f32 {
    let [x, y, z, _] = leaf.bounds;
    let [a, b, c] = leaf.pose.scale;
    let [i, j, k, w] = leaf.pose.rotation;
    let (x, y, z) = (x * a, y * b, z * c);
    let cross = |(a, b, c), (x, y, z)| (b * z - c * y, c * x - a * z, a * y - b * x);
    let t: (f32, f32, f32) = cross((i, j, k), (x, y, z));
    let t = (2. * t.0, 2. * t.1, 2. * t.2);
    let u: (f32, f32, f32) = cross((i, j, k), t);
    let [px, py, pz] = leaf.pose.position;
    let center = [
        px + x + w * t.0 + u.0,
        py + y + w * t.1 + u.1,
        pz + z + w * t.2 + u.2,
    ];
    center.iter().map(|v| v * v).sum::<f32>().sqrt() + radius(leaf)
}

/// The meshes below one template root, in its local space.
pub(super) struct Cells<T = Vec<Leaf>> {
    pub leaves: T,
    pub anchors: Vec<crate::syntax::ast::DeclId>,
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
    if hir.instances.is_empty() && hir.engine.is_none() {
        return Ok(scene);
    }
    let mut rejected = Vec::new();
    let mut next = hir.declarations.len();
    let mut logical = next as u64;
    let mut index = Index::new(hir);
    index.fold_counts(hir);
    let mut ordinary = vec![true; next];
    for set in std::mem::take(&mut hir.instances) {
        ordinary[set.declarations.start as usize..set.declarations.end as usize].fill(false);
        let start = scene.cells.len();
        if !set
            .declarations
            .clone()
            .any(|id| index.observed(hir, id as usize))
            && plan(
                hir,
                &set,
                set.declarations.clone().map(|id| id as usize),
                None,
                None,
                &mut scene.cells,
            )
            .is_some()
        {
            for index in set.declarations {
                hir.declaration_info[index as usize].kind = DeclarationKind::Prefab;
            }
            continue;
        }
        // Planning may have emitted earlier roots before rejecting a later one.
        scene.cells.truncate(start);
        logical = logical.saturating_add(u64::from(set.count - 1) * set.declarations.len() as u64);
        if logical > u64::from(u32::MAX) {
            rejected.push(set.span);
            continue;
        }
        let ids = set
            .declarations
            .clone()
            .map(|id| id as usize)
            .collect::<Vec<_>>();
        index.extract(hir, &set, &ids, &mut scene.cells);
        let retained = ids
            .iter()
            .filter(|&&id| matches!(hir.declaration_info[id].kind, DeclarationKind::Entity))
            .count();
        if retained == 0 {
            continue;
        }
        let extra = (set.count as usize - 1) * retained;
        if next
            .checked_add(extra)
            .is_some_and(|n| n <= u32::MAX as usize)
            && let Some(batch) = super::rows::Batch::prepare(hir, &set, next)
        {
            for cells in &mut scene.cells[start..] {
                if let Some(&root) = cells.anchors.first() {
                    cells
                        .anchors
                        .extend((1..set.count as usize).map(|copy| batch.remap(root, copy)));
                }
            }
            scene.batches.push(batch);
            next += extra;
        } else {
            rejected.push(set.span);
        }
    }
    if rejected.is_empty() {
        let ids = (0..ordinary.len())
            .filter(|&id| {
                ordinary[id] && matches!(hir.declaration_info[id].kind, DeclarationKind::Entity)
            })
            .collect::<Vec<_>>();
        if let Some(&first) = ids.first()
            && hir.engine.is_some()
        {
            let set = InstanceSet {
                span: hir.declaration_info[first].span,
                declarations: 0..0,
                count: 1,
                ranges: Vec::new(),
                varying: Vec::new(),
            };
            index.extract(hir, &set, &ids, &mut scene.cells);
        }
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
fn observed(hir: &Hir, entity: usize, folded_counts: &std::collections::HashSet<usize>) -> bool {
    let engine = hir.engine.as_ref();
    let host_data = entries(hir, entity).any(|(_, entry)| match entry.key {
        StaticKey::Component(id) => engine.is_some_and(|engine| {
            engine
                .resources
                .get(&id)
                .is_some_and(|mask| mask & Engine::SYNC_MASK != 0)
                || [
                    engine.id(Known::Camera3d),
                    engine.id(Known::DirectionalLight),
                    engine.id(Known::SpatialSound),
                    engine.id(Known::Visible),
                    engine.id(Known::Text3d),
                ]
                .contains(&Some(id))
                || (engine.id(Known::AudioListener) == Some(id)
                    && engine
                        .id(Known::SpatialSound)
                        .is_some_and(|sound| Engine::can_have_component(hir, sound)))
                || engine.snapshot(id)
        }),
        StaticKey::Pair(id, _) => engine.is_some_and(|engine| engine.id(Known::View) == Some(id)),
    });
    host_data
        || (0..hir.queries.len()).any(|query| {
            !folded_counts.contains(&query) && matches(hir, QueryId(query as u32), entity)
        })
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

fn plan(
    hir: &Hir,
    set: &InstanceSet,
    indices: impl Iterator<Item = usize>,
    detached: Option<usize>,
    anchor: Option<usize>,
    output: &mut Vec<Cells>,
) -> Option<()> {
    let Some(engine) = &hir.engine else {
        return Some(());
    };
    let Some(transform) = engine.id(Known::Transform3d) else {
        return Some(());
    };
    let start = output.len();
    let mut nodes = HashMap::<usize, Node>::new();
    for index in indices {
        let mut local = None;
        let mut parent = None;
        let mut color = [255; 3];
        let mut layers = 1;
        let mut bloom = Bloom::default();
        let mut casts = true;
        let mut lights = Vec::new();
        let mut meshes = [false; Engine::PRIMITIVES.len()];
        let mut shape = None;
        for (entry, data) in entries(hir, index) {
            if anchor == Some(index) {
                break;
            }
            let varying = set.varying.binary_search_by_key(&entry, |v| v.entry).ok();
            let id = match data.key {
                StaticKey::Component(id) => id,
                StaticKey::Pair(id, target) => {
                    if Some(id) == engine.parent && detached != Some(index) {
                        parent = Some(target.index());
                    }
                    continue;
                }
            };
            if [
                engine.id(Known::Water),
                engine.id(Known::Trail),
                engine.id(Known::ParticleEmitter),
                engine.id(Known::ParticleVolume),
                engine.id(Known::ShelterBox),
                engine.id(Known::Fog),
                engine.id(Known::ContactShadow),
                engine.id(Known::Avatar),
                engine.id(Known::MeshData),
                engine.id(Known::MeshPose),
                engine.id(Known::Outline),
                engine.id(Known::ShapeOf),
            ]
            .contains(&Some(id))
                || engine.surface(id).is_some()
            {
                return None;
            }
            let role = engine.resources.contains_key(&id);
            if varying.is_some() && role && id != transform {
                return None;
            }
            if id == transform {
                local = Some((
                    varying,
                    Pose::read(&hir.constants, &hir.constant_fields, data.value?),
                ));
            } else if let Some(mesh) = engine.meshes.iter().position(|&mesh| mesh == Some(id)) {
                meshes[mesh] = true;
            } else if Some(id) == engine.id(Known::Shape) {
                shape = Some(engine.shape_of(&hir.constants, &hir.constant_fields, data.value?)?);
            } else if Some(id) == engine.id(Known::NoShadowCast) {
                casts = false;
            } else if [
                engine.id(Known::Color),
                engine.id(Known::RenderLayers),
                engine.id(Known::Bloom),
                engine.id(Known::PointLight),
                engine.id(Known::SpotLight),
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
                if Some(id) == engine.id(Known::Color) {
                    color = read_color(value);
                } else if Some(id) == engine.id(Known::RenderLayers) {
                    let Constant::Int(mask) = get(value, 0) else {
                        unreachable!()
                    };
                    layers = *mask as u64;
                } else if Some(id) == engine.id(Known::Bloom) {
                    let intensity = number(1);
                    if !(0. ..=16.).contains(&intensity) {
                        return None;
                    }
                    bloom = Bloom {
                        color: read_color(field(value, 0)),
                        intensity,
                    };
                } else {
                    let spot = Some(id) == engine.id(Known::SpotLight);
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
        let columns = local.and_then(|(index, _)| index.map(|i| &set.varying[i]));
        let node = match parent {
            None => {
                let mut cells = Cells {
                    leaves: Vec::new(),
                    anchors: anchor
                        .map(crate::syntax::ast::DeclId::from_index)
                        .into_iter()
                        .collect(),
                    lights: Vec::new(),
                    count: set.count,
                    root: pose,
                    columns: Default::default(),
                    expressions: Default::default(),
                    ranges: if anchor.is_some() {
                        Vec::new()
                    } else {
                        set.ranges.clone()
                    },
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
                let parent = nodes.get(&parent)?;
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
            for mesh in (0..meshes.len()).filter(|&mesh| meshes[mesh]).chain(shape) {
                if !finite {
                    return None;
                }
                if !node.pose.scale.contains(&0.) {
                    output[node.root].leaves.push(Leaf {
                        pose: pose?,
                        color,
                        layers,
                        mesh,
                        bounds: engine.sphere(mesh),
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
        nodes.insert(index, node);
    }
    for cells in &output[start..] {
        cells.validate(&cells.leaves)?;
    }
    if output[start..]
        .iter()
        .any(|cells| cells.leaves.is_empty() && cells.lights.is_empty())
    {
        let mut tail = output.split_off(start);
        tail.retain(|cells| !cells.leaves.is_empty() || !cells.lights.is_empty());
        output.extend(tail);
    }
    Some(())
}

#[derive(Default)]
pub(super) struct RenderPlan {
    pub templates: Vec<Vec<Leaf>>,
    pub sets: Vec<Cells<usize>>,
    pub trees: std::collections::BTreeMap<usize, spatial::Tree>,
}

// Hash and compare the same lossless representation. Placement, domain and
// light selection are independent of the immutable geometry.
#[derive(Clone, Eq, PartialEq, Hash)]
struct LeafKey {
    pose: [u32; 10],
    color: [u8; 3],
    layers: u64,
    mesh: usize,
    bloom: ([u8; 3], u32),
    casts: bool,
}

fn geometry(leaves: &[Leaf]) -> Vec<LeafKey> {
    leaves
        .iter()
        .map(|leaf| LeafKey {
            pose: fields(leaf.pose).map(f32::to_bits),
            color: leaf.color,
            mesh: leaf.mesh,
            layers: leaf.layers,
            bloom: (leaf.bloom.color, leaf.bloom.intensity.to_bits()),
            casts: leaf.casts,
        })
        .collect()
}

fn fields(pose: Pose) -> [f32; 10] {
    let [x, y, z] = pose.position;
    let [a, b, c, d] = pose.rotation;
    let [sx, sy, sz] = pose.scale;
    [x, y, z, a, b, c, d, sx, sy, sz]
}

impl RenderPlan {
    pub fn new(cells: Vec<Cells>) -> Self {
        let mut plan = Self::default();
        let mut templates = HashMap::new();
        let mut anchored = HashMap::<usize, usize>::new();
        let mut explicit = HashMap::<usize, usize>::new();
        for cells in cells {
            let Cells {
                leaves,
                anchors,
                lights,
                count,
                root,
                columns,
                expressions,
                ranges,
            } = cells;
            let template = *templates.entry(geometry(&leaves)).or_insert_with(|| {
                plan.templates.push(leaves);
                plan.templates.len() - 1
            });
            let set = Cells {
                leaves: template,
                anchors,
                lights,
                count,
                root,
                columns,
                expressions,
                ranges,
            };
            if !set.anchors.is_empty() {
                if let Some(&index) = anchored.get(&template)
                    && let Some(count) = plan.sets[index].count.checked_add(set.count)
                {
                    plan.sets[index].anchors.extend(set.anchors);
                    plan.sets[index].count = count;
                    continue;
                }
                anchored.insert(template, plan.sets.len());
            } else if set.lights.is_empty()
                && (set.irregular() || set.count == 1)
                && set.expressions.iter().all(Option::is_none)
            {
                if let Some(&index) = explicit.get(&template)
                    && plan.sets[index].append(&set)
                {
                    continue;
                }
                explicit.insert(template, plan.sets.len());
            }
            plan.sets.push(set);
        }
        for (i, set) in plan.sets.iter().enumerate() {
            if let Some(tree) = spatial::Tree::build(set, &plan.templates[set.leaves]) {
                plan.trees.insert(i, tree);
            }
        }
        plan
    }
}

impl Cells<usize> {
    fn append(&mut self, other: &Self) -> bool {
        let Some(count) = self.count.checked_add(other.count) else {
            return false;
        };
        let base = self.fields();
        let next = other.fields();
        for axis in 0..10 {
            if self.columns[axis].is_none()
                && other.columns[axis].is_none()
                && base[axis].to_bits() == next[axis].to_bits()
            {
                continue;
            }
            let col =
                self.columns[axis].get_or_insert_with(|| vec![base[axis]; self.count as usize]);
            if let Some(values) = &other.columns[axis] {
                col.extend_from_slice(values);
            } else {
                col.resize(count as usize, next[axis]);
            }
        }
        self.count = count;
        self.ranges.clear();
        true
    }
}

impl<T> Cells<T> {
    pub fn fields(&self) -> [f32; 10] {
        fields(self.root)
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
        self.ranges.is_empty() || self.columns.iter().any(Option::is_some)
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
    pub fn validate(&self, leaves: &[Leaf]) -> Option<()> {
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
        let finite_world = leaves.iter().all(|leaf| {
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
