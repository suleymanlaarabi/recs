//! Emit prepared prefab payloads through the normal deferred command stream.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::{Hir, Site, SpawnInput};
use crate::native::codegen::data::Encoder;
use crate::native::commands::{CommandId, Payload};
use crate::native::low::{Module, Op};
use crate::source::Span;
use std::collections::BTreeMap;

pub(in super::super) type Batches = BTreeMap<usize, Vec<Run>>;

pub(in super::super) struct Run {
    command: CommandId,
    span: Span,
    count: u64,
    roots: Vec<Payload>,
    bytes: Vec<u8>,
}

pub(in super::super) fn plan(hir: &Hir, module: &Module<'_>) -> Batches {
    let encoder = Encoder::new(module);
    let mut batches = BTreeMap::new();
    for (&index, recipes) in &hir.spawn_batches {
        let Some(function) = &module.functions[index] else {
            continue;
        };
        let steps = module.blocks[function.blocks.clone()]
            .iter()
            .flat_map(|block| &module.steps[block.code.clone()])
            .filter_map(|step| match &step.op {
                Op::Command {
                    site: Site::Value(site),
                    command,
                    payload,
                    target: None,
                    ..
                } => Some((*site, *command, payload.clone(), step.span)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut runs: Vec<Run> = Vec::new();
        // Native blocks are in execution order in these straight-line bodies.
        assert_eq!(steps.len(), recipes.len());
        for (row, (recipe, (site, command, payload, span))) in recipes.iter().zip(steps).enumerate()
        {
            assert_eq!(site, recipe.site);
            let fields = &module.payloads[payload];
            assert_eq!(fields.len(), recipe.inputs.len());
            let layout = &module.commands.commands[command.0];
            let roots = fields
                .iter()
                .zip(&recipe.inputs)
                .filter_map(|(&(key, _), input)| matches!(input, SpawnInput::Root).then_some(key))
                .collect::<Vec<_>>();
            // The first row returns its handle to the caller and to child rows.
            if row <= 1
                || runs.last().is_none_or(|run| {
                    run.command != command || run.span != span || run.roots != roots
                })
            {
                runs.push(Run {
                    command,
                    span,
                    count: 0,
                    roots,
                    bytes: Vec::new(),
                });
            }
            let run = runs.last_mut().unwrap();
            let start = run.bytes.len();
            run.bytes.resize(start + layout.size as usize, 0);
            for (&(key, _), input) in fields.iter().zip(&recipe.inputs) {
                if let SpawnInput::Constant(id) = *input {
                    let field = &layout.fields
                        [layout.fields.binary_search_by_key(&key, |f| f.key).unwrap()];
                    encoder.write(
                        &mut run.bytes[start + field.offset as usize..],
                        id,
                        key.ty(),
                    );
                }
            }
            if recipe.count > 1 && layout.size != 0 {
                let stride = layout.size as usize;
                let mut patches = Vec::new();
                let mut leaves = Vec::new();
                for column in &recipe.columns {
                    let key = fields[column.input].0;
                    let field = &layout.fields
                        [layout.fields.binary_search_by_key(&key, |f| f.key).unwrap()];
                    let SpawnInput::Constant(id) = recipe.inputs[column.input] else {
                        unreachable!()
                    };
                    leaves.clear();
                    encoder.scalar_layout(id, key.ty(), field.offset as usize, &mut leaves);
                    patches.push((leaves[column.leaf], &column.bits));
                }
                run.bytes.resize(start + stride * recipe.count, 0);
                let (first, rest) = run.bytes[start..].split_at_mut(stride);
                crate::native::codegen::data::fill_rows(rest, stride, |index, bytes| {
                    bytes.copy_from_slice(first);
                    for &((offset, size), bits) in &patches {
                        bytes[offset..offset + size]
                            .copy_from_slice(&bits[index + 1].to_le_bytes()[..size]);
                    }
                });
            }
            run.count += recipe.count as u64;
        }
        if runs.iter().any(|run| run.count > 1) {
            batches.insert(index, runs);
        }
    }
    batches
}

impl Gen<'_> {
    pub(in super::super) fn spawn_batch(&mut self, index: usize, runs: Vec<Run>) {
        let mut root = None;
        for (part, run) in runs.into_iter().enumerate() {
            let site = self.location(run.span);
            let kind = self.u32(run.command.0 as u64);
            let table = if run.bytes.is_empty() {
                None
            } else {
                let name = format!("recs_payload_{}", run.command.0);
                let payload = self.named(&name);
                Some(self.table_image(
                    &format!("recs_spawn_{index}_{part}"),
                    payload,
                    run.bytes.into(),
                    true,
                ))
            };
            let enqueue = |g: &mut Self, row: V| {
                let entity = g.call("recs_reserve", &[site]);
                if let Some(table) = table {
                    let place = g.enqueue_payload(run.command, entity, site);
                    g.copy(place, g.elem(table, row));
                    for key in &run.roots {
                        let target = g.member(place, &key.name());
                        g.store(target, root.expect("parent handle"));
                    }
                } else {
                    g.call("recs_append", &[kind, entity, g.size(0), site]);
                }
                entity
            };
            if run.count == 1 {
                let entity = enqueue(self, self.size(0));
                root.get_or_insert(entity);
            } else {
                self.range(SIZE, self.size(0), self.size(run.count), |g, row| {
                    enqueue(g, row);
                });
            }
        }
        self.ret(root);
    }
}
