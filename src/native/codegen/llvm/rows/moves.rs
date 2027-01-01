//! Structural commands of a scan on its own rows. A row leaves one entry with
//! the net effect of its commands, and publication moves the rows of a table
//! column by column. No entity is looked up and no command is queued.
use super::super::world::dynamic::NO_ROW;
use super::super::{Gen, cg::*};
use crate::ir::engine::Tree;
use crate::ir::{Engine, EngineFunction, Known, LocalId, Type};
use crate::native::commands::{Action, CommandId};
use crate::native::low::{Address, BlockId, Exit, Function, Module, Op, Step, Temp};
use crate::native::world::Binding;
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

/// Shorter runs do not repay the setup and go through the command queue.
const RUN: u64 = 8;
/// Each component triples the effects that a row can combine.
const COMPONENTS: usize = 3;
const PLACE_BITS: u64 = 44;
const ROW_BITS: u64 = 28;
/// An effect that changes nothing in a table.
const NO_GROUP: u8 = u8::MAX;
const ADD: usize = 1;
const REMOVE: usize = 2;

/// The scan of a system whose rows only add, remove and despawn themselves.
pub(in super::super) struct Moves {
    scan: usize,
    /// The components that the commands name, with those that add and remove.
    components: Vec<(DeclId, [Option<CommandId>; 2])>,
    despawn: Option<CommandId>,
    /// The spawns of the same system, whose entities can take freed rows.
    spawns: BTreeSet<usize>,
    span: Span,
    latch: BlockId,
    /// The blocks that a command can precede in the same row.
    noted: BTreeSet<usize>,
}

impl Moves {
    fn dead(&self) -> usize {
        1 << (2 * self.components.len())
    }

    /// The composition that a row of `signature` has after `effect`.
    fn target(&self, signature: &[DeclId], effect: usize) -> Vec<DeclId> {
        let mut result = signature.to_vec();
        for (i, &(component, _)) in self.components.iter().enumerate() {
            let at = result.binary_search_by_key(&component.index(), |id| id.index());
            match (effect >> (2 * i) & 3, at) {
                (ADD, Err(at)) => result.insert(at, component),
                (REMOVE, Ok(at)) => {
                    result.remove(at);
                }
                _ => {}
            }
        }
        result
    }

    /// The effects that the commands can combine, without the despawn.
    fn effects(&self) -> impl Iterator<Item = usize> {
        (1..self.dead()).filter(|effect| {
            self.components
                .iter()
                .enumerate()
                .all(|(i, (_, by))| match effect >> (2 * i) & 3 {
                    0 => true,
                    ADD => by[0].is_some(),
                    REMOVE => by[1].is_some(),
                    _ => false,
                })
        })
    }
}

/// Every step of a list, with those of the arms of `&&` and `||`.
fn each_step<'a>(module: &'a Module<'_>, code: Range<usize>, visit: &mut impl FnMut(&'a Step)) {
    for step in &module.steps[code] {
        visit(step);
        if let Op::ShortCircuit {
            right, otherwise, ..
        } = &step.op
        {
            each_step(module, right.clone(), visit);
            if let Some((code, _)) = otherwise {
                each_step(module, code.clone(), visit);
            }
        }
    }
}

/// Whether a call can queue a structural command.
fn queues(module: &Module<'_>, id: DeclId, seen: &mut BTreeSet<usize>) -> bool {
    if module
        .engine
        .and_then(|engine| engine.declared(EngineFunction::Tree(Tree::Despawn)))
        == Some(id)
    {
        return true;
    }
    if !seen.insert(id.index()) {
        return false;
    }
    let Some(function) = &module.functions[id.index()] else {
        return true;
    };
    let mut found = false;
    for block in &module.blocks[function.blocks.clone()] {
        each_step(module, block.code.clone(), &mut |step| match step.op {
            Op::Command { .. } => found = true,
            Op::Call(_, callee, ..) => found |= queues(module, callee, seen),
            _ => {}
        });
    }
    found
}

/// The blocks from `start` to the next row, or none when the scan can end
/// before all its rows are visited.
fn reached(module: &Module<'_>, start: Vec<BlockId>, latch: BlockId) -> Option<BTreeSet<usize>> {
    let Exit::ScanNext { end, .. } = module.blocks[latch.0].exit else {
        return None;
    };
    let mut seen = BTreeSet::new();
    let mut pending = start;
    while let Some(block) = pending.pop() {
        if block == latch || !seen.insert(block.0) {
            continue;
        }
        let exit = module.blocks[block.0].exit;
        if block == end || matches!(exit, Exit::Return(_) | Exit::ParallelFor { .. }) {
            return None;
        }
        pending.extend(exit.targets().into_iter().flatten());
    }
    Some(seen)
}

impl Gen<'_> {
    /// The effects of a system that need no queue. All its commands must be
    /// spawns, which create other entities, or name the row being visited.
    pub(in super::super) fn row_moves(&self, index: usize, function: &Function) -> Option<Moves> {
        let module = self.module;
        let work = &module.host.works[index];
        if module.commands.commands.is_empty()
            || module.host.isolates_ui_fields()
            || work.handler.is_some()
            || work.rows.is_some()
            || work.guard_commands
            || !function.parameters.is_empty()
            || !module.schedule.work().any(|work| work.index() == index)
        {
            return None;
        }
        let blocks = function.blocks.clone();
        let mut own = Vec::new();
        let mut spawns = BTreeSet::new();
        for id in blocks.clone() {
            let code = module.blocks[id].code.clone();
            let mut nested = 0;
            each_step(module, code.clone(), &mut |step| match step.op {
                Op::Command { .. } => nested += 1,
                Op::Call(_, callee, ..) => {
                    nested += usize::from(queues(module, callee, &mut BTreeSet::new())) << 32
                }
                _ => {}
            });
            for at in code {
                let Op::Command {
                    command, target, ..
                } = module.steps[at].op
                else {
                    continue;
                };
                nested -= 1;
                match &module.commands.commands[command.0].action {
                    Action::Spawn { pairs, .. } if pairs.is_empty() => {
                        spawns.insert(command.0);
                    }
                    Action::Mutate { .. } | Action::Despawn => {
                        own.push((id, at, command, self.read_local(blocks.clone(), target?)?))
                    }
                    _ => return None,
                }
            }
            if nested != 0 {
                return None;
            }
        }
        let &(_, first, _, entity) = own.first()?;
        if own.iter().any(|&(.., local)| local != entity) {
            return None;
        }
        let scan = function.scans.clone().find(|&scan| {
            module.scans[scan]
                .bindings
                .iter()
                .any(|&(local, binding)| local == entity && binding == Binding::Source)
        })?;
        // Each row is visited once.
        let plan = &module.scans[scan];
        if plan.pair_driver
            || plan
                .pairs
                .iter()
                .any(|term| term.target.is_none() && term.filter != Filter::Excluded)
            || module.host.scans[scan].guard.is_some()
        {
            return None;
        }
        let latch = blocks.clone().find(
            |&id| matches!(module.blocks[id].exit, Exit::ScanNext { scan: s, .. } if s == scan),
        )?;
        // The scan itself runs once: nothing after it leads back to it.
        let Exit::ScanNext { row, end, .. } = module.blocks[latch].exit else {
            return None;
        };
        let mut after = vec![end];
        let mut seen = BTreeSet::new();
        while let Some(block) = after.pop() {
            if block.0 == latch {
                return None;
            }
            if seen.insert(block.0) {
                after.extend(module.blocks[block.0].exit.targets().into_iter().flatten());
            }
        }
        let latch = BlockId(latch);
        let body = reached(module, vec![row], latch)?;
        if own.iter().any(|(block, ..)| !body.contains(block)) {
            return None;
        }

        let mut moves = Moves {
            scan,
            components: Vec::new(),
            despawn: None,
            spawns,
            span: module.steps[first].span,
            latch,
            noted: BTreeSet::new(),
        };
        for &(block, at, id, _) in &own {
            let next = module.blocks[block].exit.targets();
            let later = reached(module, next.into_iter().flatten().collect(), latch)?;
            moves.noted.insert(block);
            moves.noted.extend(&later);
            let command = &module.commands.commands[id.0];
            if let Action::Mutate { component, add } = command.action {
                if !command.fields.is_empty() || !self.batches_command(id.0, command) {
                    return None;
                }
                let found = moves.components.iter().position(|(c, _)| *c == component);
                let i = found.unwrap_or_else(|| {
                    moves.components.push((component, [None; 2]));
                    moves.components.len() - 1
                });
                moves.components[i].1[usize::from(!add)] = Some(id);
                continue;
            }
            moves.despawn = Some(id);
            // A mutation after the despawn reports a stale handle.
            if own.iter().any(|&(other, step, id, _)| {
                (later.contains(&other) || other == block && step > at)
                    && !matches!(module.commands.commands[id.0].action, Action::Despawn)
            }) {
                return None;
            }
        }
        // Losing and regaining a tracked component is a change.
        if moves.components.len() > COMPONENTS
            || moves.components.iter().any(|(component, by)| {
                by.iter().all(Option::is_some) && module.host.versioned.contains(&component.index())
            })
        {
            return None;
        }
        Some(moves)
    }

    /// The local that a command reads its receiver from.
    fn read_local(&self, blocks: Range<usize>, target: Temp) -> Option<LocalId> {
        let module = self.module;
        module.blocks[blocks]
            .iter()
            .flat_map(|block| &module.steps[block.code.clone()])
            .find_map(|step| match step.op {
                Op::Read { out, place, .. } if out == target => {
                    match module.places[place.0].address {
                        Address::Local(local) => Some(local),
                        _ => None,
                    }
                }
                _ => None,
            })
    }

    pub(in super::super) fn plan_row_moves(&mut self) {
        for (index, function) in self.module.functions.iter().enumerate() {
            if let Some(function) = function
                && let Some(moves) = self.row_moves(index, function)
            {
                self.moves.insert(index, Rc::new(moves));
            }
        }
    }

    pub(in super::super) fn row_move_storage(&mut self) {
        let entries = self.ptr(U64);
        self.global("recs_moves", entries, None);
        self.global("recs_move_count", SIZE, None);
        self.global("recs_move_capacity", SIZE, None);
        self.global("recs_move_owner", U32, None);
        let cold = attr::COLD | attr::NOINLINE;
        self.func("recs_grow_moves", VOID, &[PCHAR], cold);
        self.define("recs_grow_moves", |g, [site]| {
            let count = g.get("recs_move_count");
            let needed = g.add(count, g.size(1));
            let capacity = g.get("recs_move_capacity");
            let limit = g.size(i64::MAX as u64 / 8);
            let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
            let entries = g.g("recs_moves");
            g.grow(entries, g.null(PVOID), count, capacity, site);
            g.set("recs_move_capacity", capacity);
        });
        self.func("recs_push_move", VOID, &[U64, U32, PCHAR], attr::INLINE);
        self.define("recs_push_move", |g, [entry, owner, site]| {
            let count = g.get("recs_move_count");
            let full = g.eq(count, g.get("recs_move_capacity"));
            g.if_(full, |g| {
                g.call("recs_grow_moves", &[site]);
            });
            let at = g.post_inc(g.g("recs_move_count"));
            let entries = g.get("recs_moves");
            g.store(g.index(entries, at), entry);
            g.set("recs_move_owner", owner);
        });
    }

    pub(in super::super) fn row_move_locals(&mut self) {
        self.let_("moves_effect", self.u32(0));
        self.let_("moves_table", self.u64(0));
    }

    /// Record a command in the net effect of the visited row.
    pub(in super::super) fn note_row_move(&mut self, id: CommandId, out: Option<Temp>) -> bool {
        let Some(moves) = self.moving.clone() else {
            return false;
        };
        let effect = self.var("moves_effect");
        match self.module.commands.commands[id.0].action {
            Action::Mutate { component, add } => {
                let i = moves
                    .components
                    .iter()
                    .position(|(c, _)| *c == component)
                    .unwrap();
                let kept = self.u32(!(3u32 << (2 * i)) as u64);
                let kept = self.band(self.load(effect), kept);
                let bits = if add { ADD } else { REMOVE };
                let next = self.bor(kept, self.u32((bits << (2 * i)) as u64));
                self.store(effect, next);
                if let Some(out) = out {
                    self.put(out, self.u64(0));
                }
            }
            Action::Despawn => self.store(effect, self.u32(moves.dead() as u64)),
            _ => return false,
        }
        true
    }

    pub(in super::super) fn bind_moved_table(&mut self, scan: usize, table: V) {
        if self.moving.as_ref().is_some_and(|m| m.scan == scan) {
            let table = self.cast(table, U64);
            let table = self.shl(table, self.u64(ROW_BITS));
            self.set("moves_table", table);
        }
    }

    /// Where a block of the scan goes at the end of a row without a command:
    /// to the next row, without a test.
    pub(in super::super) fn unmoved_label(&self, from: BlockId) -> Option<(BlockId, String)> {
        let moves = self.moving.as_ref()?;
        let idle = self.module.blocks[moves.latch.0].code.is_empty();
        (idle && !moves.noted.contains(&from.0))
            .then(|| (moves.latch, format!("q{}_unmoved", moves.scan)))
    }

    /// The side of a branch, if only one, on which the row moves. Most rows of
    /// a scan stay where they are.
    pub(in super::super) fn moving_side(
        &self,
        from: BlockId,
        yes: BlockId,
        no: BlockId,
    ) -> Option<bool> {
        let noted = &self.moving.as_ref()?.noted;
        let (yes, no) = (noted.contains(&yes.0), noted.contains(&no.0));
        (!noted.contains(&from.0) && yes != no).then_some(yes)
    }

    /// Every path of a row with a command leads here, before the next row.
    pub(in super::super) fn flush_row_move(&mut self, scan: usize) {
        let Some(moves) = self.moving.clone().filter(|m| m.scan == scan) else {
            return;
        };
        let owner = self
            .moves
            .values()
            .position(|m| Rc::ptr_eq(m, &moves))
            .unwrap();
        let effect = self.get("moves_effect");
        self.if_(self.ne(effect, self.u32(0)), |g| {
            let row = g.get(&format!("q{scan}_row"));
            let row = g.cast(row, U64);
            let high = g.cast(effect, U64);
            let high = g.shl(high, g.u64(PLACE_BITS));
            let entry = g.bor(high, g.get("moves_table"));
            let entry = g.bor(entry, row);
            let site = g.location(moves.span);
            g.call("recs_push_move", &[entry, g.u32(owner as u64), site]);
            g.set("moves_effect", g.u32(0));
        });
        let unmoved = format!("q{scan}_unmoved");
        self.goto(&unmoved);
        self.label(&unmoved);
    }

    /// Whether a system left rows or commands to publish.
    pub(in super::super) fn structure_pending(&mut self) -> V {
        let mut count = self.get("recs_command_count");
        if !self.moves.is_empty() {
            count = self.bor(count, self.get("recs_move_count"));
        }
        self.ne(count, self.size(0))
    }

    pub(in super::super) fn row_move_helpers(&mut self) {
        let words = self.ptr(U64);
        let bytes = self.ptr(U8);
        self.runtime(
            "recs_place_entities",
            VOID,
            &[words, U32, U32, bytes, SIZE, U32],
        );
        for (owner, moves) in self.moves.clone().into_values().enumerate() {
            let tables: Vec<_> = self.module.scans[moves.scan].tables.to_vec();
            let typed: Vec<_> = tables
                .iter()
                .copied()
                .filter(|&table| self.typed_row_moves(owner, &moves, table))
                .collect();
            let name = format!("recs_apply_moves_{owner}");
            self.func(&name, VOID, &[], attr::NOINLINE);
            self.define(&name, |g, []| g.apply_moves(owner, &moves, &tables, &typed));
        }
    }

    /// Publish the rows of the last system, before the commands it queued.
    pub(in super::super) fn publish_row_moves(&mut self) {
        if self.moves.is_empty() {
            return;
        }
        let pending = self.ne(self.get("recs_move_count"), self.size(0));
        self.if_(pending, |g| {
            if g.moves.len() == 1 {
                g.call("recs_apply_moves_0", &[]);
            } else {
                let s = g.switch(g.get("recs_move_owner"));
                for owner in 0..g.moves.len() {
                    g.case(&s, owner as i128);
                    g.call(&format!("recs_apply_moves_{owner}"), &[]);
                    g.brk();
                }
                g.default(&s);
                g.unreachable();
                g.end_switch(s);
            }
            g.set("recs_move_count", g.size(0));
        });
    }

    fn apply_moves(&mut self, owner: usize, moves: &Moves, tables: &[usize], typed: &[usize]) {
        let site = self.location(moves.span);
        let entries = self.get("recs_moves");
        let count = self.get("recs_move_count");
        let at = self.spill(self.size(0));
        let place = |g: &mut Self, entry: V| {
            let table = g.shr(entry, g.u64(ROW_BITS));
            let table = g.band(table, g.u64(0xffff));
            g.cast(table, U32)
        };
        self.while_(
            |g| g.lt(g.load(at), count),
            |g| {
                let start = g.load(at);
                let table = place(g, g.load(g.index(entries, start)));
                let end = g.add(start, g.size(1));
                let end = g.spill(end);
                g.while_(
                    |g| {
                        let next = g.load(end);
                        let inside = g.lt(next, count);
                        g.and(inside, |g| {
                            let other = place(g, g.load(g.index(entries, next)));
                            g.eq(other, table)
                        })
                    },
                    |g| {
                        g.inc(end);
                    },
                );
                let end = g.load(end);
                g.store(at, end);
                let n = g.sub(end, start);
                let first = g.addr(g.index(entries, start));
                let done = g.spill(g.bool(false));
                let entities = g.ptr(U64);
                let entities = g.temp(entities);
                let s = g.switch(table);
                for &id in tables {
                    g.case(&s, id as i128);
                    g.scope(|g| {
                        let storage = g.addr(g.g(&format!("recs_table_{id}")));
                        g.store(entities, g.follow(storage, "entities"));
                        if typed.contains(&id) {
                            g.if_(g.ge(n, g.size(RUN)), |g| {
                                let n = g.cast(n, U32);
                                g.call(&format!("recs_move_rows_{owner}_{id}"), &[first, n]);
                                g.store(done, g.bool(true));
                            });
                        }
                    });
                    g.brk();
                }
                g.default(&s);
                if g.module.commands.creates_tables() {
                    let storage = g.table_at(table);
                    g.store(entities, g.follow(storage, "entities"));
                    g.brk();
                } else {
                    g.unreachable();
                }
                g.end_switch(s);
                g.if_(g.not(g.load(done)), |g| {
                    let entities = g.load(entities);
                    g.range(SIZE, g.size(0), n, |g, i| {
                        let entry = g.load(g.index(first, i));
                        let row = g.band(entry, g.u64(NO_ROW));
                        let entity = g.load(g.index(entities, row));
                        let effect = g.shr(entry, g.u64(PLACE_BITS));
                        g.queue_effect(moves, effect, entity, site);
                    });
                });
            },
        );
    }

    /// The commands of one row, for the general path.
    fn queue_effect(&mut self, moves: &Moves, effect: V, entity: V, site: V) {
        let queue = |g: &mut Self, id: CommandId, bits: usize, mask: usize| {
            let found = g.band(effect, g.u64(mask as u64));
            g.if_(g.eq(found, g.u64(bits as u64)), |g| {
                let kind = g.u32(id.0 as u64);
                g.call("recs_append", &[kind, entity, g.size(0), site]);
            });
        };
        for (i, (_, by)) in moves.components.iter().enumerate() {
            for (id, bits) in by.iter().zip([ADD, REMOVE]) {
                if let Some(id) = *id {
                    queue(self, id, bits << (2 * i), 3 << (2 * i));
                }
            }
        }
        if let Some(id) = moves.despawn {
            queue(self, id, moves.dead(), moves.dead());
        }
    }

    /// Emit `recs_move_rows_{owner}_{table}`, unless an effect leads to a
    /// composition without a compiled table.
    fn typed_row_moves(&mut self, owner: usize, moves: &Rc<Moves>, table: usize) -> bool {
        let module = self.module;
        let signature = &module.world.tables[table].signature;
        if moves.despawn.is_some()
            && module.engine.is_some_and(|engine| {
                module.engine_graphics
                    && signature.iter().any(|id| {
                        engine.resources.get(id).copied().unwrap_or(0) & Engine::UI_COLLECTION != 0
                            || engine.id(Known::UiNode) == Some(*id)
                    })
            })
        {
            return false;
        }
        let mut targets = Vec::new();
        let mut groups = vec![NO_GROUP; moves.dead() + 1];
        for effect in moves.effects() {
            let wanted = moves.target(signature, effect);
            if wanted == *signature {
                continue;
            }
            let Some(target) = module
                .world
                .tables
                .iter()
                .position(|table| table.signature == wanted)
            else {
                return false;
            };
            let group = targets.iter().position(|&t| t == target);
            groups[effect] = group.unwrap_or_else(|| {
                targets.push(target);
                targets.len() - 1
            }) as u8;
        }
        if moves.despawn.is_some() {
            groups[moves.dead()] = targets.len() as u8;
        }
        let entries = self.ptr(U64);
        let name = format!("recs_move_rows_{owner}_{table}");
        self.func(&name, VOID, &[entries, U32], attr::NOINLINE);
        self.define(&name, |g, [first, n]| {
            g.replace_rows(moves, table, first, n);
            g.move_block(moves, table, &targets, &groups, first, n);
            g.move_each_row(moves, table, &targets, &groups, first, n);
        });
        true
    }

    /// Move the rows from the last to the first, so that the row that fills a
    /// hole is never one that waits.
    fn move_each_row(
        &mut self,
        moves: &Moves,
        source: usize,
        targets: &[usize],
        groups: &[u8],
        first: V,
        n: V,
    ) {
        let site = self.location(moves.span);
        let src = self.addr(self.g(&format!("recs_table_{source}")));
        let left = self.spill(n);
        self.while_(
            |g| g.ne(g.load(left), g.u32(0)),
            |g| {
                g.dec(left);
                let entry = g.load(g.index(first, g.load(left)));
                let row = g.band(entry, g.u64(NO_ROW));
                let row = g.cast(row, U32);
                let effect = g.shr(entry, g.u64(PLACE_BITS));
                let s = g.switch(effect);
                for (i, &target) in targets.iter().enumerate() {
                    for (effect, _) in groups.iter().enumerate().filter(|(_, g)| **g == i as u8) {
                        g.case(&s, effect as i128);
                    }
                    g.scope(|g| g.move_row(source, target, src, row, site));
                    g.brk();
                }
                if moves.despawn.is_some() {
                    g.case(&s, moves.dead() as i128);
                    g.scope(|g| {
                        g.despawn_or_replace(moves, source, row);
                    });
                    g.brk();
                }
                g.default(&s);
                g.brk();
                g.end_switch(s);
            },
        );
        self.mark_moved(moves);
        self.profile_add(super::super::profile::MIGRATIONS, self.cast(n, U64));
    }

    /// The spawn of the same system whose entities can take freed rows of `table`.
    fn replacing_spawn(&self, moves: &Moves, table: usize) -> Option<usize> {
        let ui = Engine::UI_COLLECTION | Engine::UI_DIRTY;
        moves.spawns.iter().copied().find(|&id| {
            let command = &self.module.commands.commands[id];
            matches!(command.action, Action::Spawn { table: to, .. } if to == table)
                && self.engine_command_mask(command) & ui == 0
                && !self.audio_table(table)
        })
    }

    fn is_command(&mut self, at: V, id: usize) -> V {
        if self.module.commands.commands.len() == 1 {
            return self.bool(true);
        }
        let commands = self.get("recs_commands");
        let kind = self.load(self.member(self.index(commands, at), "kind"));
        self.eq(kind, self.u32(id as u64))
    }

    /// Give the row of a dead entity to the one that command `at` spawns.
    fn replace_row(&mut self, id: usize, table: usize, row: V, at: V) {
        let command = &self.module.commands.commands[id];
        self.despawn_in_place(table, row, true);
        let commands = self.get("recs_commands");
        let value = self.load(self.index(commands, at));
        let cmd = self.temp(self.named("recs_command"));
        self.store(cmd, value);
        self.fill_spawned_row(id, table, command, cmd, row);
        let entity = self.field(cmd, "entity");
        let storage = self.addr(self.g(&format!("recs_table_{table}")));
        let entities = self.follow(storage, "entities");
        self.store(self.index(entities, row), entity);
        self.touch_dense_spawn(table, entity);
        let flags = self.engine_command_mask(command);
        if flags != 0 {
            let dirty = self.g("eng_dirty");
            let flags = self.u32(flags.into());
            self.compound(Arith::Or, dirty, flags);
        }
    }

    /// When the last commands spawn one entity for each of the `n` dead rows,
    /// replace them in order: no row moves. Return from the function if so.
    fn replace_rows(&mut self, moves: &Moves, table: usize, first: V, n: V) {
        let Some(id) = self.replacing_spawn(moves, table) else {
            return;
        };
        let count = self.g("recs_command_count");
        let waiting = self.load(count);
        let many = self.cast(n, SIZE);
        let enough = self.ge(waiting, many);
        self.if_(enough, |g| {
            let base = g.sub(waiting, many);
            let fits = g.spill(g.bool(true));
            g.range(SIZE, g.size(0), many, |g, i| {
                let entry = g.load(g.index(first, i));
                let effect = g.shr(entry, g.u64(PLACE_BITS));
                let dead = g.eq(effect, g.u64(moves.dead() as u64));
                let at = g.add(base, i);
                let spawns = g.is_command(at, id);
                let pair = g.band(dead, spawns);
                g.if_(g.not(pair), |g| {
                    g.store(fits, g.bool(false));
                    g.brk();
                });
            });
            g.if_(g.load(fits), |g| {
                g.range(SIZE, g.size(0), many, |g, i| {
                    let entry = g.load(g.index(first, i));
                    let row = g.band(entry, g.u64(NO_ROW));
                    let row = g.cast(row, U32);
                    let at = g.add(base, i);
                    g.replace_row(id, table, row, at);
                });
                g.store(count, base);
                g.mark_moved(moves);
                g.ret(None);
            });
        });
    }

    /// Free a row, or give it to the last entity of its table that waits.
    fn despawn_or_replace(&mut self, moves: &Moves, table: usize, row: V) {
        let erase = |g: &mut Self| {
            g.despawn_in_place(table, row, false);
            g.call(&format!("recs_erase_row_{table}"), &[row]);
        };
        let Some(id) = self.replacing_spawn(moves, table) else {
            erase(self);
            return;
        };
        let count = self.g("recs_command_count");
        let waiting = self.load(count);
        let at = self.sub(waiting, self.size(1));
        let waits = self.ne(waiting, self.size(0));
        let waits = self.and(waits, |g| g.is_command(at, id));
        self.if_else(
            waits,
            |g| {
                g.store(count, at);
                g.replace_row(id, table, row, at);
            },
            erase,
        );
    }

    fn move_row(&mut self, source: usize, target: usize, src: V, row: V, site: V) {
        let module = self.module;
        let dst = self.addr(self.g(&format!("recs_table_{target}")));
        let entity = self.load(self.index(self.follow(src, "entities"), row));
        let to = self.call("recs_append_row", &[dst, entity, site]);
        let last = self.dec(self.arrow(src, "count"));
        for key in self.change_columns(source).collect::<Vec<_>>() {
            let input = self.addr(self.g(&format!("recs_versions_{source}_{key}")));
            if self.has_change_rows(target, key) {
                let output = self.addr(self.g(&format!("recs_versions_{target}_{key}")));
                self.transfer_changes(key, &[output, to, input, row, last, site]);
            } else {
                self.erase_changes(key, &[input, row, last]);
            }
        }
        for &component in &module.world.tables[source].signature {
            if !self.stores_component(component) {
                continue;
            }
            let hole = self.seed_column(source, component, row);
            if module.world.tables[target].contains(component) {
                let out = self.seed_column(target, component, to);
                self.copy(out, hole);
            }
            let tail = self.seed_column(source, component, last);
            self.copy(hole, tail);
        }
        // The row can be the last one: its own slot is written after.
        self.call("recs_repair_row", &[src, row, last]);
        self.publish_row(target, to, entity);
        for &component in &module.world.tables[target].signature {
            let key = component.index();
            if self.has_change_rows(target, key) && !module.world.tables[source].contains(component)
            {
                let versions = self.addr(self.g(&format!("recs_versions_{target}_{key}")));
                self.call("recs_mark_change", &[versions, to, site]);
            }
        }
    }

    /// Report the moves to the renderer.
    fn mark_moved(&mut self, moves: &Moves) {
        let commands = &self.module.commands.commands;
        let flags = moves
            .components
            .iter()
            .flat_map(|(_, by)| by)
            .chain([&moves.despawn])
            .flatten()
            .fold(0, |flags, id| {
                flags | self.engine_command_mask(&commands[id.0])
            });
        if flags != 0 {
            let dirty = self.g("eng_dirty");
            let flags = self.u32(flags.into());
            self.compound(Arith::Or, dirty, flags);
        }
    }

    /// Move consecutive rows with one effect as blocks: their holes take the
    /// last rows of the table, which are consecutive too. Return from the
    /// function if so.
    fn move_block(
        &mut self,
        moves: &Moves,
        source: usize,
        targets: &[usize],
        groups: &[u8],
        first: V,
        n: V,
    ) {
        let site = self.location(moves.span);
        let start = self.load(self.index(first, self.u32(0)));
        let distance = self.sub(n, self.u32(1));
        let end = self.load(self.index(first, distance));
        let span = self.sub(end, start);
        let block = self.eq(span, self.cast(distance, U64));
        self.if_(block, |g| {
            let src = g.addr(g.g(&format!("recs_table_{source}")));
            let count = g.follow(src, "count");
            let row = g.band(start, g.u64(NO_ROW));
            let row = g.cast(row, U32);
            let end = g.add(row, n);
            let after = g.sub(count, end);
            let versions: Vec<_> = g.change_columns(source).collect();
            if !versions.is_empty() {
                // Marks move one at a time, which needs rows apart.
                g.if_(g.lt(after, n), |g| g.goto("rows"));
            }
            let fewer = g.lt(after, n);
            let fills = g.select(fewer, after, n);
            let effect = g.shr(start, g.u64(PLACE_BITS));
            let s = g.switch(effect);
            let leave = |g: &mut Self, part: Option<(usize, V)>| {
                for &key in &versions {
                    let input = g.addr(g.g(&format!("recs_versions_{source}_{key}")));
                    let kept = part.filter(|part| g.has_change_rows(part.0, key));
                    g.range(U32, g.u32(0), n, |g, i| {
                        let i = g.add(i, g.u32(1));
                        let from = g.sub(end, i);
                        let last = g.sub(count, i);
                        if let Some((target, to)) = kept {
                            let output = g.addr(g.g(&format!("recs_versions_{target}_{key}")));
                            let row = g.sub(from, row);
                            let row = g.add(to, row);
                            g.transfer_changes(key, &[output, row, input, from, last, site]);
                        } else {
                            g.erase_changes(key, &[input, from, last]);
                        }
                    });
                }
                g.fill_block(source, part.map(|part| part.0), row, n, count, fills);
                g.mark_moved(moves);
                g.ret(None);
            };
            for (i, &target) in targets.iter().enumerate() {
                for (effect, _) in groups.iter().enumerate().filter(|(_, g)| **g == i as u8) {
                    g.case(&s, effect as i128);
                }
                g.scope(|g| {
                    let dst = g.addr(g.g(&format!("recs_table_{target}")));
                    let to = g.follow(dst, "count");
                    let needed = g.add(to, n);
                    g.if_(g.gt(needed, g.u32(NO_ROW)), |g| g.goto("rows"));
                    g.if_(g.gt(needed, g.follow(dst, "capacity")), |g| {
                        g.call("recs_grow_archetype", &[dst, needed, site]);
                    });
                    g.store(g.arrow(dst, "count"), needed);
                    g.profile_add(super::super::profile::MIGRATIONS, g.cast(n, U64));
                    leave(g, Some((target, to)));
                });
            }
            if moves.despawn.is_some() {
                g.case(&s, moves.dead() as i128);
                g.scope(|g| {
                    g.range(U32, row, end, |g, row| {
                        g.despawn_in_place(source, row, true);
                    });
                    leave(g, None);
                });
            }
            g.default(&s);
            g.ret(None);
            g.end_switch(s);
        });
        self.label("rows");
    }

    /// Copy `n` rows to the end of `target`, if any, then close the hole.
    fn fill_block(
        &mut self,
        source: usize,
        target: Option<usize>,
        row: V,
        n: V,
        count: V,
        fills: V,
    ) {
        let module = self.module;
        let src = self.addr(self.g(&format!("recs_table_{source}")));
        let tail = self.sub(count, fills);
        let mut columns = Vec::new();
        for &component in &module.world.tables[source].signature {
            if self.stores_component(component) {
                let output = target
                    .filter(|&target| module.world.tables[target].contains(component))
                    .map(|target| self.column_base(target, component));
                columns.push((self.column_base(source, component), output));
            }
        }
        let entities = self.follow(src, "entities");
        let moved = target.map(|target| {
            let dst = self.addr(self.g(&format!("recs_table_{target}")));
            let to = self.sub(self.follow(dst, "count"), n);
            (target, dst, to)
        });
        columns.push((
            entities,
            moved.map(|(_, dst, _)| self.follow(dst, "entities")),
        ));
        for (input, output) in columns {
            let size = self.size_of(self.pointee(input.t));
            if size == 0 {
                continue;
            }
            let hole = self.addr(self.index(input, row));
            if let (Some(output), Some((_, _, to))) = (output, moved) {
                let bytes = self.mul(self.cast(n, SIZE), self.size(size));
                let out = self.addr(self.index(output, to));
                self.memcpy(out, hole, bytes);
            }
            let bytes = self.mul(self.cast(fills, SIZE), self.size(size));
            let from = self.addr(self.index(input, tail));
            self.memcpy(hole, from, bytes);
        }
        let slots = self.get("recs_slots");
        let bytes = self.ptr(U8);
        let slots = self.cast(slots, bytes);
        let stride = self.size(self.size_of(self.named("recs_slot")));
        let place = |g: &mut Self, table: usize, entities: V, first: V, n: V| {
            let table = g.u32(table as u64);
            g.call(
                "recs_place_entities",
                &[entities, first, n, slots, stride, table],
            );
        };
        place(self, source, entities, row, fills);
        if let Some((target, dst, to)) = moved {
            let entities = self.follow(dst, "entities");
            place(self, target, entities, to, n);
            let end = self.add(to, n);
            for &component in &module.world.tables[target].signature {
                let key = component.index();
                if self.has_change_rows(target, key)
                    && !module.world.tables[source].contains(component)
                {
                    let site = self.cstr("component command");
                    let versions = self.addr(self.g(&format!("recs_versions_{target}_{key}")));
                    self.range(U32, to, end, |g, row| {
                        g.call("recs_mark_change", &[versions, row, site]);
                    });
                }
            }
        }
        let kept = self.sub(count, n);
        self.store(self.arrow(src, "count"), kept);
    }

    /// End an entity whose row is about to be overwritten.
    fn despawn_in_place(&mut self, table: usize, row: V, drop: bool) {
        let module = self.module;
        let src = self.addr(self.g(&format!("recs_table_{table}")));
        let entity = self.load(self.index(self.follow(src, "entities"), row));
        self.keep_dense(entity, |g, old| {
            let held = module.world.tables[table].contains(old);
            held.then(|| {
                let place = g.seed_column(table, old, row);
                g.addr(place)
            })
        });
        let index = self.cast(entity, U32);
        self.clear_projection_rows(index);
        if !module.relations.is_empty() {
            self.call("recs_unlink_entity", &[entity]);
        }
        for &component in &module.world.tables[table].signature {
            let ty = Type::Record(component);
            if drop && self.stores_component(component) && module.layouts.get(ty).owned {
                let place = self.seed_column(table, component, row);
                self.drop_value(ty, place);
            }
        }
        self.touch_dense_despawn(entity);
        if module.uses_spatial_audio() {
            self.audio_touch(entity, false, true);
        }
        let slots = self.get("recs_slots");
        let slot = self.addr(self.index(slots, index));
        self.call("recs_release_slot", &[slot, index]);
    }
}
