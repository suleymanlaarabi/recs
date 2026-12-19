//! Emit shared render templates and specialized root pose evaluators.
use crate::ir::{Engine, SceneExpr, SceneFloat};
use crate::native::instances::{Cells, group, radius};
use crate::native::pose::Pose;
use crate::syntax::ast::Binary;
use std::fmt::Write;

fn floats(output: &mut String, values: &[f32]) {
    output.push('{');
    for value in values {
        write!(output, "{value:?}f,").unwrap();
    }
    output.push('}');
}

fn pose(output: &mut String, pose: &Pose) {
    output.push('{');
    floats(output, &pose.position);
    output.push(',');
    floats(output, &pose.rotation);
    output.push(',');
    floats(output, &pose.scale);
    output.push('}');
}

fn expression(output: &mut String, value: &SceneFloat, interval: bool) {
    match &value.expression {
        SceneExpr::Constant(value) => {
            if interval {
                write!(output, "((eng_interval){{{value:?}f, {value:?}f}})").unwrap();
            } else {
                write!(output, "({value:?}f)").unwrap();
            }
        }
        SceneExpr::Index(axis, negative) => {
            if interval {
                if *negative {
                    write!(output, "((eng_interval){{(float)-(int64_t)hi[{axis}], (float)-(int64_t)lo[{axis}]}})").unwrap();
                } else {
                    write!(
                        output,
                        "((eng_interval){{(float)lo[{axis}], (float)hi[{axis}]}})"
                    )
                    .unwrap();
                }
            } else if *negative {
                write!(output, "((float)-(int64_t)lo[{axis}])").unwrap();
            } else {
                write!(output, "((float)lo[{axis}])").unwrap();
            }
        }
        SceneExpr::Negate(input) => {
            output.push_str(if interval { "eng_interval_neg(" } else { "(-" });
            expression(output, input, interval);
            output.push(')');
        }
        SceneExpr::Binary(op, left, right) => {
            let (operation, symbol) = match op {
                Binary::Add => ("add", "+"),
                Binary::Subtract => ("sub", "-"),
                Binary::Multiply => ("mul", "*"),
                Binary::Divide => ("div", "/"),
                _ => unreachable!("checked scene expression"),
            };
            if interval {
                write!(output, "eng_interval_{operation}(").unwrap();
            } else {
                output.push('(');
            }
            expression(output, left, interval);
            output.push_str(if interval { ", " } else { symbol });
            expression(output, right, interval);
            output.push(')');
        }
    }
}

fn program(output: &mut String, index: usize, cells: &Cells<usize>) {
    writeln!(
        output,
        "static const eng_index_range eng_domain{index}[] = {{"
    )
    .unwrap();
    for &(lo, end) in &cells.ranges {
        writeln!(output, "    {{{lo}, {}}},", end - 1).unwrap();
    }
    output.push_str("};\n");
    if cells.expressions.iter().any(Option::is_some) {
        writeln!(
            output,
            "static eng_pose eng_pose{index}(const uint32_t *lo) {{"
        )
        .unwrap();
        output.push_str("    return (eng_pose){");
        let fields = cells.fields();
        for group in [0..3, 3..7, 7..10] {
            output.push('{');
            for axis in group {
                if let Some(value) = &cells.expressions[axis] {
                    expression(output, value, false);
                } else {
                    write!(output, "{:?}f", fields[axis]).unwrap();
                }
                output.push_str(", ");
            }
            output.push_str("}, ");
        }
        output.push_str("};\n}\n");
    }
    if cells.expressions[..3].iter().any(Option::is_some) {
        writeln!(output, "static void eng_bounds{index}(const uint32_t *lo, const uint32_t *hi, eng_interval *out) {{").unwrap();
        for (axis, &base) in cells.root.position.iter().enumerate() {
            write!(output, "    out[{axis}] = ").unwrap();
            if let Some(value) = &cells.expressions[axis] {
                expression(output, value, true);
            } else {
                write!(output, "(eng_interval){{{base:?}f, {base:?}f}}").unwrap();
            }
            output.push_str(";\n");
        }
        output.push_str("}\n");
    }
}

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

pub(super) fn emit(
    output: &mut String,
    images: &mut super::data::Images,
    module: &super::super::low::Module<'_>,
    indexed: bool,
) {
    let effects = module.engine_effects;
    let plan = &module.engine_cells;
    let sets = &plan.sets;
    if sets.is_empty() {
        return;
    }
    if sets
        .iter()
        .any(|cells| cells.expressions[..3].iter().any(Option::is_some))
    {
        output.push_str(include_str!("../runtime/engine_intervals.c"));
    }
    let packed = plan.templates.iter().map(Vec::len).sum::<usize>() >= 64;
    let mut items = Vec::new();
    let mut leaves = String::new();
    let mut groups = String::new();
    let mut lights = String::new();
    let mut light_count = 0;
    let mut table = String::new();
    // Leaf zero is the identity used by individual instances.
    let (mut leaf_count, mut group_count) = (1, 0);
    let mut ranges = Vec::new();
    for template in &plan.templates {
        let mut sorted: Vec<_> = template.iter().collect();
        sorted.sort_by_key(|leaf| group(leaf));
        let mut bounds = 0f32;
        let first_group = group_count;
        for chunk in sorted.chunk_by(|a, b| group(a) == group(b)) {
            let largest = chunk.iter().map(|leaf| radius(leaf)).fold(0., f32::max);
            writeln!(
                groups,
                "    {{{leaf_count}, {}, UINT64_C({}), {largest:?}f, {}, {}, {}}},",
                chunk.len(),
                chunk[0].layers,
                chunk[0].mesh,
                chunk[0].casts,
                chunk[0].bloom.intensity > 0.
            )
            .unwrap();
            for leaf in chunk {
                let [x, y, z] = leaf.pose.position;
                bounds = bounds.max((x * x + y * y + z * z).sqrt() + radius(leaf));
                let [r, g, b] = leaf.color.map(linear);
                if packed {
                    items.extend(leaf.pose.position.into_iter().flat_map(f32::to_le_bytes));
                    items.extend(half_pair(r, g).to_le_bytes());
                    items.extend(leaf.pose.rotation.into_iter().flat_map(f32::to_le_bytes));
                    items.extend(leaf.pose.scale.into_iter().flat_map(f32::to_le_bytes));
                    items.extend(half_pair(b, 1.).to_le_bytes());
                    if effects & Engine::BLOOM != 0 {
                        let [r, g, b] = leaf.bloom.color.map(linear);
                        items.extend(half_pair(r, g).to_le_bytes());
                        items.extend(half_pair(b, leaf.bloom.intensity).to_le_bytes());
                        items.extend([0; 8]);
                    }
                    continue;
                }
                leaves.push_str("    {");
                floats(&mut leaves, &leaf.pose.position);
                write!(leaves, ", 0x{:08x}, ", half_pair(r, g)).unwrap();
                floats(&mut leaves, &leaf.pose.rotation);
                leaves.push_str(", ");
                floats(&mut leaves, &leaf.pose.scale);
                write!(leaves, ", 0x{:08x}", half_pair(b, 1.)).unwrap();
                if effects & Engine::BLOOM != 0 {
                    let [r, g, b] = leaf.bloom.color.map(linear);
                    write!(
                        leaves,
                        ", 0x{:08x}, 0x{:08x}, {{0}}",
                        half_pair(r, g),
                        half_pair(b, leaf.bloom.intensity)
                    )
                    .unwrap();
                }
                leaves.push_str("},\n");
            }
            leaf_count += chunk.len();
            group_count += 1;
        }
        let mirrored = template
            .iter()
            .any(|leaf| leaf.pose.scale.iter().product::<f32>() < 0.);
        ranges.push((first_group, group_count, bounds, mirrored));
    }
    let mut routes = Vec::new();
    let mut axes = Vec::new();
    for (index, cells) in sets.iter().enumerate() {
        let (first_group, group_count, bounds, leaf_mirror) = ranges[cells.leaves];
        let bounds = if cells.anchors.is_empty() {
            bounds
        } else {
            // Cover rounding of the rotated offset and the summed extent.
            (bounds * (1. + 32. * f32::EPSILON)).next_up()
        };
        let mirrored = leaf_mirror || (cells.anchors.is_empty() && cells.mirrored());
        write!(
            table,
            "    {{{}, {first_group}, {group_count}, {bounds:?}f, {mirrored}, ",
            cells.count
        )
        .unwrap();
        pose(&mut table, &cells.root);
        table.push_str(", {");
        for column in &cells.columns {
            if let Some(column) = column {
                write!(table, "eng_axes + {}, ", axes.len()).unwrap();
                axes.extend(column.iter().flat_map(|v| v.to_le_bytes()));
            } else {
                table.push_str("NULL, ");
            }
        }
        table.push_str("}, ");
        if indexed {
            if cells.anchors.is_empty() {
                table.push_str("NULL, ");
            } else {
                write!(table, "eng_anchors + {}, ", routes.len()).unwrap();
            }
            let caster_layers = plan.templates[cells.leaves]
                .iter()
                .filter(|leaf| leaf.casts)
                .fold(0u64, |mask, leaf| mask | leaf.layers);
            write!(table, "{}, UINT64_C({caster_layers}), ", routes.len()).unwrap();
            if let Some(tree) = plan.trees.get(&index) {
                let name = format!("eng_spatial{index}");
                let data = tree.pack();
                let count = data.len() / 40;
                images.table(output, "const ", "eng_static_node", &name, count, data);
                let refs = format!("eng_ordinals{index}");
                let data = tree.rows.iter().flat_map(|v| v.to_le_bytes()).collect();
                images.table(output, "const ", "uint32_t", &refs, tree.rows.len(), data);
                write!(table, "{name}, {refs}, {count}, NULL, ").unwrap();
            } else if cells.anchors.len() >= 128 {
                let base = cells.anchors.len().div_ceil(8).next_power_of_two();
                writeln!(
                    output,
                    "static eng_volume eng_dynamic{index}[{}];",
                    2 * base
                )
                .unwrap();
                writeln!(
                    output,
                    "static uint8_t eng_dirty_nodes{index}[{}];",
                    2 * base
                )
                .unwrap();
                write!(table, "NULL, NULL, {base}, eng_dynamic{index}, ").unwrap();
            } else {
                table.push_str("NULL, NULL, 0, NULL, ");
            }
            for (row, &id) in cells.anchors.iter().enumerate() {
                routes.push((module.world.location(id).index, index as u32, row as u32));
            }
            if cells.anchors.len() >= 128 {
                write!(table, "eng_dirty_nodes{index}, ").unwrap();
            } else {
                table.push_str("NULL, ");
            }
        }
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
            lights.push_str("    {");
            floats(&mut lights, &light.pose.position);
            lights.push_str(", ");
            floats(&mut lights, &direction);
            lights.push_str(", ");
            floats(&mut lights, &color);
            writeln!(
                lights,
                ", {:?}f, {:?}f, {outer:?}f, {blend:?}f, {energy:?}f, 0, UINT64_C({}), {}, {}, false, {:?}f}},",
                light.range, light.angle, light.layers, light.priority, light.shadows, light.volume
            )
            .unwrap();
            light_count += 1;
        }
        let light_fields = if effects & Engine::LOCAL_LIGHTS != 0 {
            format!(
                ", {first_light}, {light_count}, {light_radius:?}f, {light_range:?}f, UINT64_C({light_layers})"
            )
        } else {
            String::new()
        };
        if cells.irregular() {
            writeln!(table, "0, NULL, NULL, NULL, 0{light_fields}}},").unwrap();
        } else {
            program(output, index, cells);
            let pose = if cells.expressions.iter().any(Option::is_some) {
                format!("eng_pose{index}")
            } else {
                "NULL".into()
            };
            let bound = if cells.expressions[..3].iter().any(Option::is_some) {
                format!("eng_bounds{index}")
            } else {
                "NULL".into()
            };
            let scale = (0..3)
                .map(|axis| {
                    cells.expressions[7 + axis]
                        .as_ref()
                        .map_or(cells.root.scale[axis].abs(), |expr| {
                            expr.bounds[0].abs().max(expr.bounds[1].abs())
                        })
                })
                .fold(0., f32::max);
            writeln!(
                table,
                "{}, eng_domain{index}, {pose}, {bound}, {scale:?}f{light_fields}}},",
                cells.ranges.len()
            )
            .unwrap();
        }
    }
    if !routes.is_empty() {
        let slots = routes.iter().flat_map(|r| r.0.to_le_bytes()).collect();
        images.table(
            output,
            "const ",
            "uint32_t",
            "eng_anchors",
            routes.len(),
            slots,
        );
        routes.sort_unstable_by_key(|r| r.0);
        let count = routes.len();
        let data = routes
            .into_iter()
            .flat_map(|(slot, set, row)| [slot, set, row])
            .flat_map(u32::to_le_bytes)
            .collect();
        images.table(output, "const ", "eng_route", "eng_routes", count, data);
    }
    if !axes.is_empty() {
        images.bytes(output, "eng_axes", axes);
    }
    if leaves.is_empty() {
        leaves.push_str("    {0},\n");
    }
    if groups.is_empty() {
        groups.push_str("    {0},\n");
    }
    if effects & Engine::LOCAL_LIGHTS != 0 {
        if lights.is_empty() {
            lights.push_str("    {0},\n");
        }
        writeln!(
            output,
            "static const eng_local_light eng_light_leaves[] = {{\n{lights}}};"
        )
        .unwrap();
    }
    if packed {
        output.push_str("_Static_assert(offsetof(eng_item, rotation) == 16 && offsetof(eng_item, scale) == 32 && offsetof(eng_item, color_ba) == 44, \"leaf layout\");\n");
        images.table(
            output,
            "const ",
            "eng_item",
            "eng_leaves",
            leaf_count - 1,
            items,
        );
    } else {
        writeln!(
            output,
            "static const eng_item eng_leaves[] = {{\n{leaves}}};"
        )
        .unwrap();
    }
    writeln!(
        output,
        "static const eng_group eng_groups[] = {{\n{groups}}};"
    )
    .unwrap();
    writeln!(output, "static const eng_set eng_sets[] = {{\n{table}}};").unwrap();
}
