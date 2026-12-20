//! Emit shared render templates and specialized root pose evaluators.
use super::cg::*;
use super::{Gen, Value};
use crate::ir::{Engine, SceneExpr, SceneFloat};
use crate::native::instances::{Cells, group, radius};
use crate::native::pose::Pose;
use crate::syntax::ast::Binary;
use llvm_sys::core::LLVMConstInBoundsGEP2;

fn linear(byte: u8) -> f32 {
    let channel = f64::from(byte) / 255.;
    if channel <= 0.04045 {
        (channel / 12.92) as f32
    } else {
        ((channel + 0.055) / 1.055).powf(2.4) as f32
    }
}

fn half(value: f32) -> u32 {
    if value < f32::from_bits(0x3880_0000) {
        return (value * 16_777_216.).round_ties_even() as u32;
    }
    (value.to_bits() + 0x1000 - (112 << 23)) >> 13
}

fn half_pair(first: f32, second: f32) -> u32 {
    half(first) | (half(second) << 16)
}

fn floats(out: &mut Vec<u8>, values: &[f32]) {
    out.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

impl Gen<'_> {
    /// A constant `eng_pose`.
    pub(super) fn const_pose(&self, pose: &Pose) -> V {
        let vec = self.named("eng_vec");
        let quat = self.named("eng_quat");
        let floats = |g: &Self, values: &[f32]| -> Vec<Value> {
            values.iter().map(|&v| g.f32(v).v).collect()
        };
        let position = self.const_struct(vec, &mut floats(self, &pose.position));
        let rotation = self.const_struct(quat, &mut floats(self, &pose.rotation));
        let scale = self.const_struct(vec, &mut floats(self, &pose.scale));
        let ty = self.named("eng_pose");
        V {
            v: self.const_struct(ty, &mut [position, rotation, scale]),
            t: ty,
        }
    }

    /// The constant address `bytes` past a global.
    fn const_offset(&self, place: L, bytes: u64) -> V {
        let v = unsafe {
            let mut index = [self.i64(bytes as i64).v];
            LLVMConstInBoundsGEP2(self.o.int(8), place.p, index.as_mut_ptr(), 1)
        };
        V { v, t: PVOID }
    }

    fn scene_float(&mut self, value: &SceneFloat, lo: V) -> V {
        match &value.expression {
            SceneExpr::Constant(value) => self.f32(*value),
            SceneExpr::Index(axis, negative) => {
                let index = self.load(self.index(lo, self.u32(*axis as u64)));
                if *negative {
                    let wide = self.convert(index, I64);
                    let negated = self.neg(wide);
                    self.convert(negated, F32)
                } else {
                    self.convert(index, F32)
                }
            }
            SceneExpr::Negate(input) => {
                let v = self.scene_float(input, lo);
                self.neg(v)
            }
            SceneExpr::Binary(op, left, right) => {
                let a = self.scene_float(left, lo);
                let b = self.scene_float(right, lo);
                self.arith(Self::scene_op(*op), a, b)
            }
        }
    }

    fn scene_op(op: Binary) -> Arith {
        match op {
            Binary::Add => Arith::Add,
            Binary::Subtract => Arith::Sub,
            Binary::Multiply => Arith::Mul,
            Binary::Divide => Arith::Div,
            _ => unreachable!("checked scene expression"),
        }
    }

    // The compiler proves that every intermediate is finite and that division
    // intervals exclude zero. Use the same f32 operations for bounds and poses.
    fn scene_interval(&mut self, value: &SceneFloat, lo: V, hi: V) -> (V, V) {
        match &value.expression {
            SceneExpr::Constant(value) => (self.f32(*value), self.f32(*value)),
            SceneExpr::Index(axis, negative) => {
                let axis = self.u32(*axis as u64);
                let low = self.load(self.index(lo, axis));
                let high = self.load(self.index(hi, axis));
                if *negative {
                    let negate = |g: &mut Self, v: V| {
                        let wide = g.convert(v, I64);
                        let negated = g.neg(wide);
                        g.convert(negated, F32)
                    };
                    (negate(self, high), negate(self, low))
                } else {
                    (self.convert(low, F32), self.convert(high, F32))
                }
            }
            SceneExpr::Negate(input) => {
                let (a, b) = self.scene_interval(input, lo, hi);
                (self.neg(b), self.neg(a))
            }
            SceneExpr::Binary(op, left, right) => {
                let (a_lo, a_hi) = self.scene_interval(left, lo, hi);
                let (b_lo, b_hi) = self.scene_interval(right, lo, hi);
                match op {
                    Binary::Add => (self.add(a_lo, b_lo), self.add(a_hi, b_hi)),
                    Binary::Subtract => (self.sub(a_lo, b_hi), self.sub(a_hi, b_lo)),
                    _ => {
                        let op = Self::scene_op(*op);
                        let corners = [
                            self.arith(op, a_lo, b_lo),
                            self.arith(op, a_lo, b_hi),
                            self.arith(op, a_hi, b_lo),
                            self.arith(op, a_hi, b_hi),
                        ];
                        self.interval_corners(corners)
                    }
                }
            }
        }
    }

    fn interval_corners(&mut self, [a, b, c, d]: [V; 4]) -> (V, V) {
        let lower_ab = self.select(self.lt(a, b), a, b);
        let lower_cd = self.select(self.lt(c, d), c, d);
        let upper_ab = self.select(self.gt(a, b), a, b);
        let upper_cd = self.select(self.gt(c, d), c, d);
        (
            self.select(self.lt(lower_ab, lower_cd), lower_ab, lower_cd),
            self.select(self.gt(upper_ab, upper_cd), upper_ab, upper_cd),
        )
    }

    /// The domain table and the specialized pose and bounds evaluators of
    /// one regular set. Returns the pose and bounds function addresses.
    fn cells_program(&mut self, index: usize, cells: &Cells<usize>) -> (L, V, V) {
        let domain: Vec<u8> = cells
            .ranges
            .iter()
            .flat_map(|&(lo, end)| [lo, end - 1])
            .flat_map(u32::to_le_bytes)
            .collect();
        let domain = self.table_global(&format!("eng_domain{index}"), U32, &domain, true);
        let pu32 = self.ptr(U32);
        let pf32 = self.ptr(F32);
        let mut pose = self.null(PVOID);
        if cells.expressions.iter().any(Option::is_some) {
            let name = format!("eng_pose{index}");
            self.func(&name, VOID, &[pu32, pf32], 0);
            let fields = cells.fields();
            let expressions = cells.expressions.clone();
            self.define(&name, &["lo", "out"], |g| {
                let lo = g.get("lo");
                let out = g.get("out");
                // eng_pose is ten consecutive floats.
                for axis in 0..10 {
                    let value = match &expressions[axis] {
                        Some(value) => g.scene_float(value, lo),
                        None => g.f32(fields[axis]),
                    };
                    g.store(g.index(out, g.u32(axis as u64)), value);
                }
            });
            pose = self.fn_addr(&name);
        }
        let mut bounds = self.null(PVOID);
        if cells.expressions[..3].iter().any(Option::is_some) {
            let name = format!("eng_bounds{index}");
            self.func(&name, VOID, &[pu32, pu32, pf32], 0);
            let base = cells.root.position;
            let expressions = cells.expressions.clone();
            self.define(&name, &["lo", "hi", "out"], |g| {
                let lo = g.get("lo");
                let hi = g.get("hi");
                let out = g.get("out");
                for axis in 0..3 {
                    let (low, high) = match &expressions[axis] {
                        Some(value) => g.scene_interval(value, lo, hi),
                        None => (g.f32(base[axis]), g.f32(base[axis])),
                    };
                    g.store(g.index(out, g.u32(2 * axis as u64)), low);
                    g.store(g.index(out, g.u32(2 * axis as u64 + 1)), high);
                }
            });
            bounds = self.fn_addr(&name);
        }
        (domain, pose, bounds)
    }

    /// Define the template leaves, groups, local lights and sets.
    pub(super) fn engine_cells(&mut self, indexed: bool, tree: Option<&super::engine_tree::Tree>) {
        let module = self.module;
        let effects = module.engine_effects;
        let plan = &module.engine_cells;
        let sets = &plan.sets;
        if sets.is_empty() {
            return;
        }
        let mut leaves = Vec::new();
        let mut groups = Vec::new();
        let mut lights = Vec::new();
        let mut light_count = 0u32;
        // Leaf zero is the identity used by individual instances.
        let (mut leaf_count, mut group_count) = (1u32, 0u32);
        let mut ranges = Vec::new();
        for template in &plan.templates {
            let mut sorted: Vec<_> = template.iter().collect();
            sorted.sort_by_key(|leaf| group(leaf));
            let mut bounds = 0f32;
            let first_group = group_count;
            for chunk in sorted.chunk_by(|a, b| group(a) == group(b)) {
                let largest = chunk.iter().map(|leaf| radius(leaf)).fold(0., f32::max);
                // eng_group: first, count, layers, radius, mesh, casts, bloom.
                groups.extend(leaf_count.to_le_bytes());
                groups.extend((chunk.len() as u32).to_le_bytes());
                groups.extend(chunk[0].layers.to_le_bytes());
                groups.extend(largest.to_le_bytes());
                groups.extend([
                    chunk[0].mesh as u8,
                    chunk[0].casts.into(),
                    (chunk[0].bloom.intensity > 0.).into(),
                    0,
                ]);
                for leaf in chunk {
                    let [x, y, z] = leaf.pose.position;
                    bounds = bounds.max((x * x + y * y + z * z).sqrt() + radius(leaf));
                    leaves.push(*leaf);
                }
                leaf_count += chunk.len() as u32;
                group_count += 1;
            }
            let mirrored = template
                .iter()
                .any(|leaf| leaf.pose.scale.iter().product::<f32>() < 0.);
            ranges.push((first_group, group_count, bounds, mirrored));
        }
        let mut routes = Vec::new();
        let mut axes = Vec::new();
        // Sets refer to tables defined after them: collect their fields first.
        struct Row {
            fields: Vec<(&'static str, V)>,
            columns: [Option<usize>; 10],
            anchors: Option<usize>,
        }
        let mut rows = Vec::new();
        for (index, cells) in sets.iter().enumerate() {
            let (first_group, last_group, bounds, leaf_mirror) = ranges[cells.leaves];
            let bounds = if cells.anchors.is_empty() {
                bounds
            } else {
                // Cover rounding of the rotated offset and the summed extent.
                (bounds * (1. + 32. * f32::EPSILON)).next_up()
            };
            let mirrored = leaf_mirror || (cells.anchors.is_empty() && cells.mirrored());
            let mut fields = vec![
                ("count", self.u32(cells.count.into())),
                ("first_group", self.u32(first_group.into())),
                ("last_group", self.u32(last_group.into())),
                ("radius", self.f32(bounds)),
                ("mirrored", self.bool(mirrored)),
                ("root", self.const_pose(&cells.root)),
            ];
            let mut columns = [None; 10];
            for (slot, column) in cells.columns.iter().enumerate() {
                if let Some(column) = column {
                    columns[slot] = Some(axes.len());
                    axes.extend(column.iter().flat_map(|v| v.to_le_bytes()));
                }
            }
            let mut anchors = None;
            let layers = plan.templates[cells.leaves]
                .iter()
                .fold(0u64, |mask, leaf| mask | leaf.layers);
            fields.push(("layers", self.u64(layers)));
            let caster_layers = plan.templates[cells.leaves]
                .iter()
                .filter(|leaf| leaf.casts)
                .fold(0u64, |mask, leaf| mask | leaf.layers);
            fields.push(("caster_layers", self.u64(caster_layers)));
            if indexed {
                if !cells.anchors.is_empty() {
                    anchors = Some(routes.len());
                }
                fields.push(("first_anchor", self.u32(routes.len() as u64)));
                if let Some(tree) = plan.trees.get(&index) {
                    let data = tree.pack();
                    let count = data.len() / 40;
                    let node = self.table_global(&format!("eng_spatial{index}"), U32, &data, true);
                    let ordinals: Vec<u8> =
                        tree.rows.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let ordinals =
                        self.table_global(&format!("eng_ordinals{index}"), U32, &ordinals, true);
                    fields.push((
                        "tree",
                        V {
                            v: node.p,
                            t: PVOID,
                        },
                    ));
                    fields.push((
                        "ordinals",
                        V {
                            v: ordinals.p,
                            t: PVOID,
                        },
                    ));
                    fields.push(("base", self.u32(count as u64)));
                } else if cells.anchors.len() >= 16 {
                    let base = cells.anchors.len().div_ceil(8).next_power_of_two() as u64;
                    let volume = self.array(U32, 7);
                    let volumes = self.array(volume, 2 * base);
                    let dynamic = self.global(&format!("eng_dynamic{index}"), volumes, None);
                    let marks = self.array(U8, 2 * base);
                    let dirty = self.global(&format!("eng_dirty_nodes{index}"), marks, None);
                    fields.push(("base", self.u32(base)));
                    fields.push((
                        "dynamic",
                        V {
                            v: dynamic.p,
                            t: PVOID,
                        },
                    ));
                    fields.push((
                        "dirty",
                        V {
                            v: dirty.p,
                            t: PVOID,
                        },
                    ));
                }
                for (row, &id) in cells.anchors.iter().enumerate() {
                    routes.push((module.world.location(id).index, index as u32, row as u32));
                }
            }
            if effects & Engine::LOCAL_LIGHTS != 0 {
                let mut light_radius = 0f32;
                let mut light_range = 0f32;
                let mut light_layers = 0;
                let first_light = light_count;
                for light in &cells.lights {
                    light_layers |= light.layers;
                    let [x, y, z] = light.pose.position;
                    light_radius = light_radius.max(x.hypot(y).hypot(z));
                    light_range = light_range.max(light.range);
                    let color = light.color.map(|byte| linear(byte) * light.intensity);
                    let energy = color.into_iter().fold(0., f32::max);
                    let [x, y, z, w] = light.pose.rotation;
                    let (direction, outer, blend) = if light.angle > 0. {
                        let half_angle = f64::from(light.angle).to_radians() * 0.5;
                        (
                            [
                                -2. * (x * z + w * y),
                                -2. * (y * z - w * x),
                                2. * (x * x + y * y) - 1.,
                            ],
                            half_angle.cos() as f32,
                            (1. / ((0.8 * half_angle).cos() - half_angle.cos()).max(1e-10)) as f32,
                        )
                    } else {
                        ([0.; 3], 0., 0.)
                    };
                    // eng_local_light, 88 bytes.
                    floats(&mut lights, &light.pose.position);
                    floats(&mut lights, &direction);
                    floats(&mut lights, &color);
                    floats(
                        &mut lights,
                        &[light.range, light.angle, outer, blend, energy],
                    );
                    lights.extend(0u64.to_le_bytes());
                    lights.extend(light.layers.to_le_bytes());
                    lights.extend(light.priority.to_le_bytes());
                    lights.extend([light.shadows.into(), 0, 0, 0]);
                    lights.extend(light.volume.to_le_bytes());
                    lights.extend([0; 4]);
                    light_count += 1;
                }
                fields.push(("first_light", self.u32(first_light.into())));
                fields.push(("last_light", self.u32(light_count.into())));
                fields.push(("light_radius", self.f32(light_radius)));
                fields.push(("light_range", self.f32(light_range)));
                fields.push(("light_layers", self.u64(light_layers)));
            }
            if !cells.irregular() {
                let (domain, pose, bounds) = self.cells_program(index, cells);
                let scale = (0..3)
                    .map(|axis| {
                        cells.expressions[7 + axis]
                            .as_ref()
                            .map_or(cells.root.scale[axis].abs(), |expr| {
                                expr.bounds[0].abs().max(expr.bounds[1].abs())
                            })
                    })
                    .fold(0., f32::max);
                fields.push(("dimensions", self.u8(cells.ranges.len() as u64)));
                fields.push((
                    "domain",
                    V {
                        v: domain.p,
                        t: PVOID,
                    },
                ));
                fields.push(("pose", pose));
                fields.push(("bounds", bounds));
                fields.push(("max_scale", self.f32(scale)));
            }
            rows.push(Row {
                fields,
                columns,
                anchors,
            });
        }
        let mut anchor_table = None;
        if !routes.is_empty() {
            let slots: Vec<u8> = routes.iter().flat_map(|r| r.0.to_le_bytes()).collect();
            anchor_table = Some(self.table_global("eng_anchors", U32, &slots, true));
            // Match eng_node.motion (one-based). Only movable nodes have
            // a motion record in a baked tree. No per-update slot search.
            let mut data = Vec::new();
            for (slot, set, row) in routes {
                let motion = tree.map_or_else(|| slot + 1, |tree| tree.motion_index(slot));
                if motion == 0 {
                    continue;
                }
                let end = motion as usize * 8;
                if data.len() < end {
                    data.resize(end, 0);
                }
                data[end - 8..end - 4].copy_from_slice(&set.to_le_bytes());
                data[end - 4..end].copy_from_slice(&row.to_le_bytes());
            }
            self.table_global("eng_routes", U32, &data, true);
        }
        let axes = (!axes.is_empty()).then(|| self.table_global("eng_axes", U8, &axes, true));
        // Group order is fixed before packing, so workers need no shared
        // append cursor. The zero tail of a bloom record is GPU padding.
        let bloom = effects & Engine::BLOOM != 0;
        let stride = if bloom { 64 } else { 48 };
        let mut items = vec![0; stride * leaves.len().max(1)];
        super::super::data::fill_rows(&mut items[..stride * leaves.len()], stride, |i, out| {
            let leaf = leaves[i];
            let [r, g, b] = leaf.color.map(linear);
            let mut words = out.chunks_exact_mut(4);
            for &v in &leaf.pose.position {
                words.next().unwrap().copy_from_slice(&v.to_le_bytes());
            }
            words
                .next()
                .unwrap()
                .copy_from_slice(&half_pair(r, g).to_le_bytes());
            for &v in leaf.pose.rotation.iter().chain(&leaf.pose.scale) {
                words.next().unwrap().copy_from_slice(&v.to_le_bytes());
            }
            words
                .next()
                .unwrap()
                .copy_from_slice(&half_pair(b, 1.).to_le_bytes());
            if bloom {
                let [r, g, b] = leaf.bloom.color.map(linear);
                words
                    .next()
                    .unwrap()
                    .copy_from_slice(&half_pair(r, g).to_le_bytes());
                words
                    .next()
                    .unwrap()
                    .copy_from_slice(&half_pair(b, leaf.bloom.intensity).to_le_bytes());
            }
        });
        if groups.is_empty() {
            groups.resize(24, 0);
        }
        // Items and lights are read as whole records on the GPU side and
        // in the engine; keep their natural alignment.
        self.table_global("eng_leaves", U32, &items, true);
        self.table_global("eng_groups", U64, &groups, true);
        if effects & Engine::LOCAL_LIGHTS != 0 {
            if lights.is_empty() {
                lights.resize(88, 0);
            }
            self.table_global("eng_light_leaves", U64, &lights, true);
        }
        let set = self.named("eng_set");
        let mut values = Vec::new();
        for row in rows {
            let mut fields = row.fields;
            let mut columns: Vec<Value> = row
                .columns
                .iter()
                .map(|column| match (column, axes) {
                    (Some(offset), Some(axes)) => self.const_offset(axes, *offset as u64).v,
                    _ => self.null(PVOID).v,
                })
                .collect();
            let columns = V {
                v: self.const_array(PVOID, &mut columns),
                t: self.array(PVOID, 10),
            };
            fields.push(("columns", columns));
            if let (Some(first), Some(table)) = (row.anchors, anchor_table) {
                fields.push(("anchors", self.const_offset(table, 4 * first as u64)));
            }
            values.push(self.const_fields(set, &fields));
        }
        let count = values.len() as u64;
        let init = self.const_array(set, &mut values);
        let ty = self.array(set, count);
        let place = self.global("eng_sets", ty, Some(init));
        self.constant(place);
    }
}
