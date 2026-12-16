//! Emit shared render templates and specialized root pose evaluators.
use crate::ir::{SceneExpr, SceneFloat};
use crate::native::instances::{Cells, Leaf};
use crate::native::pose::Pose;
use crate::syntax::ast::Binary;
use std::fmt::Write;

// Leaves of a group share one draw. Their radii stay within a factor of two
// so one level of detail suits them all.
fn group(leaf: &Leaf) -> (usize, u64, i32) {
    (leaf.mesh, leaf.layers, radius(leaf).log2().ceil() as i32)
}

// Every primitive fits in its unit box.
fn radius(leaf: &Leaf) -> f32 {
    let [x, y, z] = leaf.pose.scale;
    (x * x + y * y + z * z).sqrt() * 0.5
}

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

fn program(output: &mut String, index: usize, cells: &Cells) {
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

pub(super) fn emit(output: &mut String, sets: &[Cells]) {
    if sets.is_empty() {
        return;
    }
    if sets
        .iter()
        .any(|cells| cells.expressions[..3].iter().any(Option::is_some))
    {
        output.push_str(include_str!("../runtime/engine_intervals.c"));
    }
    let mut leaves = String::new();
    let mut groups = String::new();
    let mut table = String::new();
    // Leaf zero is the identity used by individual instances.
    let (mut leaf_count, mut group_count) = (1, 0);
    for (index, cells) in sets.iter().enumerate() {
        let mut sorted: Vec<_> = cells.leaves.iter().collect();
        sorted.sort_by_key(|leaf| group(leaf));
        let mut bounds = 0f32;
        let first_group = group_count;
        for chunk in sorted.chunk_by(|a, b| group(a) == group(b)) {
            let largest = chunk.iter().map(|leaf| radius(leaf)).fold(0., f32::max);
            writeln!(
                groups,
                "    {{{leaf_count}, {}, UINT64_C({}), {largest:?}f, {}}},",
                chunk.len(),
                chunk[0].layers,
                chunk[0].mesh
            )
            .unwrap();
            for leaf in chunk {
                let [x, y, z] = leaf.pose.position;
                bounds = bounds.max((x * x + y * y + z * z).sqrt() + radius(leaf));
                leaves.push_str("    {");
                pose(&mut leaves, &leaf.pose);
                let [r, g, b] = leaf.color;
                writeln!(leaves, ", {{{r}, {g}, {b}}}}},").unwrap();
            }
            leaf_count += chunk.len();
            group_count += 1;
        }
        let mirrored = cells
            .leaves
            .iter()
            .any(|leaf| leaf.pose.scale.iter().product::<f32>() < 0.)
            || cells.mirrored();
        for (axis, column) in cells.columns.iter().enumerate() {
            if let Some(column) = column {
                let data: Vec<u8> = column
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect();
                super::data::bytes(output, &format!("eng_set{index}_{axis}"), &data);
            }
        }
        write!(
            table,
            "    {{{}, {first_group}, {group_count}, {bounds:?}f, {mirrored}, ",
            cells.count
        )
        .unwrap();
        pose(&mut table, &cells.root);
        table.push_str(", {");
        for (axis, column) in cells.columns.iter().enumerate() {
            if column.is_some() {
                write!(table, "eng_set{index}_{axis}, ").unwrap();
            } else {
                table.push_str("NULL, ");
            }
        }
        table.push_str("}, ");
        if cells.irregular() {
            table.push_str("0, NULL, NULL, NULL, 0},\n");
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
                "{}, eng_domain{index}, {pose}, {bound}, {scale:?}f}},",
                cells.ranges.len()
            )
            .unwrap();
        }
    }
    writeln!(
        output,
        "static const eng_leaf eng_leaves[] = {{\n{leaves}}};"
    )
    .unwrap();
    writeln!(
        output,
        "static const eng_group eng_groups[] = {{\n{groups}}};"
    )
    .unwrap();
    writeln!(output, "static const eng_set eng_sets[] = {{\n{table}}};").unwrap();
}
