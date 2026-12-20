use super::super::{low::*, verify::Verified};
use super::query::ScanClone;
use super::target::Target;
use crate::ir::{AccessMode, Constant, ConstantId, Site, Type};
use crate::source::{Source, Span};
use std::fmt::Write;

pub(super) fn emit(
    source: &Source<'_>,
    module: Verified<'_>,
    target: &Target,
    max_catch_up: u32,
    artifact: super::Artifact,
) -> Unit {
    let module = module.module();
    let lines = std::iter::once(0)
        .chain(
            source
                .text()
                .match_indices('\n')
                .map(|(offset, _)| offset + 1),
        )
        .collect();
    let mut c = C {
        module,
        feedback_scans: &module.execution.feedback_scans,
        feedback_projections: &module.execution.feedback_projections,
        fusions: &module.execution.fusions,
        state_dispatch: &module.execution.state_dispatch,
        source,
        lines,
        out: String::new(),
        images: super::data::Images::new(artifact),
        indent: 0,
        services: Services::default(),
        fixed_parent: None,
        mesh_runs: Default::default(),
        records: vec![RecordUse::default(); module.records.len()],
        arrays: vec![RecordUse::default(); module.layouts.arrays.len()],
        arrays_done: vec![false; module.layouts.arrays.len()],
    };
    let engine = c.program();
    let body = std::mem::take(&mut c.out);
    c.types_and_helpers();
    let types = std::mem::take(&mut c.out);
    if !module.host.timers.is_empty() {
        writeln!(c.out, "#define RECS_MAX_CATCH_UP UINT32_C({max_catch_up})").unwrap();
    }
    if !module.host.machines.is_empty() {
        let limit = module.host.max_transition_waves;
        writeln!(c.out, "#define RECS_MAX_TRANSITION_WAVES UINT32_C({limit})").unwrap();
    }
    let configuration = std::mem::take(&mut c.out);
    c.prelude(target, &configuration);
    c.out.push_str(&types);
    let start = c.out.len();
    c.out.push_str(&body);
    let engine = engine.map(|unit| Engine {
        interface: unit.interface,
        body: start + unit.body.start..start + unit.body.end,
    });
    Unit {
        source: c.out,
        images: c.images.tables,
        engine,
    }
}

/// Native builds can store large initializers separately from the C source.
pub struct Unit {
    pub source: String,
    pub(super) images: Vec<super::data::Image>,
    engine: Option<Engine>,
}

struct Engine {
    interface: String,
    body: std::ops::Range<usize>,
}

impl Unit {
    /// Separate the engine from the program. Return the engine source, then
    /// the program source in two parts. Both define `RECS_SPLIT_ENGINE`.
    pub(super) fn split(&self) -> Option<(String, [&str; 2])> {
        let engine = self.engine.as_ref()?;
        let mut unit = String::from("#define _POSIX_C_SOURCE 200809L\n#define RECS_SPLIT_ENGINE\n");
        for header in HEADERS.into_iter().chain(["math.h", "stdio.h", "stdlib.h"]) {
            writeln!(unit, "#include <{header}>").unwrap();
        }
        unit.push_str(include_str!("../runtime/failure.c"));
        unit.push_str(&engine.interface);
        unit.push_str(&self.source[engine.body.clone()]);
        let parts = [
            &self.source[..engine.body.start],
            &self.source[engine.body.end..],
        ];
        Some((unit, parts))
    }
}

const HEADERS: [&str; 10] = [
    "stdbool.h",
    "stdint.h",
    "stddef.h",
    "limits.h",
    "float.h",
    "string.h",
    "signal.h",
    "time.h",
    "sys/select.h",
    "errno.h",
];

#[derive(Default)]
pub(super) struct Services {
    string: bool,
    retain: bool,
    drop: bool,
    equal: bool,
    pub(super) failure: bool,
    pub(super) loan: bool,
    pub(super) join: bool,
    pub(super) print: bool,
    integer_text: bool,
    float_text: bool,
    pub(super) math: bool,
    pub(super) floor: bool,
    pub(super) seconds: bool,
    /// Enums whose variant names are formatted.
    enum_names: std::collections::BTreeSet<usize>,
}

#[derive(Clone, Copy, Default)]
struct RecordUse {
    layout: bool,
    retain: bool,
    drop: bool,
    equal: bool,
}

pub(super) struct C<'a, 's> {
    pub(super) module: &'a Module<'a>,
    pub(super) feedback_scans: &'a [usize],
    pub(super) feedback_projections: &'a std::collections::BTreeSet<usize>,
    pub(super) fusions: &'a crate::native::execution::fusion::Fusions,
    pub(super) state_dispatch: &'a crate::native::execution::state_dispatch::StateDispatch,
    pub(super) source: &'s Source<'s>,
    pub(super) lines: Vec<usize>,
    pub(super) out: String,
    pub(super) images: super::data::Images,
    pub(super) indent: usize,
    pub(super) services: Services,
    pub(super) mesh_runs: super::engine_tree::MeshRuns,
    pub(super) fixed_parent: Option<usize>,
    records: Vec<RecordUse>,
    /// Array types in use. Only `layout` and `equal` apply: elements are plain data.
    arrays: Vec<RecordUse>,
    arrays_done: Vec<bool>,
}

impl C<'_, '_> {
    fn prelude(&mut self, target: &Target, configuration: &str) {
        writeln!(self.out, "/* Generated by RECS for {}. */", target.name).unwrap();
        if self.module.engine_graphics {
            self.out.push_str("#define RECS_ENGINE_SDL3 1\n");
        }
        self.out
            .push_str("#ifndef _POSIX_C_SOURCE\n#define _POSIX_C_SOURCE 200809L\n#endif\n");
        for header in HEADERS {
            writeln!(self.out, "#include <{header}>").unwrap();
        }
        let use_ = &self.services;
        for (needed, header) in [
            (use_.math, "math.h"),
            (use_.failure || use_.loan, "stdio.h"),
            (
                use_.failure || use_.loan || use_.drop || use_.join,
                "stdlib.h",
            ),
        ] {
            if needed {
                writeln!(self.out, "#include <{header}>").unwrap();
            }
        }
        self.out.push_str(configuration);
        self.out.push('\n');
        for (needed, fragment) in [
            (true, include_str!("../runtime/base.c")),
            (use_.failure, include_str!("../runtime/failure.c")),
            (use_.loan, include_str!("../runtime/loan.c")),
            (use_.string, include_str!("../runtime/string_type.c")),
            (use_.retain, include_str!("../runtime/string_retain.c")),
            (use_.drop, include_str!("../runtime/string_drop.c")),
            (use_.equal, include_str!("../runtime/string_equal.c")),
            (
                use_.join || use_.print,
                include_str!("../runtime/text_piece.c"),
            ),
            (use_.print, include_str!("../runtime/print.c")),
            (use_.join, include_str!("../runtime/string_join.c")),
            (
                use_.integer_text || use_.float_text,
                include_str!("../runtime/digits.c"),
            ),
            (use_.integer_text, include_str!("../runtime/integer_text.c")),
            (use_.float_text, include_str!("../runtime/decimal.c")),
            (use_.float_text, include_str!("../runtime/float_text.c")),
            (use_.seconds, include_str!("../runtime/seconds.c")),
            (use_.floor, include_str!("../runtime/floor.c")),
            (true, include_str!("../runtime/host_options.c")),
            (true, include_str!("../runtime/host_clock.c")),
        ] {
            if needed {
                self.out.push_str(fragment);
                self.out.push('\n');
            }
        }
        // One constant table per formatted enum: printing a variant is one load.
        for &id in &self.services.enum_names {
            let range = self.module.enum_variants[id].clone();
            write!(
                self.out,
                "static const recs_piece recs_variants_{id}[] = {{"
            )
            .unwrap();
            for name in &self.module.variant_names[range.start as usize..range.end as usize] {
                write!(self.out, "{{\"{name}\", {}}}, ", name.len()).unwrap();
            }
            self.out.push_str("};\n");
        }
    }

    fn types_and_helpers(&mut self) {
        for &owner in self.module.layouts.order.iter().rev() {
            let needed = self.records[owner.index()];
            if !needed.layout {
                continue;
            }
            for raw in self.module.records[owner.index()].clone() {
                let ty = self.module.field_types[raw as usize];
                self.use_type(ty);
                if needed.retain && self.module.layouts.get(ty).owned {
                    self.use_retain(ty);
                }
                if needed.drop && self.module.layouts.get(ty).owned {
                    self.use_drop(ty);
                }
                if needed.equal {
                    self.use_equal(ty);
                }
            }
        }
        // Equality of an array needs equality of its element.
        for index in (0..self.arrays.len()).rev() {
            if self.arrays[index].equal {
                let element = self.module.layouts.arrays[index].element;
                self.use_equal(element);
                self.use_type(element);
            }
        }
        for &owner in &self.module.layouts.order {
            let needed = self.records[owner.index()];
            if !needed.layout {
                continue;
            }
            let ty = Type::Record(owner);
            let name = c_type(ty);
            let members = self.module.records[owner.index()].clone();
            for raw in members.clone() {
                if let Type::Array(id) = self.module.field_types[raw as usize] {
                    self.array_definition(id.index());
                }
            }
            let layout = self.module.layouts.get(ty);
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            if members.is_empty() {
                self.line(format_args!("uint8_t unit;"));
            }
            for raw in members.clone() {
                let ty = c_type(self.module.field_types[raw as usize]);
                self.line(format_args!("{ty} m{raw};"));
            }
            self.indent -= 1;
            self.line(format_args!("}} {name};"));
            self.line(format_args!("_Static_assert(sizeof({name}) == {} && _Alignof({name}) == {}, \"{name} layout\");", layout.size, layout.align));
            for raw in members.clone() {
                let offset = self.module.layouts.offsets[raw as usize];
                self.line(format_args!("_Static_assert(offsetof({name}, m{raw}) == {offset}, \"{name}.m{raw} offset\");"));
            }
            for (enabled, action) in [(needed.retain, "retain"), (needed.drop, "drop")] {
                if !enabled {
                    continue;
                }
                let helper = stem(ty);
                self.line(format_args!(
                    "static inline void recs_{action}_{helper}(const {name} *value) {{"
                ));
                self.indent += 1;
                for raw in members.clone() {
                    let ty = self.module.field_types[raw as usize];
                    if self.module.layouts.get(ty).owned {
                        let member = format!("value->m{raw}");
                        self.line(format_args!(
                            "recs_{action}_{}({});",
                            stem(ty),
                            helper_arg(ty, &member)
                        ));
                    }
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if needed.equal {
                self.line(format_args!(
                    "static inline bool recs_equal_{}(const {name} *left, const {name} *right) {{",
                    stem(ty)
                ));
                self.indent += 1;
                for raw in members {
                    let ty = self.module.field_types[raw as usize];
                    let left = format!("left->m{raw}");
                    let right = format!("right->m{raw}");
                    let equal = equal_args(ty, &helper_arg(ty, &left), &helper_arg(ty, &right));
                    self.line(format_args!("if (!({equal})) return false;"));
                }
                self.line(format_args!("return true;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.out.push('\n');
        }
        for index in 0..self.arrays.len() {
            self.array_definition(index);
        }
    }

    /// A struct wraps the elements so arrays assign and pass by value.
    /// Inner arrays and element records come first.
    fn array_definition(&mut self, index: usize) {
        if !self.arrays[index].layout || std::mem::replace(&mut self.arrays_done[index], true) {
            return;
        }
        let array = self.module.layouts.arrays[index];
        if let Type::Array(inner) = array.element {
            self.array_definition(inner.index());
        }
        let ty = Type::Array(crate::ir::ArrayId(index as u32));
        let name = c_type(ty);
        let element = c_type(array.element);
        let length = array.length;
        self.line(format_args!(
            "typedef struct {{ {element} v[{length}]; }} {name};"
        ));
        if self.arrays[index].equal {
            self.line(format_args!(
                "static inline bool recs_equal_a{index}(const {name} *left, const {name} *right) {{"
            ));
            self.indent += 1;
            let left = helper_arg(array.element, "left->v[i]");
            let right = helper_arg(array.element, "right->v[i]");
            let equal = equal_args(array.element, &left, &right);
            self.line(format_args!(
                "for (uint32_t i = 0; i < {length}; ++i) if (!({equal})) return false;"
            ));
            self.line(format_args!("return true;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn program(&mut self) -> Option<super::engine::EngineUnit> {
        let engine = self.engine_runtime();
        if self.has_tweens()
            || self.module.world.dynamic
            || self.module.relations.values().any(|r| r.graph())
            || !self.module.host.events.is_empty()
            || !self.module.host.cascading_hooks.is_empty()
            || !self.module.host.row_reactions.is_empty()
            || !self.module.host.row_address_resources.is_empty()
            || self.module.host.uses_subscriptions()
            || self.has_changes()
        {
            self.out.push_str(include_str!("../runtime/storage.c"));
        }
        if self.module.host.uses_subscriptions() {
            if !self.module.host.feedback.is_empty() {
                self.line(format_args!("#define RECS_READ_MEMBERSHIP"));
            }
            self.out
                .push_str(include_str!("../runtime/derived_reads.c"));
            if !self.module.host.scoped_projection_captures.is_empty() {
                self.line(format_args!("static uint32_t recs_projection_capture;"));
            }
        }
        self.tween_storage();
        self.feedback_storage();
        if self.module.world.dynamic {
            self.dynamic_storage();
        }
        self.change_runtime();
        self.world_storage();
        self.projection_storage();
        self.relation_storage();
        self.row_reaction_storage();
        self.changes_storage();
        if self.module.world.dynamic {
            self.command_helpers();
        }
        let construct = self.world_constructor();
        for (index, global) in self.module.globals.iter().enumerate() {
            let Some(global) = global else {
                continue;
            };
            self.use_type(global.ty);
            let ty = c_type(global.ty);
            let qualifier = if global.mutable { "" } else { "const " };
            let data = self.prepared(global.initial, global.ty, true);
            self.line(format_args!("static {qualifier}{ty} g{index} = {data};"));
        }
        if self.module.globals.iter().any(Option::is_some) {
            self.out.push('\n');
        }
        for (index, function) in self.module.functions.iter().enumerate() {
            if let Some(function) = function
                && !self.fusions.contains(index)
            {
                let signature = self.signature(index, function);
                self.line(format_args!("{signature};"));
            }
        }
        self.host_storage();
        self.event_storage();
        self.projection_helpers();
        self.out.push('\n');
        for (index, function) in self.module.functions.iter().enumerate() {
            let Some(function) = function else {
                continue;
            };
            if self.fusions.contains(index) {
                continue;
            }
            if let Some(expr) = &function.expression
                && !self.module.host.activation_handles_condition(index)
                && !self
                    .module
                    .host
                    .row_guards
                    .values()
                    .any(|&owner| owner == index)
            {
                self.expression(index, function, expr);
            }
            if !function.blocks.is_empty() {
                self.function(index, function);
            }
        }
        self.fused_functions();
        self.host_helpers();
        self.feedback_helpers();
        if self.module.world.dynamic {
            self.feedback_bound_value_helper();
        }
        if self.has_composition_feedback() {
            self.composition_feedback_helpers();
        }
        self.row_reaction_helpers();
        self.event_routes();
        self.host(construct);
        engine
    }

    fn expression(&mut self, index: usize, function: &Function, expr: &Expression) {
        let signature = if function.blocks.is_empty() {
            self.signature(index, function)
        } else {
            format!("static bool recs_guard_{index}(void)")
        };
        self.line(format_args!("{signature} {{"));
        self.indent += 1;
        self.temps(expr.temps.clone());
        self.steps(expr.code.clone());
        self.line(format_args!("return {};", t(expr.result)));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn signature(&mut self, index: usize, function: &Function) -> String {
        self.use_type(function.result);
        let result = if function.result == Type::Unit {
            "void".into()
        } else {
            c_type(function.result)
        };
        let inline = if function.inline {
            "inline __attribute__((always_inline)) "
        } else {
            ""
        };
        let mut s = format!("static {inline}{result} f{index}(");
        let hidden = &self.module.loans.parameters[index];
        let event = self.module.host.handlers.get(&index);
        if let Some(&(event, local, _)) = event {
            let ty = Type::Record(event);
            self.use_type(ty);
            write!(s, "const {} *l{}", c_type(ty), local.index()).unwrap();
        } else if self.module.host.row_reactions.contains_key(&index) {
            s.push_str("bool recs_observe_rows");
        } else if function.parameters.is_empty() && hidden.is_empty() {
            s.push_str("void");
        }
        for (i, local) in function.parameters.clone().enumerate() {
            let ty = self.module.local_types[local as usize];
            self.use_type(ty);
            if i != 0 {
                s.push_str(", ");
            }
            write!(
                s,
                "{}l{local}",
                declaration(ty, self.module.storage[local as usize])
            )
            .unwrap();
            if self.module.host.projection_parameters.contains(&local) {
                write!(s, ", recs_projection_reference p{local}").unwrap();
            }
        }
        for (i, param) in hidden.iter().enumerate() {
            if i != 0 || !function.parameters.is_empty() || event.is_some() {
                s.push_str(", ");
            }
            let id = param.id;
            write!(s, "const void *a{id}").unwrap();
            if param.trace {
                self.services.loan = true;
                write!(s, ", const recs_loan_frame *c{id}").unwrap();
            }
        }
        s.push(')');
        s
    }

    pub(super) fn function_locals(&mut self, index: usize, function: &Function) {
        let inputs =
            function.parameters.len() + usize::from(self.module.host.handlers.contains_key(&index));
        for local in function.locals.iter().skip(inputs) {
            let index = local.index();
            if self.module.world_use.shared_slots.get(local) == Some(local) {
                self.line(format_args!("const recs_slot *slot_{index};"));
            }
            if self.module.world_use.point_fields.contains_key(local) {
                self.line(format_args!("uint32_t l{index};"));
                continue;
            }
            if self.module.world_use.field_scan(*local).is_some() {
                continue;
            }
            if self.module.storage[index] != Storage::Value && !self.module.world_use.locals[index]
            {
                continue;
            }
            let ty = self.module.local_types[index];
            self.use_type(ty);
            let mut storage = self.module.storage[index];
            if storage == Storage::Exclusive
                && let Type::Record(component) = ty
                && self.module.world_use.read_only(component)
            {
                storage = Storage::Shared;
            }
            self.line(format_args!("{}l{index};", declaration(ty, storage)));
            if self.module.host.point_version_locals.contains(&local.0) {
                self.line(format_args!("recs_changed_column *l{index}_versions;"));
                self.line(format_args!("uint32_t l{index}_row;"));
            }
        }
        for block in function.blocks.clone() {
            if let Exit::Present { input, alias, .. } = self.module.blocks[block].exit
                && self.memoized_presence(block, input, alias)
            {
                let index = alias.index();
                self.line(format_args!("uint64_t memo{index} = 0;"));
                self.line(format_args!("void *memo{index}_at = NULL;"));
            }
        }
    }

    /// A lookup through the target of a pair term usually repeats: a prefab
    /// spawns its parts together, so neighbouring rows share their target.
    /// Structural changes wait for publication, so a found address stays
    /// valid for the whole invocation and the last lookup can be reused.
    pub(super) fn memoized_presence(
        &self,
        block: usize,
        input: Presence,
        alias: crate::ir::LocalId,
    ) -> bool {
        let Presence::Dynamic(_) = input else {
            return false;
        };
        let Type::Record(component) = self.module.local_types[alias.index()] else {
            return false;
        };
        if self.module.projections.contains_key(&component.index())
            || self.module.host.point_version_locals.contains(&alias.0)
            || self
                .module
                .host
                .point_version_components
                .contains(&component.index())
            || self.module.world_use.shared_slots.contains_key(&alias)
            || self.module.host.subscription_blocks.contains(&block)
        {
            return false;
        }
        self.module.target_presences.contains(&alias)
    }

    fn function(&mut self, index: usize, function: &Function) {
        let signature = self.signature(index, function);
        self.line(format_args!("{signature} {{"));
        self.indent += 1;
        if self.tween_function(index, function) || self.engine_function(index, function) {
            self.indent -= 1;
            self.line(format_args!("}}"));
            return;
        }
        if let Some(lookup) = self.module.world_use.lookups.get(&index) {
            let bytes: Vec<_> = lookup
                .slots
                .iter()
                .flat_map(|slot| slot.to_le_bytes())
                .collect();
            super::data::table(
                &mut self.out,
                "const ",
                "uint32_t",
                "slots",
                lookup.slots.len(),
                &bytes,
            );
            self.line(format_args!("size_t key = 0;"));
            for &(arg, min, width) in &lookup.axes {
                self.line(format_args!("key *= {width};"));
                self.line(format_args!("{{"));
                self.line(format_args!(
                    "const uint64_t axis = (uint64_t)((int64_t)l{} - ({min}LL));",
                    arg.index()
                ));
                self.line(format_args!(
                    "if (axis >= {width}) return UINT64_C({});",
                    lookup.missing
                ));
                self.line(format_args!("key += axis;"));
                self.line(format_args!("}}"));
            }
            let base = crate::native::world::STATIC_HANDLE_BASE;
            self.line(format_args!("return UINT64_C({base}) | slots[key];"));
            self.line(format_args!("#undef slots"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            return;
        }
        self.function_locals(index, function);
        let first = if !function.scans.is_empty()
            && self
                .module
                .host
                .row_guards
                .get(&function.scans.start)
                .is_some_and(|&owner| !self.module.host.activation_handles_condition(owner))
        {
            function.temps.start
        } else {
            function
                .expression
                .as_ref()
                .map_or(function.temps.start, |expr| expr.temps.end)
        };
        self.temps(first..function.temps.end);
        for scan in function.scans.clone() {
            self.scan_locals(scan);
        }
        // Entry comes first. GCC can fold the labels independently of optimization level.
        // Emit labels only when a control-flow edge can name them.
        let mut named = vec![false; function.blocks.len()];
        let mut cloned = vec![false; function.blocks.len()];
        for id in function.scans.clone() {
            if let Some(count) = &self.module.world_use.scans[id].cardinality {
                for block in &count.body {
                    cloned[block.0 - function.blocks.start] = true;
                }
            }
            if self.cloned_scan(id)
                && let Some(small) = &self.module.world_use.scans[id].small
            {
                named[small.next.0 - function.blocks.start] = true;
                for block in &small.blocks {
                    cloned[block.0 - function.blocks.start] = true;
                }
            }
        }
        for index in function.blocks.clone() {
            let exit = self.module.blocks[index].exit;
            if matches!(exit, Exit::Jump(target) if target.0 == index + 1) {
                continue;
            }
            for target in exit.targets().into_iter().flatten() {
                named[target.0 - function.blocks.start] = true;
            }
        }
        for block in function.blocks.clone() {
            if let Exit::ScanNext { scan, .. } = self.module.blocks[block].exit
                && (self.module.host.row_guards.get(&scan) == Some(&index)
                    || !self.module.scans[scan].projections.is_empty()
                    || self.module.host.row_reaction_scans.contains_key(&scan))
            {
                named[block - function.blocks.start] = true;
            }
        }
        for (relative, (name, cloned)) in named.into_iter().zip(cloned).enumerate() {
            if cloned {
                continue;
            }
            let index = function.blocks.start + relative;
            if name {
                writeln!(self.out, "b{index}:;").unwrap();
            }
            let next = Some(BlockId(index + 1));
            self.emit_block(BlockId(index), function.result, next, None);
        }
        self.indent -= 1;
        self.line(format_args!("}}\n"));
    }

    pub(super) fn temps(&mut self, range: std::ops::Range<usize>) {
        for index in range {
            let ty = self.module.ty(Temp(index));
            self.use_type(ty);
            if self.module.views[index] {
                self.line(format_args!("const {} *t{index};", c_type(ty)));
            } else {
                self.line(format_args!(
                    "{}t{index};",
                    declaration(ty, self.module.references[index])
                ));
            }
        }
    }

    pub(super) fn emit_block(
        &mut self,
        id: BlockId,
        result: Type,
        next: Option<BlockId>,
        clone: Option<ScanClone<'_>>,
    ) {
        let block = &self.module.blocks[id.0];
        self.steps(block.code.clone());
        let label =
            |id: BlockId| clone.map_or_else(|| format!("b{}", id.0), |clone| clone.label(id));
        match block.exit {
            Exit::Jump(target) if Some(target) == next => {}
            Exit::Jump(target) => self.line(format_args!("goto {};", label(target))),
            Exit::Branch(cond, yes, no) => self.line(format_args!(
                "if ({}) goto {}; else goto {};",
                t(cond),
                label(yes),
                label(no)
            )),
            Exit::StaticPresence {
                location,
                alias,
                next,
                ..
            } => {
                if let Some(at) = location {
                    if self.module.host.subscription_blocks.contains(&id.0)
                        && self.module.world.dynamic
                    {
                        let Type::Record(key) = self.module.local_types[alias.index()] else {
                            unreachable!("point record")
                        };
                        self.capture_membership(
                            &format!("UINT64_C({})", at.handle()),
                            key.index(),
                            "0",
                        );
                    }
                    self.bind_static(at, alias, Site::Flow(block.origin));
                    if self.module.world.dynamic && self.module.world_use.locals[alias.index()] {
                        let Type::Record(key) = self.module.local_types[alias.index()] else {
                            unreachable!()
                        };
                        let capture = self.module.host.subscription_blocks.contains(&id.0);
                        self.capture_value_binding(
                            capture,
                            &format!("UINT64_C({})", at.handle()),
                            key.index(),
                            "0",
                            &format!("l{}", alias.index()),
                        );
                    }
                }
                self.line(format_args!("goto {};", label(next)));
            }
            Exit::EmptyScan { end, .. } => self.line(format_args!("goto {};", label(end))),
            Exit::Present {
                input,
                alias,
                yes,
                no,
                ..
            } => {
                let known_table = match (input, clone) {
                    (Presence::Scan { scan, .. }, Some(clone)) if scan == clone.scan => {
                        Some(clone.table)
                    }
                    _ => None,
                };
                if self.module.host.subscription_blocks.contains(&id.0) && self.module.world.dynamic
                {
                    match input {
                        Presence::Dynamic(entity) => {
                            let Type::Record(key) = self.module.local_types[alias.index()] else {
                                unreachable!("point record")
                            };
                            if !self.module.projections.contains_key(&key.index()) {
                                self.capture_membership(&t(entity), key.index(), "0");
                            }
                        }
                        Presence::Pair {
                            relation,
                            source,
                            target,
                        } => {
                            self.capture_membership(&t(source), relation.index(), &t(target));
                        }
                        Presence::Scan { scan, .. } => {
                            let Type::Record(key) = self.module.local_types[alias.index()] else {
                                unreachable!("optional query component")
                            };
                            self.capture_membership(
                                &format!("q{scan}_virtual_sources[q{scan}_row]"),
                                key.index(),
                                "0",
                            );
                        }
                        Presence::OptionalLocal { .. } => {}
                    }
                }
                let memo = self.memoized_presence(id.0, input, alias).then_some(alias);
                self.present(
                    input,
                    alias,
                    &label(yes),
                    &label(no),
                    Site::Flow(block.origin),
                    known_table,
                    self.module.world.dynamic
                        && self.module.host.subscription_blocks.contains(&id.0),
                    memo.is_some(),
                );
            }
            Exit::ScanStart { scan, next } => {
                if self.feedback_scans.binary_search(&scan).is_ok() {
                    self.line(format_args!(
                        "if (recs_active_reads) recs_record_membership(recs_active_reads, 0, RECS_QUERY_MEMBERSHIP, {scan});"
                    ));
                }
                self.scan_start(scan, next);
            }
            Exit::ScanNext { scan, row, end } => {
                if self.cloned_scan(scan)
                    && let Some(small) = &self.module.world_use.scans[scan].small
                {
                    self.small_scan(scan, small, row, end, result);
                } else {
                    self.scan_next(scan, row, end, id);
                }
            }
            Exit::Return(Some(value)) if result != Type::Unit => {
                self.line(format_args!("return {};", t(value)))
            }
            Exit::Return(_) => self.line(format_args!("return;")),
        }
    }

    pub(super) fn steps(&mut self, range: std::ops::Range<usize>) {
        let mut refreshed = Vec::new();
        for index in range {
            let step = &self.module.steps[index];
            // These operations can change a source, enter a different capture
            // scope, or rebind an alias. Start a new proof after each one.
            if matches!(
                step.op,
                Op::Store(..)
                    | Op::Call(..)
                    | Op::Command { .. }
                    | Op::Observe(..)
                    | Op::Derived(..)
                    | Op::ShortCircuit { .. }
                    | Op::Emit(..)
                    | Op::Transition(..)
                    | Op::Bind(..)
                    | Op::EndLocal(..)
            ) {
                refreshed.clear();
            }
            match &step.op {
                Op::Literal(out, constant) => {
                    let value = self.constant(constant, self.module.ty(*out), false);
                    self.line(format_args!("{} = {value};", t(*out)));
                }
                Op::Prepared(out, id) => {
                    let value = self.prepared(*id, self.module.ty(*out), false);
                    self.line(format_args!("{} = {value};", t(*out)));
                }
                Op::Read { out, place, .. } => {
                    self.refresh_projection_read(*place, &mut refreshed);
                    let site = Site::Value(self.module.places[place.0].origin);
                    let place = self.address(*place);
                    let ty = self.module.ty(*out);
                    self.loan_checks(
                        site,
                        AccessMode::Read,
                        None,
                        &format!("&{place}"),
                        ty,
                        false,
                    );
                    if self.module.host.dynamic_read_steps.contains(&index)
                        || self.module.host.subscription_reads.contains(&index)
                    {
                        let mut check = "recs_active_reads".to_owned();
                        if let Some(excluded) =
                            self.module.host.subscription_read_exclusions.get(&index)
                        {
                            for field in excluded {
                                write!(check, " && recs_projection_capture != {}", field + 1)
                                    .unwrap();
                            }
                        }
                        self.line(format_args!("if ({check}) recs_record_read(recs_active_reads, &{place}, sizeof({place}));"));
                    }
                    if self.module.views[out.0] {
                        self.line(format_args!("{} = &{place};", t(*out)));
                    } else {
                        self.line(format_args!("{} = {place};", t(*out)));
                        self.retain_value(ty, &t(*out));
                    }
                }
                Op::Borrow(out, place, site) => {
                    let pointer = t(*out);
                    self.line(format_args!("{pointer} = &{};", self.address(*place)));
                    let mode = if self.module.references[out.0] == Storage::Exclusive {
                        AccessMode::Write
                    } else {
                        AccessMode::Read
                    };
                    self.loan_checks(
                        Site::Value(*site),
                        mode,
                        None,
                        &pointer,
                        self.module.ty(*out),
                        false,
                    );
                    // A borrowed field reaches the callee without its ECS
                    // component type, so the callee cannot mark the store.
                    if mode == AccessMode::Write
                        && matches!(
                            self.module.places[place.0].address,
                            Address::Field(..) | Address::Index(..)
                        )
                    {
                        let dirty = self.store_dirty(*place);
                        if dirty != 0 {
                            self.line(format_args!("eng_dirty |= {dirty}u;"));
                        }
                    }
                }
                Op::TakeField(out, base, field) => {
                    let ty = self.module.ty(*base);
                    let Type::Record(owner) = ty else {
                        unreachable!("verified field");
                    };
                    self.line(format_args!(
                        "{} = {}.m{};",
                        t(*out),
                        t(*base),
                        field.index()
                    ));
                    for raw in self.module.records[owner.index()].clone() {
                        if raw as usize != field.index() {
                            let ty = self.module.field_types[raw as usize];
                            if self.module.layouts.get(ty).owned {
                                self.drop_value(ty, &format!("{}.m{raw}", t(*base)));
                            }
                        }
                    }
                }
                Op::Compute {
                    out, scalar, guard, ..
                } => self.scalar(*out, *scalar, *guard, step.span),
                Op::ShortCircuit {
                    out,
                    left,
                    on,
                    right,
                    result,
                    otherwise,
                    ..
                } => {
                    let negation = if *on { "" } else { "!" };
                    self.line(format_args!("if ({negation}{}) {{", t(*left)));
                    self.indent += 1;
                    self.steps(right.clone());
                    self.line(format_args!("{} = {};", t(*out), t(*result)));
                    self.indent -= 1;
                    self.line(format_args!("}} else {{"));
                    self.indent += 1;
                    let alternative = if let Some((code, result)) = otherwise {
                        self.steps(code.clone());
                        *result
                    } else {
                        *left
                    };
                    self.line(format_args!("{} = {};", t(*out), t(alternative)));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                Op::Call(out, func, range, site) => {
                    let args = &self.module.args[range.clone()];
                    let mut call = format!("f{}(", func.index());
                    let parameters = self.module.functions[func.index()]
                        .as_ref()
                        .unwrap()
                        .parameters
                        .clone();
                    for (i, (param, &arg)) in parameters.zip(args).enumerate() {
                        if i != 0 {
                            call.push_str(", ");
                        }
                        write!(call, "{}", t(arg)).unwrap();
                        if self.module.host.projection_parameters.contains(&param) {
                            write!(call, ", {}", self.projection_argument(arg.0)).unwrap();
                        }
                    }
                    for (i, param) in self.module.loans.parameters[func.index()]
                        .iter()
                        .enumerate()
                    {
                        if i != 0 || !args.is_empty() {
                            call.push_str(", ");
                        }
                        self.loan_argument(&mut call, *site, *param);
                    }
                    if self.module.ty(*out) == Type::Unit {
                        self.line(format_args!("{call});"));
                        self.line(format_args!("{} = 0;", t(*out)));
                    } else {
                        self.line(format_args!("{} = {call});", t(*out)));
                    }
                }
                Op::Print {
                    out,
                    parts,
                    newline,
                    interpolation,
                    ..
                } => {
                    self.print(
                        *out,
                        &self.module.args[parts.clone()],
                        *newline,
                        *interpolation,
                        step.span,
                    );
                }
                Op::Interpolate(out, range) => {
                    self.interpolate(*out, &self.module.args[range.clone()], step.span)
                }
                Op::TakeIndex(out, base, index) => {
                    self.line(format_args!("{} = {}.v[{}];", t(*out), t(*base), t(*index)));
                }
                Op::QueryRows {
                    out, query, index, ..
                } => {
                    self.query_rows(*out, *query, *index, step.span);
                }
                Op::Subscript(_, None) => {}
                Op::Subscript(index, Some(length)) => {
                    let unsigned =
                        matches!(self.module.ty(*index), Type::Int { signed: false, .. });
                    let condition = if unsigned {
                        format!("__builtin_expect({} >= {length}u, 0)", t(*index))
                    } else {
                        format!("__builtin_expect((uint64_t){} >= {length}u, 0)", t(*index))
                    };
                    self.fail_if(&condition, "N111", "array index out of bounds", step.span);
                }
                Op::Array(out, range) => {
                    for (i, &item) in self.module.args[range.clone()].iter().enumerate() {
                        self.line(format_args!("{}.v[{i}] = {};", t(*out), t(item)));
                    }
                }
                Op::Repeat(out, item) => {
                    let Type::Array(id) = self.module.ty(*out) else {
                        unreachable!("verified array");
                    };
                    let length = self.module.layouts.arrays[id.index()].length;
                    self.line(format_args!(
                        "for (uint32_t i = 0; i < {length}; ++i) {}.v[i] = {};",
                        t(*out),
                        t(*item)
                    ));
                }
                Op::Record(out, range) => {
                    let fields = &self.module.fields[range.clone()];
                    if fields.is_empty() {
                        self.line(format_args!("{}.unit = 0;", t(*out)));
                    }
                    for &(field, value) in fields {
                        self.line(format_args!(
                            "{}.m{} = {};",
                            t(*out),
                            field.index(),
                            t(value)
                        ));
                    }
                }
                Op::Bind(local, temp) => {
                    self.line(format_args!("l{} = {};", local.index(), t(*temp)))
                }
                Op::Store(place, temp) => {
                    let site = Site::Value(self.module.places[place.0].origin);
                    let id = place.0;
                    let place = self.address(*place);
                    let ty = self.module.ty(*temp);
                    self.loan_checks(
                        site,
                        AccessMode::Write,
                        None,
                        &format!("&{place}"),
                        ty,
                        false,
                    );
                    let dirty = self.store_dirty(PlaceId(id));
                    self.store_value(id, &place, *temp, step.span, dirty);
                }
                Op::State(out, machine, variant, _) => {
                    let machine = machine.index();
                    if self.module.host.machines.contains(&machine) {
                        if self.module.host.subscription_reads.contains(&index) {
                            self.capture_membership(
                                "0",
                                machine,
                                &format!("UINT64_C({})", u64::from(*variant) + 1),
                            );
                        }
                        self.line(format_args!(
                            "{} = recs_state_{machine}.active == UINT32_C({variant});",
                            t(*out)
                        ));
                    } else {
                        self.line(format_args!("{} = {};", t(*out), *variant == 0));
                    }
                }
                Op::Time(out, _, Some(system), _) => {
                    // The last deadline is one period before the next one.
                    let id = system.index();
                    self.line(format_args!(
                        "{} = recs_timer_{id}.deadline <= recs_elapsed + recs_timer_{id}.period ? recs_elapsed + recs_timer_{id}.period - recs_timer_{id}.deadline : 0;",
                        t(*out)
                    ));
                }
                Op::Time(out, elapsed, None, _) => {
                    let field = if *elapsed { "elapsed" } else { "delta" };
                    self.line(format_args!("{} = recs_{field};", t(*out)));
                }
                Op::Observe(out, id) => {
                    if let Some(group) = self.module.host.row_observations.get(&id.index()) {
                        self.line(format_args!(
                            "{} = recs_observed_row->pending_{group};",
                            t(*out)
                        ));
                    } else {
                        let group = self.module.host.changed[&id.index()];
                        self.line(format_args!("{} = recs_eligible_{group};", t(*out)));
                    }
                }
                Op::Derived(out, id, _) => self.load_derived(*out, *id),
                Op::NoopCommand { out, .. } => self.line(format_args!("{} = 0;", t(*out))),
                Op::Command {
                    command,
                    out,
                    target,
                    payload,
                    ..
                } => self.enqueue_command(
                    *command,
                    *out,
                    *target,
                    &self.module.payloads[payload.clone()],
                    step.span,
                ),
                Op::Emit(event, args) => {
                    self.emit_event(*event, &self.module.args[args.clone()], step.span)
                }
                Op::Transition(machine, variant) => {
                    self.request_transition(*machine, *variant, step.span)
                }
                Op::Stop => self.line(format_args!("recs_stop = 1;")),
                Op::Drop(temp) => self.drop_value(self.module.ty(*temp), &t(*temp)),
                Op::EndLocal(id) => {
                    let local = id.index();
                    if self.module.storage[local] == Storage::Value {
                        self.drop_value(self.module.local_types[local], &format!("l{local}"));
                    }
                }
            }
        }
    }

    fn interpolate(&mut self, out: Temp, args: &[Temp], span: Span) {
        self.services.join = true;
        self.services.failure = true;
        let place = location(self.source, &self.lines, span);
        let out = t(out);
        self.line(format_args!("{{"));
        self.indent += 1;
        self.text_pieces(args);
        self.line(format_args!(
            "{out} = recs_join(parts, {}, {place});",
            args.len()
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
        for &arg in args {
            self.drop_temp(arg);
        }
    }

    fn print(
        &mut self,
        out: Temp,
        args: &[Temp],
        newline: bool,
        interpolation: Option<Span>,
        span: Span,
    ) {
        self.services.print = true;
        self.services.failure = true;
        let site = location(self.source, &self.lines, span);
        let interpolation = interpolation.map_or_else(
            || "NULL".to_owned(),
            |span| location(self.source, &self.lines, span),
        );
        self.line(format_args!("{{"));
        self.indent += 1;
        self.text_pieces(args);
        self.line(format_args!(
            "recs_print(parts, {}, {newline}, {site}, {interpolation});",
            args.len()
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
        for &arg in args {
            self.drop_temp(arg);
        }
        self.line(format_args!("{} = 0;", t(out)));
    }

    fn text_pieces(&mut self, args: &[Temp]) {
        self.line(format_args!("recs_piece parts[{}];", args.len()));
        for (i, &part) in args.iter().enumerate() {
            let ty = self.module.ty(part);
            let input = t(part);
            let expression = match ty {
                Type::String => {
                    let field = if self.module.views[part.0] { "->" } else { "." };
                    format!("(recs_piece){{{input}{field}data, {input}{field}length}}")
                }
                Type::Bool => {
                    format!("{input} ? (recs_piece){{\"true\", 4}} : (recs_piece){{\"false\", 5}}")
                }
                Type::Int { signed, .. } => {
                    self.services.integer_text = true;
                    self.line(format_args!("char text{i}[24];"));
                    let func = if signed { "signed" } else { "unsigned" };
                    format!("recs_text_{func}(text{i}, {input})")
                }
                Type::Duration => {
                    self.services.integer_text = true;
                    self.line(format_args!("char text{i}[24];"));
                    format!("recs_text_duration(text{i}, {input})")
                }
                Type::Float { bits } => {
                    self.services.float_text = true;
                    self.line(format_args!("char text{i}[328];"));
                    format!("recs_text_float(text{i}, {input}, {})", bits == 32)
                }
                Type::Enum(id) => {
                    self.services.enum_names.insert(id.index());
                    format!("recs_variants_{}[{input}]", id.index())
                }
                _ => unreachable!("verified text operand"),
            };
            self.line(format_args!("parts[{i}] = {expression};"));
        }
    }

    fn address(&self, mut id: PlaceId) -> String {
        let mut path = Vec::new();
        let mut result = loop {
            match self.module.places[id.0].address {
                Address::Local(local) => {
                    if let Some(&table) = self.module.world_use.point_fields.get(&local) {
                        let [Ok(field)] = path[..] else {
                            unreachable!("proved field access")
                        };
                        let name = super::world::field_column(table, field);
                        return format!("{name}[l{} - 1]", local.index());
                    }
                    if let Some(scan) = self.module.world_use.field_scan(local) {
                        let [Ok(field)] = path[..] else {
                            unreachable!("proved single-field storage access");
                        };
                        let name = super::query::scan_field(scan, field);
                        return format!("{name}[q{scan}_row]");
                    }
                    let index = local.index();
                    break if self.module.storage[index] == Storage::Value {
                        format!("l{index}")
                    } else {
                        format!("(*l{index})")
                    };
                }
                Address::Global(global) => break format!("g{}", global.index()),
                Address::Field(base, field) => {
                    path.push(Ok(field));
                    id = base;
                }
                Address::Index(base, index) => {
                    path.push(Err(index));
                    id = base;
                }
            }
        };
        for step in path.into_iter().rev() {
            match step {
                Ok(field) => write!(result, ".m{}", field.index()).unwrap(),
                Err(index) => write!(result, ".v[{}]", t(index)).unwrap(),
            }
        }
        result
    }

    pub(super) fn use_type(&mut self, ty: Type) {
        match ty {
            Type::String => self.services.string = true,
            Type::Record(id) => self.records[id.index()].layout = true,
            Type::Array(id) => {
                if !std::mem::replace(&mut self.arrays[id.index()].layout, true) {
                    self.use_type(self.module.layouts.arrays[id.index()].element);
                }
            }
            _ => {}
        }
    }

    pub(super) fn retain_value(&mut self, ty: Type, value: &str) {
        if self.module.layouts.get(ty).owned {
            self.use_retain(ty);
            self.line(format_args!(
                "recs_retain_{}({});",
                stem(ty),
                helper_arg(ty, value)
            ));
        }
    }

    fn use_retain(&mut self, ty: Type) {
        match ty {
            Type::String => self.services.retain = true,
            Type::Record(id) => self.records[id.index()].retain = true,
            _ => unreachable!("only owned types are retained"),
        }
    }

    fn use_drop(&mut self, ty: Type) {
        match ty {
            Type::String => self.services.drop = true,
            Type::Record(id) => self.records[id.index()].drop = true,
            _ => unreachable!("only owned types are dropped"),
        }
    }

    pub(super) fn use_equal(&mut self, ty: Type) {
        match ty {
            Type::String => self.services.equal = true,
            Type::Record(id) => self.records[id.index()].equal = true,
            Type::Array(id) => self.arrays[id.index()].equal = true,
            _ => {}
        }
    }

    pub(super) fn drop_temp(&mut self, temp: Temp) {
        if !self.module.views[temp.0] {
            self.drop_value(self.module.ty(temp), &t(temp));
        }
    }

    pub(super) fn drop_value(&mut self, ty: Type, value: &str) {
        if self.module.layouts.get(ty).owned {
            self.use_drop(ty);
            self.line(format_args!(
                "recs_drop_{}({});",
                stem(ty),
                helper_arg(ty, value)
            ));
        }
    }

    pub(super) fn prepared(&self, id: ConstantId, ty: Type, initializer: bool) -> String {
        self.constant(&self.module.constants[id.index()], ty, initializer)
    }

    fn constant(&self, value: &Constant, ty: Type, initializer: bool) -> String {
        let mut result = String::new();
        let mut pending = Vec::new();
        self.constant_part(&mut result, &mut pending, value, ty, initializer);
        while let Some(Pending {
            members,
            children,
            element,
            close,
        }) = pending.last_mut()
        {
            let next = match element {
                Some(element) => children.next().map(|child| (*element, child)),
                None => members.next().zip(children.next()).map(|(field, child)| {
                    write!(result, ".m{field} = ").unwrap();
                    (self.module.field_types[field as usize], child)
                }),
            };
            if let Some((ty, child)) = next {
                let id = self.module.constant_fields[child as usize];
                let depth = pending.len();
                self.constant_part(
                    &mut result,
                    &mut pending,
                    &self.module.constants[id.index()],
                    ty,
                    true,
                );
                if pending.len() == depth {
                    result.push_str(", ");
                }
            } else {
                result.push_str(close);
                pending.pop();
                if !pending.is_empty() {
                    result.push_str(", ");
                }
            }
        }
        result
    }

    fn constant_part(
        &self,
        result: &mut String,
        pending: &mut Vec<Pending>,
        value: &Constant,
        ty: Type,
        initializer: bool,
    ) {
        match value {
            Constant::Unit => result.push('0'),
            Constant::Bool(value) => result.push_str(if *value { "true" } else { "false" }),
            Constant::Int(value) if *value == i128::from(i64::MIN) => result.push_str("INT64_MIN"),
            Constant::Int(value) if *value > i128::from(i64::MAX) => {
                write!(result, "UINT64_C({value})").unwrap()
            }
            Constant::Int(value) => write!(result, "(({}){value})", c_type(ty)).unwrap(),
            Constant::Duration(value) => write!(result, "UINT64_C({value})").unwrap(),
            Constant::F32(value) => result.push_str(&float(u64::from(value.to_bits()), 23, 8, "f")),
            Constant::F64(value) => result.push_str(&float(value.to_bits(), 52, 11, "")),
            Constant::Entity(id) => write!(
                result,
                "UINT64_C({})",
                self.module.world.location(*id).handle()
            )
            .unwrap(),
            Constant::String(value) => {
                if !initializer {
                    result.push_str("(recs_string)");
                }
                write!(result, "{{{}, {}, NULL}}", bytes(value), value.len()).unwrap();
            }
            Constant::Record { owner, fields } => {
                if !initializer {
                    write!(result, "({})", c_type(ty)).unwrap();
                }
                let members = self.module.records[owner.index()].clone();
                if members.is_empty() {
                    result.push_str("{0}");
                } else {
                    result.push('{');
                    pending.push(Pending {
                        members,
                        children: fields.clone(),
                        element: None,
                        close: "}",
                    });
                }
            }
            Constant::Array { ty: id, items } => {
                if !initializer {
                    write!(result, "({})", c_type(ty)).unwrap();
                }
                result.push_str("{{");
                pending.push(Pending {
                    members: 0..0,
                    children: items.clone(),
                    element: Some(self.module.layouts.arrays[id.index()].element),
                    close: "}}",
                });
            }
        }
    }

    pub(super) fn equality(&self, ty: Type, left: Temp, right: Temp) -> String {
        let arg = |input: Temp| {
            let name = t(input);
            if self.module.views[input.0] {
                if matches!(ty, Type::Record(_) | Type::Array(_)) {
                    name
                } else {
                    format!("*{name}")
                }
            } else {
                helper_arg(ty, &name)
            }
        };
        equal_args(ty, &arg(left), &arg(right))
    }

    pub(super) fn fail_if(&mut self, condition: &str, code: &str, message: &str, span: Span) {
        self.services.failure = true;
        let place = location(self.source, &self.lines, span);
        self.line(format_args!(
            "if ({condition}) recs_fail(\"{code}\", {place}, \"{message}\");"
        ));
    }

    pub(super) fn line(&mut self, args: std::fmt::Arguments<'_>) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        writeln!(self.out, "{args}").unwrap();
    }
}

/// An open aggregate initializer: record members, or array elements of one type.
pub(super) struct Pending {
    members: std::ops::Range<u32>,
    children: std::ops::Range<u32>,
    element: Option<Type>,
    close: &'static str,
}

pub(super) fn t(temp: Temp) -> String {
    format!("t{}", temp.0)
}

pub(super) fn c_type(ty: Type) -> String {
    match ty {
        Type::Unit => "uint8_t".into(),
        Type::Bool => "bool".into(),
        Type::String => "recs_string".into(),
        Type::Duration | Type::Entity => "uint64_t".into(),
        Type::Int { signed, bits } => format!("{}int{bits}_t", if signed { "" } else { "u" }),
        Type::Float { bits: 32 } => "float".into(),
        Type::Float { .. } => "double".into(),
        Type::Record(id) => format!("recs_r{}", id.index()),
        Type::Enum(_) => "uint8_t".into(),
        Type::Array(id) => format!("recs_a{}", id.index()),
        Type::Error => unreachable!("verified C type"),
    }
}

fn declaration(ty: Type, storage: Storage) -> String {
    let name = c_type(ty);
    match storage {
        Storage::Value => format!("{name} "),
        Storage::Shared => format!("const {name} *"),
        Storage::Exclusive => format!("{name} *"),
    }
}

fn stem(ty: Type) -> String {
    match ty {
        Type::String => "string".into(),
        Type::Record(id) => format!("r{}", id.index()),
        Type::Array(id) => format!("a{}", id.index()),
        _ => unreachable!("scalar helper"),
    }
}

fn helper_arg(ty: Type, value: &str) -> String {
    if matches!(ty, Type::Record(_) | Type::Array(_)) {
        format!("&{value}")
    } else {
        value.to_owned()
    }
}

fn equal_args(ty: Type, left: &str, right: &str) -> String {
    match ty {
        Type::String | Type::Record(_) | Type::Array(_) => {
            format!("recs_equal_{}({left}, {right})", stem(ty))
        }
        _ => format!("{left} == {right}"),
    }
}

pub(super) fn location(source: &Source<'_>, lines: &[usize], span: Span) -> String {
    bytes(&location_text(source, lines, span))
}

pub(super) fn location_text(source: &Source<'_>, lines: &[usize], span: Span) -> String {
    let offset = span.start as usize;
    let line = lines.partition_point(|&start| start <= offset) - 1;
    let column = source.text()[lines[line]..offset].chars().count() + 1;
    let (name, number) = source.location(offset, line);
    format!("{name}:{number}:{column}")
}

pub(super) fn bytes(text: &str) -> String {
    let mut result = String::from("\"");
    for b in text.bytes() {
        match b {
            b'\\' | b'"' => {
                result.push('\\');
                result.push(b as char);
            }
            // Avoid C11 trigraphs in source text.
            32..=126 if b != b'?' => result.push(b as char),
            _ => write!(result, "\\{b:03o}").unwrap(),
        }
    }
    result.push('"');
    result
}

fn float(bits: u64, fraction: u32, exponent: u32, suffix: &str) -> String {
    let sign = if bits >> (fraction + exponent) != 0 {
        "-"
    } else {
        ""
    };
    let max = (1 << exponent) - 1;
    let encoded = (bits >> fraction) & max;
    let digits = bits & ((1 << fraction) - 1);
    if encoded == max {
        if digits == 0 {
            return format!("{sign}__builtin_inf{suffix}()");
        }
        return format!("{sign}__builtin_nan{suffix}(\"0x{digits:x}\")");
    }
    let bias = (max / 2) as i32;
    let (significand, exp) = if encoded == 0 {
        (digits, 1 - bias - fraction as i32)
    } else {
        (
            digits | (1 << fraction),
            encoded as i32 - bias - fraction as i32,
        )
    };
    format!("{sign}0x{significand:x}p{exp}{suffix}")
}
