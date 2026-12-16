//! Emit frozen scene loops as render templates and root pose columns.
use crate::native::instances::{Cells, Leaf};
use crate::native::pose::Pose;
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

pub(super) fn emit(output: &mut String, sets: &[Cells]) {
    if sets.is_empty() {
        return;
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
            || (0..cells.count as usize).any(|row| cells.mirrored(row));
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
        table.push_str("}},\n");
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
