//! Translate the surfaces of a program to SPIR-V.
//!
//! The fragment shaders in `native/runtime/generated/surfaces` hold a stub `recs_shade`.
//! Its body becomes a switch over the surfaces of the program, whose functions
//! are appended to the module. The semantic pass translates once to report what
//! the GPU cannot run, the native backend once per shader variant.
use crate::ir::Known;
use crate::ir::*;
use crate::source::{Diagnostic, Span};
use crate::syntax::ast::{Assign, Binary, DeclId, Unary};
use std::collections::{HashMap, HashSet};

/// One scalar of a component, as the renderer sends it to the GPU.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Word {
    /// The four bytes of a number.
    Plain,
    /// A narrower integer, a flag or an enum, widened.
    Small { bytes: u8, signed: bool },
    /// A channel of a color, converted to linear light.
    Channel,
}

/// The words of a value in the table of materials, in order. `None` for a type
/// that no surface can hold.
pub(crate) fn words(hir: &Hir, color: DeclId, ty: Type, out: &mut Vec<Word>) -> Option<()> {
    match ty {
        Type::Bool | Type::Enum(_) => out.push(Word::Small {
            bytes: 1,
            signed: false,
        }),
        Type::Float { bits: 32 } | Type::Int { bits: 32, .. } | Type::Texture => {
            out.push(Word::Plain);
        }
        Type::Int { signed, bits } if bits < 32 => out.push(Word::Small {
            bytes: bits / 8,
            signed,
        }),
        Type::Record(id) if id == color => out.extend([Word::Channel; 3]),
        Type::Record(id) => {
            for field in hir.declarations[id.index()].fields.clone() {
                words(hir, color, hir.fields[field as usize].ty, out)?;
            }
        }
        Type::Array(id) => {
            let array = hir.arrays[id.index()];
            for _ in 0..array.length {
                words(hir, color, array.element, out)?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// The words of a constant with this type.
#[cfg(feature = "native")]
pub(crate) fn constant_words(
    hir: &Hir,
    color: DeclId,
    ty: Type,
    data: &crate::semantic::Data,
    out: &mut Vec<u32>,
) {
    use crate::semantic::Data;
    match (ty, data) {
        (_, Data::Bool(value)) => out.push(u32::from(*value)),
        (Type::Float { .. }, Data::Number(value)) => out.push((*value as f32).to_bits()),
        (_, Data::Number(value)) => out.push(*value as i64 as u32),
        (Type::Array(id), Data::Items(items)) => {
            for item in items {
                constant_words(hir, color, hir.arrays[id.index()].element, item, out);
            }
        }
        (Type::Record(id), Data::Items(items)) => {
            for (item, field) in items
                .iter()
                .zip(hir.declarations[id.index()].fields.clone())
            {
                match item {
                    Data::Number(value) if id == color => {
                        out.push(linear(*value as f32 / 255.).to_bits());
                    }
                    _ => constant_words(hir, color, hir.fields[field as usize].ty, item, out),
                }
            }
        }
        _ => {}
    }
}

fn linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Words between two materials: the surface, then its values. Row zero names no
/// surface: it holds the resource fields that surfaces read.
pub(crate) fn stride(hir: &Hir, engine: &Engine) -> u32 {
    let mut most = 0;
    for surface in &engine.surfaces {
        let mut own = Vec::new();
        let ty = Type::Record(surface.component);
        let _ = words(hir, engine.id(Known::Color).unwrap(), ty, &mut own);
        most = most.max(own.len());
    }
    let mut world = Vec::new();
    for &(_, ty) in &engine.world {
        let _ = words(hir, engine.id(Known::Color).unwrap(), ty, &mut world);
    }
    (most + 1).max(world.len()).next_multiple_of(4) as u32
}

pub(crate) struct Shader {
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    pub words: Vec<u32>,
    /// Some surface reads the time.
    pub animated: bool,
    /// Which surfaces write `Material.alpha`.
    pub sheer: Vec<bool>,
    /// The resource fields that the surfaces read.
    pub world: Vec<(DeclId, Type)>,
}

/// Any template tells whether the surfaces can run.
pub(crate) const PLAIN: &[u8] = include_bytes!("native/runtime/generated/surfaces/mesh_0.spv");

pub(crate) fn translate(
    hir: &Hir,
    engine: &Engine,
    template: &[u8],
) -> Result<Shader, Vec<Diagnostic>> {
    let words: Vec<u32> = template
        .as_chunks()
        .0
        .iter()
        .map(|&word| u32::from_le_bytes(word))
        .collect();
    let mut module = Module::new(hir, engine, &words);
    let shade = module.shade();
    if !module.errors.is_empty() {
        return Err(module.errors);
    }
    let start = module.names["recs_shade("];
    let mut out = vec![words[0], words[1], words[2], module.next, 0];
    out.extend(&module.preamble);
    out.extend(&module.types);
    let mut inside = false;
    for code in instructions(&words[module.body..]) {
        inside |= code[0] as u16 == FUNCTION && code[2] == start;
        if !inside {
            out.extend(code);
        }
        inside &= code[0] as u16 != FUNCTION_END;
    }
    out.extend(shade);
    out.extend(&module.functions);
    Ok(Shader {
        words: out,
        animated: module.animated,
        sheer: module.surfaces,
        world: module.world,
    })
}

const NAME: u16 = 5;
const FUNCTION: u16 = 54;
const FUNCTION_END: u16 = 56;
const FUNCTION_CALL: u16 = 57;
const VARIABLE: u16 = 59;
const LOAD: u16 = 61;
const STORE: u16 = 62;
const ACCESS: u16 = 65;
const COMPOSE: u16 = 80;
const EXTRACT: u16 = 81;
const INSERT: u16 = 82;
const BITCAST: u16 = 124;
const LOGICAL_OR: u16 = 166;
const LOGICAL_AND: u16 = 167;
const SELECT: u16 = 169;
const NOT_EQUAL: u16 = 171;
const BIT_AND: u16 = 199;
const LOOP_MERGE: u16 = 246;
const SELECTION_MERGE: u16 = 247;
const LABEL: u16 = 248;
const BRANCH: u16 = 249;
const BRANCH_IF: u16 = 250;
const SWITCH: u16 = 251;
const RETURN: u16 = 253;
const RETURN_VALUE: u16 = 254;
const UNREACHABLE: u16 = 255;
/// The storage class of locals.
const LOCAL: u32 = 7;

const F32: Type = Type::Float { bits: 32 };
const U32: Type = Type::Int {
    signed: false,
    bits: 32,
};

fn instructions(words: &[u32]) -> impl Iterator<Item = &[u32]> {
    let mut rest = words;
    std::iter::from_fn(move || {
        let length = (*rest.first()? >> 16) as usize;
        let (code, after) = rest.split_at(length);
        rest = after;
        Some(code)
    })
}

fn push(out: &mut Vec<u32>, op: u16, operands: &[u32]) {
    out.push((operands.len() as u32 + 1) << 16 | u32::from(op));
    out.extend(operands);
}

struct Module<'a> {
    hir: &'a Hir,
    engine: &'a Engine,
    color: DeclId,
    names: HashMap<String, u32>,
    math: u32,
    preamble: Vec<u32>,
    /// Where the functions of the template start.
    body: usize,
    types: Vec<u32>,
    /// Types and constants by content: SPIR-V wants each one once.
    known: HashMap<Vec<u32>, u32>,
    records: HashMap<DeclId, u32>,
    next: u32,
    functions: Vec<u32>,
    /// Translated functions. `None` while the body is being translated.
    called: HashMap<DeclId, Option<u32>>,
    animated: bool,
    /// The current function writes `Material.alpha`, and those that do.
    sheer: bool,
    clear: HashSet<DeclId>,
    surfaces: Vec<bool>,
    errors: Vec<Diagnostic>,
    world: Vec<(DeclId, Type)>,
}

/// The body of one function.
#[derive(Default)]
struct Body {
    locals: HashMap<LocalId, u32>,
    variables: Vec<u32>,
    code: Vec<u32>,
    headers: HashSet<FlowId>,
    order: HashMap<FlowId, usize>,
    result: Option<Type>,
}

/// A flow that ends the current region, and the block that continues there.
#[derive(Clone, Copy)]
struct Exit {
    flow: FlowId,
    label: u32,
    /// The start or the end of a loop. A nested branch can jump there.
    of_loop: bool,
}

impl<'a> Module<'a> {
    fn new(hir: &'a Hir, engine: &'a Engine, template: &[u32]) -> Self {
        let mut module = Self {
            hir,
            engine,
            world: engine.world.clone(),
            color: engine.id(Known::Color).expect("the engine declares colors"),
            names: HashMap::new(),
            math: 0,
            preamble: Vec::new(),
            body: 5,
            types: Vec::new(),
            known: HashMap::new(),
            records: HashMap::new(),
            next: template[3],
            functions: Vec::new(),
            called: HashMap::new(),
            animated: false,
            sheer: false,
            clear: HashSet::new(),
            surfaces: Vec::new(),
            errors: Vec::new(),
        };
        for code in instructions(&template[5..]) {
            let op = code[0] as u16;
            if op == FUNCTION {
                break;
            }
            module.body += code.len();
            match op {
                NAME => {
                    let bytes: Vec<u8> = code[2..].iter().flat_map(|w| w.to_le_bytes()).collect();
                    let name = bytes.split(|&b| b == 0).next().unwrap_or_default();
                    let name = String::from_utf8_lossy(name).into_owned();
                    module.names.insert(name, code[1]);
                }
                // Sources, strings, member names, lines and compiler notes.
                2..=4 | 6..=8 | 317 | 330 => {}
                _ => {
                    match op {
                        11 => module.math = code[1],
                        19..=23 | 32 | 33 => {
                            let mut key = vec![u32::from(op)];
                            key.extend(&code[2..]);
                            module.known.insert(key, code[1]);
                        }
                        41..=43 => {
                            let mut key = vec![u32::from(op), code[1]];
                            key.extend(&code[3..]);
                            module.known.insert(key, code[2]);
                        }
                        _ => {}
                    }
                    module.preamble.extend(code);
                }
            }
        }
        module
    }

    fn error(&mut self, span: Span, what: &str) {
        if self.errors.iter().all(|error| error.primary != span) {
            self.errors.push(
                Diagnostic::new(
                    "E348",
                    span,
                    format!("a surface runs on the GPU, which has no {what}"),
                )
                .help("use 32-bit numbers, bool, enums, colors, vectors and arrays of them"),
            );
        }
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    fn declare(&mut self, op: u16, operands: &[u32]) -> u32 {
        let mut key = vec![u32::from(op)];
        key.extend(operands);
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.id();
        // The result follows the type in a constant.
        let at = usize::from(op >= 41);
        let mut words = operands.to_vec();
        words.insert(at, id);
        push(&mut self.types, op, &words);
        self.known.insert(key, id);
        id
    }

    fn bool(&mut self) -> u32 {
        self.declare(20, &[])
    }

    fn uint(&mut self) -> u32 {
        self.declare(21, &[32, 0])
    }

    fn float(&mut self) -> u32 {
        self.declare(22, &[32])
    }

    fn vector(&mut self) -> u32 {
        let float = self.float();
        self.declare(23, &[float, 3])
    }

    fn pointer(&mut self, class: u32, to: u32) -> u32 {
        self.declare(32, &[class, to])
    }

    fn number(&mut self, value: u32) -> u32 {
        let uint = self.uint();
        self.declare(43, &[uint, value])
    }

    fn real(&mut self, value: f32) -> u32 {
        let float = self.float();
        self.declare(43, &[float, value.to_bits()])
    }

    fn ty(&mut self, ty: Type, span: Span) -> u32 {
        match ty {
            Type::Unit => self.declare(19, &[]),
            Type::Bool => self.bool(),
            Type::Enum(_) | Type::Texture => self.uint(),
            Type::Int { signed, bits } if bits <= 32 => self.declare(21, &[32, u32::from(signed)]),
            Type::Float { bits: 32 } => self.float(),
            Type::Record(id) if id == self.color => self.vector(),
            Type::Record(id) => {
                if let Some(&known) = self.records.get(&id) {
                    return known;
                }
                let members: Vec<_> = self.hir.declarations[id.index()]
                    .fields
                    .clone()
                    .map(|field| self.ty(self.hir.fields[field as usize].ty, span))
                    .collect();
                if members.is_empty() {
                    // Without a member, a structure still needs a name.
                    let float = self.float();
                    let id_ = self.id();
                    push(&mut self.types, 30, &[id_, float]);
                    self.records.insert(id, id_);
                    return id_;
                }
                let new = self.id();
                let mut words = vec![new];
                words.extend(members);
                push(&mut self.types, 30, &words);
                self.records.insert(id, new);
                new
            }
            Type::Array(id) => {
                let array = self.hir.arrays[id.index()];
                let element = self.ty(array.element, span);
                let length = self.number(array.length);
                self.declare(28, &[element, length])
            }
            _ => {
                let what = match ty {
                    Type::Error => return self.float(),
                    Type::Int { .. } | Type::Float { .. } => "64-bit number",
                    Type::String => "text",
                    Type::Entity => "entity",
                    Type::Buffer(_) => "buffer",
                    Type::Simd { .. } => "SIMD vector",
                    Type::Duration => "duration",
                    _ => "value of this type",
                };
                self.error(span, what);
                self.float()
            }
        }
    }

    fn fields(&self, id: DeclId) -> Vec<FieldId> {
        let fields = self.hir.declarations[id.index()].fields.clone();
        fields.map(FieldId).collect()
    }

    fn constant(&mut self, constant: &Constant, ty: Type, span: Span) -> u32 {
        let id = self.ty(ty, span);
        match constant {
            Constant::Bool(value) => self.declare(if *value { 41 } else { 42 }, &[id]),
            Constant::Int(value) => self.declare(43, &[id, *value as u32]),
            Constant::F32(value) => self.declare(43, &[id, value.to_bits()]),
            Constant::Record { owner, .. } if *owner == self.color => {
                let mut parts = vec![id];
                parts.extend(self.color_words(constant).map(|value| self.real(value)));
                self.declare(44, &parts)
            }
            Constant::Record { fields: range, .. } | Constant::Array { items: range, .. } => {
                let mut parts = vec![id];
                for at in range.clone() {
                    let item = self.hir.constant_fields[at as usize];
                    let item = &self.hir.constants[item.index()];
                    let ty = match ty {
                        Type::Record(owner) => {
                            let field = self.fields(owner)[(at - range.start) as usize];
                            self.hir.fields[field.index()].ty
                        }
                        Type::Array(id) => self.hir.arrays[id.index()].element,
                        _ => Type::Error,
                    };
                    parts.push(self.constant(item, ty, span));
                }
                if parts.len() == 1 {
                    parts.push(self.real(0.));
                }
                self.declare(44, &parts)
            }
            _ => {
                self.error(span, "value of this type");
                self.real(0.)
            }
        }
    }

    fn color_words(&self, constant: &Constant) -> [f32; 3] {
        let Constant::Record { fields, .. } = constant else {
            return [0.; 3];
        };
        std::array::from_fn(|at| {
            let id = self.hir.constant_fields[fields.start as usize + at];
            match self.hir.constants[id.index()] {
                Constant::Int(value) => linear(value as f32 / 255.),
                _ => 0.,
            }
        })
    }

    // Instructions.

    fn emit(&mut self, body: &mut Body, op: u16, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        let mut words = vec![ty, id];
        words.extend(operands);
        push(&mut body.code, op, &words);
        id
    }

    fn math(&mut self, body: &mut Body, function: u32, ty: u32, operands: &[u32]) -> u32 {
        let mut words = vec![self.math, function];
        words.extend(operands);
        self.emit(body, 12, ty, &words)
    }

    fn variable(&mut self, body: &mut Body, ty: u32) -> u32 {
        let pointer = self.pointer(LOCAL, ty);
        let id = self.id();
        push(&mut body.variables, VARIABLE, &[pointer, id, LOCAL]);
        id
    }

    fn label(&mut self, body: &mut Body, id: u32) {
        push(&mut body.code, LABEL, &[id]);
    }

    /// Call a function of the template, which takes the address of its input.
    fn helper(&mut self, body: &mut Body, name: &str, input: u32, from: u32, to: u32) -> u32 {
        let variable = self.variable(body, from);
        push(&mut body.code, STORE, &[variable, input]);
        let function = self.names[name];
        self.emit(body, FUNCTION_CALL, to, &[function, variable])
    }

    /// Read a picture: its number, two coordinates and how often it repeats.
    fn texel(&mut self, body: &mut Body, kind: u32, args: &[u32]) -> u32 {
        let (float, uint, vector) = (self.float(), self.uint(), self.vector());
        let mut places = vec![self.names["recs_image(u1;f1;f1;f1;"]];
        for (&arg, ty) in args.iter().zip([uint, float, float, float]) {
            let variable = self.variable(body, ty);
            push(&mut body.code, STORE, &[variable, arg]);
            places.push(variable);
        }
        let four = self.declare(23, &[float, 4]);
        let pixel = self.emit(body, FUNCTION_CALL, four, &places);
        let axes = [0, 1, 2].map(|at| self.emit(body, EXTRACT, float, &[pixel, at]));
        let color = self.emit(body, COMPOSE, vector, &axes);
        let alpha = self.emit(body, EXTRACT, float, &[pixel, 3]);
        self.emit(body, COMPOSE, kind, &[color, alpha])
    }

    fn color_from(&mut self, body: &mut Body, channels: &[u32]) -> u32 {
        let float = self.float();
        let scale = self.real(1. / 255.);
        let mut parts = Vec::new();
        for &channel in channels {
            let value = self.emit(body, 112, float, &[channel]);
            let value = self.emit(body, 133, float, &[value, scale]);
            parts.push(self.helper(body, "recs_linear(f1;", value, float, float));
        }
        let vector = self.vector();
        self.emit(body, COMPOSE, vector, &parts)
    }

    /// A channel as the program sees it, between 0 and 255.
    fn channel(&mut self, body: &mut Body, color: u32, index: u32) -> u32 {
        let (float, uint) = (self.float(), self.uint());
        let value = self.emit(body, EXTRACT, float, &[color, index]);
        let (low, high) = (self.real(0.), self.real(1.));
        let value = self.math(body, 43, float, &[value, low, high]);
        let value = self.helper(body, "recs_coded(f1;", value, float, float);
        let (scale, half) = (self.real(255.), self.real(0.5));
        let value = self.emit(body, 133, float, &[value, scale]);
        let value = self.emit(body, 129, float, &[value, half]);
        self.emit(body, 109, uint, &[value])
    }

    /// The position of a field in its record.
    fn offset(&self, field: FieldId) -> (DeclId, u32) {
        let owner = self.hir.fields[field.index()].owner;
        let first = self.hir.declarations[owner.index()].fields.start;
        (owner, field.0 - first)
    }

    /// The last field of `Material`.
    fn writes_alpha(&self, field: FieldId) -> bool {
        let (owner, at) = self.offset(field);
        self.engine.id(Known::Material) == Some(owner)
            && self.hir.declarations[owner.index()].fields.len() as u32 == at + 1
    }

    /// The address of a variable or of a part of it.
    fn place(&mut self, body: &mut Body, value: ValueId) -> Option<u32> {
        let mut path = Vec::new();
        let mut base = value;
        let root = loop {
            let node = &self.hir.values[base.index()];
            match node.operation {
                Operation::Local(local) => break *body.locals.get(&local)?,
                Operation::Field(parent, field) => {
                    let (owner, at) = self.offset(field);
                    if owner == self.color {
                        return None;
                    }
                    path.push(self.number(at));
                    base = parent;
                }
                Operation::Index {
                    base: array, index, ..
                } => {
                    // Only a variable has an address.
                    let mut root = array;
                    while let Operation::Field(parent, _) | Operation::Index { base: parent, .. } =
                        self.hir.values[root.index()].operation
                    {
                        root = parent;
                    }
                    if !matches!(self.hir.values[root.index()].operation, Operation::Local(_)) {
                        return None;
                    }
                    let index = self.index(body, array, index);
                    path.push(index);
                    base = array;
                }
                _ => return None,
            }
        };
        if path.is_empty() {
            return Some(root);
        }
        path.push(root);
        path.reverse();
        let node = &self.hir.values[value.index()];
        let ty = self.ty(node.ty, node.span);
        let pointer = self.pointer(LOCAL, ty);
        Some(self.emit(body, ACCESS, pointer, &path))
    }

    /// An index that cannot leave its array.
    fn index(&mut self, body: &mut Body, array: ValueId, index: ValueId) -> u32 {
        let value = self.value(body, index);
        let node = &self.hir.values[index.index()];
        let uint = self.uint();
        let value = match node.ty {
            Type::Int { signed: true, .. } => self.emit(body, BITCAST, uint, &[value]),
            _ => value,
        };
        let length = match self.hir.values[array.index()].ty {
            Type::Array(id) => self.hir.arrays[id.index()].length,
            _ => 1,
        };
        let last = self.number(length.max(1) - 1);
        self.math(body, 38, uint, &[value, last])
    }

    fn operands(&mut self, body: &mut Body, range: &std::ops::Range<u32>) -> Vec<u32> {
        let hir = self.hir;
        hir.operands[range.start as usize..range.end as usize]
            .iter()
            .map(|&value| self.value(body, value))
            .collect()
    }

    /// Whether a value costs less than a branch around it.
    fn cheap(&self, value: ValueId, budget: &mut u32) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        match self.hir.values[value.index()].operation {
            Operation::Literal(_)
            | Operation::Local(_)
            | Operation::Global(_)
            | Operation::Current(_)
            | Operation::Variant { .. } => true,
            Operation::Field(base, _) | Operation::Cast(base) | Operation::Unary(_, base) => {
                self.cheap(base, budget)
            }
            Operation::Binary(_, left, right) => {
                self.cheap(left, budget) && self.cheap(right, budget)
            }
            _ => false,
        }
    }

    fn value(&mut self, body: &mut Body, value: ValueId) -> u32 {
        let hir = self.hir;
        let node = &hir.values[value.index()];
        let (ty, span) = (node.ty, node.span);
        let kind = self.ty(ty, span);
        match &node.operation {
            Operation::Literal(constant) => self.constant(constant, ty, span),
            Operation::Local(_) | Operation::Index { .. } | Operation::Field(..) => {
                if let Operation::Field(_, field) = node.operation {
                    self.animated |= self.offset(field) == (self.point().0, self.point().1);
                }
                if let Some(place) = self.place(body, value) {
                    return self.emit(body, LOAD, kind, &[place]);
                }
                match node.operation {
                    Operation::Field(base, field) => {
                        let from = self.value(body, base);
                        let (owner, at) = self.offset(field);
                        if owner == self.color {
                            return self.channel(body, from, at);
                        }
                        self.emit(body, EXTRACT, kind, &[from, at])
                    }
                    Operation::Index { base, index, .. } => {
                        let from = self.value(body, base);
                        let array = self.ty(hir.values[base.index()].ty, span);
                        let copy = self.variable(body, array);
                        push(&mut body.code, STORE, &[copy, from]);
                        let index = self.index(body, base, index);
                        let pointer = self.pointer(LOCAL, kind);
                        let place = self.emit(body, ACCESS, pointer, &[copy, index]);
                        self.emit(body, LOAD, kind, &[place])
                    }
                    _ => {
                        self.error(span, "such variable");
                        self.real(0.)
                    }
                }
            }
            Operation::Global(id) => match hir.declarations[id.index()].initial_value {
                Some(constant)
                    if matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Global { mutable: false }
                    ) =>
                {
                    self.constant(&hir.constants[constant.index()], ty, span)
                }
                _ => self.world(body, *id, ty, span),
            },
            Operation::Current(state) => self.world(body, *state, ty, span),
            Operation::Default(field) => match hir.fields[field.index()].prepared {
                Some(constant) => self.constant(&hir.constants[constant.index()], ty, span),
                None => {
                    self.error(span, "such default value");
                    self.real(0.)
                }
            },
            Operation::Variant { index, .. } => self.number(*index),
            Operation::Unary(op, input) => {
                let from = self.value(body, *input);
                match (op, ty) {
                    (Unary::Not, _) => self.emit(body, 168, kind, &[from]),
                    (Unary::Negate, Type::Float { .. }) => self.emit(body, 127, kind, &[from]),
                    (Unary::Negate, _) => self.emit(body, 126, kind, &[from]),
                    (Unary::BitNot, _) => {
                        let result = self.emit(body, 200, kind, &[from]);
                        self.narrow(body, result, ty)
                    }
                    _ => {
                        self.error(span, "borrows");
                        from
                    }
                }
            }
            Operation::Binary(op, left, right) => {
                let input = hir.values[left.index()].ty;
                let left = self.value(body, *left);
                let right = self.value(body, *right);
                self.binary(body, *op, left, right, input, span)
            }
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
                otherwise,
            } => self.choose(
                body,
                ty,
                *left,
                *right,
                *evaluate_right_on,
                *otherwise,
                span,
            ),
            Operation::Cast(input) => {
                let from = hir.values[input.index()].ty;
                let input = self.value(body, *input);
                self.cast(body, input, from, ty, span)
            }
            Operation::Call(function, args) => {
                let engine = self.engine;
                if engine.id(Known::ColorLerp) == Some(*function) {
                    let args = self.operands(body, args);
                    let weight = self.emit(body, COMPOSE, kind, &[args[2]; 3]);
                    return self.math(body, 46, kind, &[args[0], args[1], weight]);
                }
                if engine.id(Known::ColorScale) == Some(*function) {
                    let args = self.operands(body, args);
                    return self.emit(body, 142, kind, &args);
                }
                let mut args = self.operands(body, args);
                if engine.id(Known::Texel) == Some(*function) {
                    return self.texel(body, kind, &args);
                }
                let id = self.function(*function, span);
                args.insert(0, id);
                self.emit(body, FUNCTION_CALL, kind, &args)
            }
            Operation::Builtin(op, args) => {
                let first = hir.operands[args.start as usize];
                let input = hir.values[first.index()].ty;
                let args = self.operands(body, args);
                self.builtin(body, *op, &args, input, ty, span)
            }
            Operation::Record(range) => {
                let Type::Record(owner) = ty else {
                    self.error(span, "such record");
                    return self.real(0.);
                };
                let animated = self.animated;
                let given = &hir.record_fields[range.start as usize..range.end as usize];
                let mut values = HashMap::new();
                for &(field, value) in given {
                    // The constructor also gives the defaults.
                    if !matches!(hir.values[value.index()].operation, Operation::Default(_)) {
                        self.sheer |= self.writes_alpha(field);
                    }
                    values.insert(field, self.value(body, value));
                }
                // Copying the time to another point does not read it.
                if owner == self.point().0 {
                    self.animated = animated;
                }
                let mut parts = Vec::new();
                for field in self.fields(owner) {
                    parts.push(match values.get(&field) {
                        Some(&value) => value,
                        None => match hir.fields[field.index()].prepared {
                            Some(id) => {
                                let ty = hir.fields[field.index()].ty;
                                self.constant(&hir.constants[id.index()], ty, span)
                            }
                            None => self.real(0.),
                        },
                    });
                }
                if owner == self.color {
                    return self.color_from(body, &parts);
                }
                if parts.is_empty() {
                    parts.push(self.real(0.));
                }
                self.emit(body, COMPOSE, kind, &parts)
            }
            Operation::Array(range) => {
                let parts = self.operands(body, range);
                self.emit(body, COMPOSE, kind, &parts)
            }
            Operation::Repeat(item) => {
                let Type::Array(id) = ty else {
                    return self.real(0.);
                };
                let item = self.value(body, *item);
                let parts = vec![item; hir.arrays[id.index()].length as usize];
                self.emit(body, COMPOSE, kind, &parts)
            }
            Operation::Error => self.real(0.),
            Operation::String(_) | Operation::Print { .. } => {
                self.error(span, "text");
                self.real(0.)
            }
            Operation::Time { .. } | Operation::Spent => {
                self.error(span, "clock: read p.time");
                self.real(0.)
            }
            _ => {
                self.error(span, "access to the world");
                self.real(0.)
            }
        }
    }

    /// The structure of a point and its member `time`.
    fn point(&self) -> (DeclId, u32) {
        let shade = &self.hir.declarations[self.engine.surfaces[0].shade.index()];
        match self.hir.locals[shade.parameters.start as usize + 1].ty {
            Type::Record(id) => (id, 6),
            _ => (self.color, 6),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn choose(
        &mut self,
        body: &mut Body,
        ty: Type,
        left: ValueId,
        right: ValueId,
        on: bool,
        otherwise: Option<ValueId>,
        span: Span,
    ) -> u32 {
        let kind = self.ty(ty, span);
        let condition = self.value(body, left);
        let mut budget = 12;
        let cheap = self.cheap(right, &mut budget)
            && otherwise.is_none_or(|value| self.cheap(value, &mut budget));
        let scalar = !matches!(ty, Type::Record(_) | Type::Array(_));
        if cheap && scalar {
            let right = self.value(body, right);
            return match otherwise {
                Some(value) => {
                    let value = self.value(body, value);
                    self.emit(body, SELECT, kind, &[condition, right, value])
                }
                None if on => self.emit(body, LOGICAL_AND, kind, &[condition, right]),
                None => self.emit(body, LOGICAL_OR, kind, &[condition, right]),
            };
        }
        let result = self.variable(body, kind);
        if otherwise.is_none() {
            push(&mut body.code, STORE, &[result, condition]);
        }
        let (yes, no, end) = (self.id(), self.id(), self.id());
        let no = if otherwise.is_some() { no } else { end };
        push(&mut body.code, SELECTION_MERGE, &[end, 0]);
        let targets = if on { [yes, no] } else { [no, yes] };
        push(
            &mut body.code,
            BRANCH_IF,
            &[condition, targets[0], targets[1]],
        );
        self.label(body, yes);
        let value = self.value(body, right);
        push(&mut body.code, STORE, &[result, value]);
        push(&mut body.code, BRANCH, &[end]);
        if let Some(otherwise) = otherwise {
            self.label(body, no);
            let value = self.value(body, otherwise);
            push(&mut body.code, STORE, &[result, value]);
            push(&mut body.code, BRANCH, &[end]);
        }
        self.label(body, end);
        self.emit(body, LOAD, kind, &[result])
    }

    /// Integers narrower than a register keep their low bits.
    fn narrow(&mut self, body: &mut Body, value: u32, ty: Type) -> u32 {
        match ty {
            Type::Int {
                signed: false,
                bits,
            } if bits < 32 => {
                let mask = self.number((1 << bits) - 1);
                let uint = self.uint();
                self.emit(body, BIT_AND, uint, &[value, mask])
            }
            _ => value,
        }
    }

    fn binary(
        &mut self,
        body: &mut Body,
        op: Binary,
        left: u32,
        right: u32,
        input: Type,
        span: Span,
    ) -> u32 {
        let float = matches!(input, Type::Float { .. });
        let signed = matches!(input, Type::Int { signed: true, .. });
        let pick = |real, positive, negative| {
            if float {
                real
            } else if signed {
                negative
            } else {
                positive
            }
        };
        if let Type::Record(_) | Type::Array(_) = input {
            let same = self.same(body, left, right, input, span);
            let bool = self.bool();
            return match op {
                Binary::NotEqual => self.emit(body, 168, bool, &[same]),
                _ => same,
            };
        }
        if input == Type::Bool {
            let code = match op {
                Binary::Equal => 164,
                Binary::NotEqual | Binary::BitXor => 165,
                Binary::BitOr | Binary::Or => LOGICAL_OR,
                _ => LOGICAL_AND,
            };
            let bool = self.bool();
            return self.emit(body, code, bool, &[left, right]);
        }
        let compared = match op {
            Binary::Less => pick(184, 176, 177),
            Binary::LessEqual => pick(188, 178, 179),
            Binary::Greater => pick(186, 172, 173),
            Binary::GreaterEqual => pick(190, 174, 175),
            Binary::Equal => pick(180, 170, 170),
            Binary::NotEqual => pick(183, NOT_EQUAL, NOT_EQUAL),
            _ => 0,
        };
        if compared != 0 {
            let bool = self.bool();
            return self.emit(body, compared, bool, &[left, right]);
        }
        let code = match op {
            Binary::Multiply => pick(133, 132, 132),
            Binary::Divide => pick(136, 134, 135),
            Binary::Remainder => pick(140, 137, 138),
            Binary::Add => pick(129, 128, 128),
            Binary::Subtract => pick(131, 130, 130),
            Binary::Shl => 196,
            Binary::Shr => pick(194, 194, 195),
            Binary::BitAnd => BIT_AND,
            Binary::BitXor => 198,
            _ => 197,
        };
        let kind = self.ty(input, span);
        let result = self.emit(body, code, kind, &[left, right]);
        self.narrow(body, result, input)
    }

    fn same(&mut self, body: &mut Body, left: u32, right: u32, ty: Type, span: Span) -> u32 {
        let parts: Vec<Type> = match ty {
            Type::Record(id) if id == self.color => vec![F32; 3],
            Type::Record(id) => self
                .fields(id)
                .into_iter()
                .map(|field| self.hir.fields[field.index()].ty)
                .collect(),
            Type::Array(id) => {
                let array = self.hir.arrays[id.index()];
                vec![array.element; array.length as usize]
            }
            _ => return self.binary(body, Binary::Equal, left, right, ty, span),
        };
        let bool = self.bool();
        let mut result = self.declare(41, &[bool]);
        for (at, ty) in parts.into_iter().enumerate() {
            let kind = self.ty(ty, span);
            let a = self.emit(body, EXTRACT, kind, &[left, at as u32]);
            let b = self.emit(body, EXTRACT, kind, &[right, at as u32]);
            let same = self.same(body, a, b, ty, span);
            result = self.emit(body, LOGICAL_AND, bool, &[result, same]);
        }
        result
    }

    fn cast(&mut self, body: &mut Body, value: u32, from: Type, to: Type, span: Span) -> u32 {
        let kind = self.ty(to, span);
        self.ty(from, span);
        let signed = |ty| matches!(ty, Type::Int { signed: true, .. });
        let float = |ty| matches!(ty, Type::Float { .. });
        match (float(from), float(to)) {
            (true, true) => value,
            (true, false) => self.emit(body, if signed(to) { 110 } else { 109 }, kind, &[value]),
            (false, true) => self.emit(body, if signed(from) { 111 } else { 112 }, kind, &[value]),
            (false, false) if signed(from) != signed(to) => {
                let value = self.emit(body, BITCAST, kind, &[value]);
                self.narrow(body, value, to)
            }
            (false, false) => self.narrow(body, value, to),
        }
    }

    fn builtin(
        &mut self,
        body: &mut Body,
        op: Builtin,
        args: &[u32],
        input: Type,
        ty: Type,
        span: Span,
    ) -> u32 {
        let kind = self.ty(ty, span);
        self.ty(input, span);
        let float = matches!(input, Type::Float { .. });
        let signed = matches!(input, Type::Int { signed: true, .. });
        let pick = |real, positive, negative| {
            if float {
                real
            } else if signed {
                negative
            } else {
                positive
            }
        };
        let code = match op {
            Builtin::Min => pick(37, 38, 39),
            Builtin::Max => pick(40, 41, 42),
            Builtin::Clamp => {
                let low = self.math(body, pick(40, 41, 42), kind, &args[..2]);
                return self.math(body, pick(37, 38, 39), kind, &[low, args[2]]);
            }
            Builtin::Abs if !float && !signed => return args[0],
            Builtin::Abs => pick(4, 5, 5),
            Builtin::Copy => return args[0],
            Builtin::Select => {
                let (zero, bool) = (self.real(0.), self.bool());
                let positive = self.emit(body, 186, bool, &[args[0], zero]);
                return self.emit(body, SELECT, kind, &[positive, args[1], args[2]]);
            }
            Builtin::Stir => {
                let uint = self.uint();
                let mut x = args[0];
                for (shift, factor) in [(15, Some(0x2c1b3c6d)), (14, None)] {
                    let shift = self.number(shift);
                    let top = self.emit(body, 194, uint, &[x, shift]);
                    x = self.emit(body, 198, uint, &[x, top]);
                    if let Some(factor) = factor {
                        let factor = self.number(factor);
                        x = self.emit(body, 132, uint, &[x, factor]);
                    }
                }
                return x;
            }
            Builtin::Hash | Builtin::Rand01 if input == U32 => {
                let uint = self.uint();
                let hash = self.helper(body, "recs_hash(u1;", args[0], uint, uint);
                if op == Builtin::Hash {
                    return hash;
                }
                let (nine, scale) = (self.number(9), self.real(1. / 8_388_608.));
                let high = self.emit(body, 194, uint, &[hash, nine]);
                let high = self.emit(body, 112, kind, &[high]);
                return self.emit(body, 133, kind, &[high, scale]);
            }
            Builtin::CountOnes => return self.emit(body, 205, kind, args),
            _ => match op.row().glsl {
                Some(code) => code,
                None => {
                    self.error(span, "such function");
                    return self.real(0.);
                }
            },
        };
        self.math(body, code, kind, args)
    }

    // Functions.

    fn function(&mut self, id: DeclId, span: Span) -> u32 {
        match self.called.get(&id) {
            Some(Some(known)) => {
                self.sheer |= self.clear.contains(&id);
                return *known;
            }
            Some(None) => {
                self.error(span, "recursion");
                return 0;
            }
            None => {}
        }
        self.called.insert(id, None);
        let outside = std::mem::take(&mut self.sheer);
        let hir = self.hir;
        let declaration = &hir.declarations[id.index()];
        let result = declaration.result.unwrap_or(Type::Unit);
        let result_id = self.ty(result, span);
        let mut signature = vec![result_id];
        let mut body = Body {
            result: Some(result),
            ..Body::default()
        };
        let mut head = Vec::new();
        for local in declaration.parameters.clone() {
            let local = LocalId(local);
            let info = hir.locals[local.index()];
            let ty = self.ty(info.ty, info.span);
            signature.push(ty);
            let parameter = self.id();
            push(&mut head, 55, &[ty, parameter]);
            let variable = self.variable(&mut body, ty);
            push(&mut body.code, STORE, &[variable, parameter]);
            body.locals.insert(local, variable);
        }
        let Some(root) = declaration.root else {
            self.error(span, "such function");
            return 0;
        };
        self.survey(&mut body, root);
        self.region(&mut body, root, &mut Vec::new());
        let function = self.id();
        let signature = self.declare(33, &signature);
        let label = self.id();
        let mut out = Vec::new();
        push(&mut out, FUNCTION, &[result_id, function, 0, signature]);
        out.extend(head);
        push(&mut out, LABEL, &[label]);
        out.extend(body.variables);
        out.extend(body.code);
        push(&mut out, FUNCTION_END, &[]);
        self.functions.extend(out);
        self.called.insert(id, Some(function));
        if self.sheer {
            self.clear.insert(id);
        }
        self.sheer |= outside;
        function
    }

    /// Find the loops and an order where each flow follows its predecessors.
    fn survey(&self, body: &mut Body, root: FlowId) {
        let mut open = HashSet::new();
        let mut done = Vec::new();
        let mut stack = vec![(root, 0)];
        open.insert(root);
        let mut seen = HashSet::from([root]);
        while let Some((flow, at)) = stack.pop() {
            let next = self.hir.flows[flow.index()].kind.successors();
            let Some(&next) = next.get(at) else {
                open.remove(&flow);
                done.push(flow);
                continue;
            };
            stack.push((flow, at + 1));
            if let Some(next) = next {
                if open.contains(&next) {
                    body.headers.insert(next);
                } else if seen.insert(next) {
                    open.insert(next);
                    stack.push((next, 0));
                }
            }
        }
        body.order = done
            .into_iter()
            .rev()
            .enumerate()
            .map(|(at, flow)| (flow, at))
            .collect();
    }

    /// The flows after this one, up to the exits of the region. These are
    /// included when they end a branch.
    fn reach(&self, from: FlowId, exits: &[Exit]) -> HashSet<FlowId> {
        let mut seen = HashSet::new();
        let mut pending = vec![from];
        while let Some(flow) = pending.pop() {
            if let Some(exit) = exits.iter().rfind(|exit| exit.flow == flow) {
                if !exit.of_loop {
                    seen.insert(flow);
                }
                continue;
            }
            if seen.insert(flow) {
                let next = self.hir.flows[flow.index()].kind.successors();
                pending.extend(next.into_iter().flatten());
            }
        }
        seen
    }

    fn skip(&self, mut flow: FlowId) -> FlowId {
        while let Flow::Jump(next) | Flow::Leave { next, .. } = self.hir.flows[flow.index()].kind {
            flow = next;
        }
        flow
    }

    /// Translate from an open block until every path leaves the region.
    fn region(&mut self, body: &mut Body, mut at: FlowId, exits: &mut Vec<Exit>) {
        let hir = self.hir;
        loop {
            if !self.errors.is_empty() {
                return;
            }
            if let Some(exit) = exits.iter().rfind(|exit| exit.flow == at) {
                push(&mut body.code, BRANCH, &[exit.label]);
                return;
            }
            let span = hir.flows[at.index()].span;
            let looped = body.headers.contains(&at);
            at =
                match hir.flows[at.index()].kind {
                    Flow::Jump(next) | Flow::Leave { next, .. } if !looped => next,
                    Flow::Evaluate(value, next) if !looped => {
                        self.value(body, value);
                        next
                    }
                    Flow::Bind(local, value, next) if !looped => {
                        let info = hir.locals[local.index()];
                        let ty = self.ty(info.ty, info.span);
                        let from = self.value(body, value);
                        let variable = match body.locals.get(&local) {
                            Some(&known) => known,
                            None => self.variable(body, ty),
                        };
                        body.locals.insert(local, variable);
                        push(&mut body.code, STORE, &[variable, from]);
                        next
                    }
                    Flow::Assign {
                        target,
                        op,
                        value,
                        next,
                    } if !looped => {
                        self.assign(body, target, op, value, span);
                        next
                    }
                    Flow::Return(value, _) => {
                        let result = value.map(|value| self.value(body, value));
                        match result {
                            Some(result) if body.result != Some(Type::Unit) => {
                                push(&mut body.code, RETURN_VALUE, &[result]);
                            }
                            _ => push(&mut body.code, RETURN, &[]),
                        }
                        return;
                    }
                    Flow::End => {
                        let op = if body.result == Some(Type::Unit) {
                            RETURN
                        } else {
                            UNREACHABLE
                        };
                        push(&mut body.code, op, &[]);
                        return;
                    }
                    Flow::Branch { condition, yes, no } if looped => {
                        let (header, test, inside) = (self.id(), self.id(), self.id());
                        let (repeat, end) = (self.id(), self.id());
                        push(&mut body.code, BRANCH, &[header]);
                        self.label(body, header);
                        push(&mut body.code, LOOP_MERGE, &[end, repeat, 0]);
                        push(&mut body.code, BRANCH, &[test]);
                        self.label(body, test);
                        let condition = self.value(body, condition);
                        push(&mut body.code, BRANCH_IF, &[condition, inside, end]);
                        self.label(body, inside);
                        for (flow, label) in [(at, repeat), (no, end)] {
                            exits.push(Exit {
                                flow,
                                label,
                                of_loop: true,
                            });
                        }
                        self.region(body, yes, exits);
                        exits.truncate(exits.len() - 2);
                        self.label(body, repeat);
                        push(&mut body.code, BRANCH, &[header]);
                        self.label(body, end);
                        no
                    }
                    Flow::Branch {
                        condition,
                        yes,
                        mut no,
                    } => {
                        let mut condition = self.value(body, condition);
                        // Several patterns share the body of one arm.
                        while let Flow::Branch {
                            condition: other,
                            yes: same,
                            no: after,
                        } = hir.flows[self.skip(no).index()].kind
                            && self.skip(same) == self.skip(yes)
                            && !body.headers.contains(&self.skip(no))
                        {
                            let other = self.value(body, other);
                            let bool = self.bool();
                            condition = self.emit(body, LOGICAL_OR, bool, &[condition, other]);
                            no = after;
                        }
                        let (after_yes, after_no) = (self.reach(yes, exits), self.reach(no, exits));
                        let first = |flows: &mut dyn Iterator<Item = FlowId>| {
                            flows.min_by_key(|flow| body.order.get(flow).copied())
                        };
                        // When one side never comes back, the other may still
                        // reach the end of the branch around this one.
                        let join =
                            first(&mut after_yes.intersection(&after_no).copied()).or_else(|| {
                                first(&mut after_yes.union(&after_no).copied().filter(|flow| {
                                    exits.iter().any(|e| !e.of_loop && e.flow == *flow)
                                }))
                            });
                        let (then, otherwise, end) = (self.id(), self.id(), self.id());
                        push(&mut body.code, SELECTION_MERGE, &[end, 0]);
                        push(&mut body.code, BRANCH_IF, &[condition, then, otherwise]);
                        if let Some(flow) = join {
                            exits.push(Exit {
                                flow,
                                label: end,
                                of_loop: false,
                            });
                        }
                        for (label, flow) in [(then, yes), (otherwise, no)] {
                            self.label(body, label);
                            self.region(body, flow, exits);
                        }
                        self.label(body, end);
                        let Some(join) = join else {
                            push(&mut body.code, UNREACHABLE, &[]);
                            return;
                        };
                        exits.pop();
                        join
                    }
                    _ => {
                        self.error(span, "access to the world");
                        return;
                    }
                };
        }
    }

    fn assign(&mut self, body: &mut Body, target: ValueId, op: Assign, value: ValueId, span: Span) {
        let hir = self.hir;
        let node = &hir.values[target.index()];
        let kind = self.ty(node.ty, span);
        if let Operation::Field(_, field) = node.operation {
            self.sheer |= self.writes_alpha(field);
        }
        let op = match op {
            Assign::Set => None,
            Assign::Add => Some(Binary::Add),
            Assign::Subtract => Some(Binary::Subtract),
            Assign::Multiply => Some(Binary::Multiply),
            Assign::Divide => Some(Binary::Divide),
            Assign::Remainder => Some(Binary::Remainder),
            Assign::BitAnd => Some(Binary::BitAnd),
            Assign::BitOr => Some(Binary::BitOr),
            Assign::BitXor => Some(Binary::BitXor),
            Assign::Shl => Some(Binary::Shl),
            Assign::Shr => Some(Binary::Shr),
        };
        if let Operation::Field(base, field) = node.operation
            && let (owner, at) = self.offset(field)
            && owner == self.color
        {
            // One channel of a color, in its coded form.
            let mut from = self.value(body, value);
            if let Some(op) = op {
                let old = self.value(body, target);
                from = self.binary(body, op, old, from, node.ty, span);
            }
            let (float, vector) = (self.float(), self.vector());
            let scale = self.real(1. / 255.);
            let from = self.emit(body, 112, float, &[from]);
            let from = self.emit(body, 133, float, &[from, scale]);
            let from = self.helper(body, "recs_linear(f1;", from, float, float);
            let Some(place) = self.place(body, base) else {
                self.error(span, "such assignment");
                return;
            };
            let old = self.emit(body, LOAD, vector, &[place]);
            let new = self.emit(body, INSERT, vector, &[from, old, at]);
            push(&mut body.code, STORE, &[place, new]);
            return;
        }
        let mut from = self.value(body, value);
        let Some(place) = self.place(body, target) else {
            self.error(span, "such assignment");
            return;
        };
        if let Some(op) = op {
            let old = self.emit(body, LOAD, kind, &[place]);
            from = if matches!(node.ty, Type::Record(_)) {
                self.error(span, "compound assignment of records: write a = a + b");
                from
            } else {
                self.binary(body, op, old, from, node.ty, span)
            };
        }
        push(&mut body.code, STORE, &[place, from]);
    }

    /// Read a resource field from row zero of the table of materials.
    fn world(&mut self, body: &mut Body, id: DeclId, ty: Type, span: Span) -> u32 {
        let mut before = Vec::new();
        for &(other, ty) in &self.world {
            if other == id {
                break;
            }
            let _ = words(self.hir, self.color, ty, &mut before);
        }
        if words(self.hir, self.color, ty, &mut Vec::new()).is_none() {
            self.error(span, "such resource field");
            return self.real(0.);
        }
        if !self.world.iter().any(|&(other, _)| other == id) {
            self.world.push((id, ty));
        }
        let mut at = before.len() as u32;
        let base = self.number(0);
        self.read(body, base, &mut at, ty, span)
    }

    // The entry.

    /// Read a value from the table of materials.
    fn read(&mut self, body: &mut Body, base: u32, at: &mut u32, ty: Type, span: Span) -> u32 {
        let kind = self.ty(ty, span);
        let mut word = |module: &mut Self| {
            let uint = module.uint();
            let offset = module.number(*at);
            *at += 1;
            let place = module.emit(body, 128, uint, &[base, offset]);
            module.helper(body, "recs_word(u1;", place, uint, uint)
        };
        match ty {
            Type::Record(id) if id == self.color => {
                let raw = [word(self), word(self), word(self)];
                let float = self.float();
                let parts = raw.map(|raw| self.emit(body, BITCAST, float, &[raw]));
                self.emit(body, COMPOSE, kind, &parts)
            }
            Type::Record(id) => {
                let mut parts = Vec::new();
                for field in self.fields(id) {
                    let ty = self.hir.fields[field.index()].ty;
                    parts.push(self.read(body, base, at, ty, span));
                }
                if parts.is_empty() {
                    parts.push(self.real(0.));
                }
                self.emit(body, COMPOSE, kind, &parts)
            }
            Type::Array(id) => {
                let array = self.hir.arrays[id.index()];
                let parts: Vec<_> = (0..array.length)
                    .map(|_| self.read(body, base, at, array.element, span))
                    .collect();
                self.emit(body, COMPOSE, kind, &parts)
            }
            Type::Bool => {
                let raw = word(self);
                let zero = self.number(0);
                self.emit(body, NOT_EQUAL, kind, &[raw, zero])
            }
            Type::Enum(_) | Type::Texture | Type::Int { signed: false, .. } => word(self),
            _ => {
                let raw = word(self);
                self.emit(body, BITCAST, kind, &[raw])
            }
        }
    }

    /// The body of `recs_shade`: run the surface of the current material.
    fn shade(&mut self) -> Vec<u32> {
        let mut body = Body::default();
        let (float, uint, vector) = (self.float(), self.uint(), self.vector());
        let plane = self.declare(23, &[float, 2]);
        let load = |module: &mut Self, body: &mut Body, name: &str, ty: u32| {
            let from = module.names[name];
            module.emit(body, LOAD, ty, &[from])
        };
        let material = load(self, &mut body, "recs_material", uint);
        let stride = self.number(stride(self.hir, self.engine));
        let base = self.emit(&mut body, 132, uint, &[material, stride]);
        let surface = self.helper(&mut body, "recs_word(u1;", base, uint, uint);
        let (point, _) = self.point();
        let hir = self.hir;
        let first = &self.engine.surfaces[0];
        let span = hir.declaration_info[first.component.index()].span;
        let mut parts = Vec::new();
        for (name, ty) in ["position", "local", "normal"]
            .into_iter()
            .zip(self.fields(point))
        {
            let from = load(self, &mut body, &format!("recs_{name}"), vector);
            let axes = [0, 1, 2].map(|at| self.emit(&mut body, EXTRACT, float, &[from, at]));
            let kind = self.ty(hir.fields[ty.index()].ty, span);
            parts.push(self.emit(&mut body, COMPOSE, kind, &axes));
        }
        parts.push(load(self, &mut body, "recs_color", vector));
        for name in ["recs_pixel", "recs_distance", "recs_time"] {
            parts.push(load(self, &mut body, name, float));
        }
        let from = load(self, &mut body, "recs_uv", plane);
        let axes = [0, 1].map(|at| self.emit(&mut body, EXTRACT, float, &[from, at]));
        let kind = self.ty(hir.fields[self.fields(point)[7].index()].ty, span);
        parts.push(self.emit(&mut body, COMPOSE, kind, &axes));
        let kind = self.ty(Type::Record(point), span);
        let point = self.emit(&mut body, COMPOSE, kind, &parts);
        let end = self.id();
        let engine = self.engine;
        let labels: Vec<_> = engine.surfaces.iter().map(|_| self.id()).collect();
        push(&mut body.code, SELECTION_MERGE, &[end, 0]);
        let mut targets = vec![surface, end];
        for (at, &label) in labels.iter().enumerate() {
            targets.extend([at as u32, label]);
        }
        push(&mut body.code, SWITCH, &targets);
        for (surface, label) in engine.surfaces.iter().zip(labels) {
            let span = hir.declaration_info[surface.component.index()].span;
            self.label(&mut body, label);
            let ty = Type::Record(surface.component);
            let own = self.read(&mut body, base, &mut 1, ty, span);
            self.sheer = false;
            let function = self.function(surface.shade, span);
            self.surfaces.push(self.sheer);
            let result = hir.declarations[surface.shade.index()].result;
            let Some(result @ Type::Record(owner)) = result else {
                continue;
            };
            let kind = self.ty(result, span);
            let result = self.emit(&mut body, FUNCTION_CALL, kind, &[function, own, point]);
            for (at, field) in self.fields(owner).into_iter().enumerate() {
                let name = [
                    "color",
                    "bump",
                    "roughness",
                    "metallic",
                    "sparkle",
                    "glow",
                    "toon",
                    "shade_color",
                    "limit",
                    "rim",
                    "alpha",
                ][at];
                let ty = self.ty(hir.fields[field.index()].ty, span);
                let value = self.emit(&mut body, EXTRACT, ty, &[result, at as u32]);
                push(
                    &mut body.code,
                    STORE,
                    &[self.names[&format!("recs_{name}")], value],
                );
            }
            push(&mut body.code, BRANCH, &[end]);
        }
        self.label(&mut body, end);
        push(&mut body.code, RETURN, &[]);
        let void = self.declare(19, &[]);
        let signature = self.declare(33, &[void]);
        let label = self.id();
        let mut out = Vec::new();
        push(
            &mut out,
            FUNCTION,
            &[void, self.names["recs_shade("], 0, signature],
        );
        push(&mut out, LABEL, &[label]);
        out.extend(body.variables);
        out.extend(body.code);
        push(&mut out, FUNCTION_END, &[]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{FileId, Source};

    /// Every statement, operator and type that a surface can use.
    const EVERYTHING: &str = "use engine;
enum Mode { Flat, Rough, Wavy }
struct Layer(weight: f32 = 1, tint: Color = #ffffff)
const LEVELS: [f32; 3] = [0.1, 0.5, 0.9];
const fn pick(n: i32, m: Mode) -> f32 {
    match n { 1 | 2 | 5 => { return 0.5; } 7 => {} _ => { if m == Mode.Wavy { return 2; } } }
    mut sum: f32 = 0;
    mut i: i32 = 0;
    while i < n {
        i += 1;
        if i == 3 { continue; }
        mut j: u32 = 0;
        while true {
            j += 1;
            if j > 4 { if sum > 9 { return sum; } break; }
            if j % 2 == 0 { continue; } else { sum += j as f32; }
        }
        if sum > 20 { break; }
    }
    return sum;
}
const fn tail(x: f32) -> f32 {
    if x > 1 { if x > 2 { return 1; } } else { if x < 0 { return 2; } else { if x < 0.5 { return 3; } } }
    return x;
}
surface Plain() { return Material { color: p.color }; }
surface All(mode: Mode = Mode.Rough, lit: bool = true, small: u8 = 7, steps: i32 = 4,
            layers: [Layer; 2] = [Layer {}, Layer {0.5, #ff0000}], lift: Vec3 = Vec3 {0, 1, 0}) {
    mut m = shade(Plain {}, p);
    let k = LEVELS[(steps as u32) % 3] + layers[steps % 2].weight * pick(steps, mode) + tail(p.time);
    m.color = lerp(m.color, layers[1].tint, clamp(k, 0, 1)) * 0.5;
    m.color.r += small;
    m.bump = if lit && k > 0.5 { fbm(p, 0.5) } else { cells(on_object(p), lift.y) };
    m.roughness -= rand01(hash(small as u32)) * 0.5;
    if lit || mode == Mode.Flat { m.sparkle = 0.1; }
    return m;
}
Cube { All: {} }
";

    #[test]
    fn a_valid_module_for_every_variant() {
        let source = Source::new(FileId(0), "surface.ecs", EVERYTHING).unwrap();
        let hir = crate::lower(&source).unwrap();
        let engine = hir.engine.as_ref().unwrap();
        assert!(engine.animated);
        let folder = std::env::temp_dir().join(format!("recs-surface-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for kind in ["mesh", "box"] {
            for mask in 0..8 {
                let name = format!("{kind}_{mask}.spv");
                let template = std::fs::read(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("src/native/runtime/generated/surfaces")
                        .join(&name),
                )
                .unwrap();
                let shader = translate(&hir, engine, &template).unwrap();
                let bytes: Vec<u8> = shader.words.iter().flat_map(|w| w.to_le_bytes()).collect();
                let path = folder.join(name);
                std::fs::write(&path, bytes).unwrap();
                // The tool that also checks the shaders of the engine.
                let output = std::process::Command::new("spirv-val")
                    .args(["--target-env", "vulkan1.3"])
                    .arg(&path)
                    .output()
                    .expect("spirv-val");
                let message = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{}: {message}", path.display());
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_the_gpu_lacks_is_an_error() {
        for (body, what) in [
            (
                "let d: f64 = 1; return Material { bump: d as f32 };",
                "64-bit number",
            ),
            ("return again(p.pixel);", "recursion"),
        ] {
            let text = format!(
                "use engine;\nconst fn again(x: f32) -> Material {{ if x > 1 {{ return again(x - 1); }} return Material {{}}; }}\n\
                 surface S() {{ {body} }}\nCube {{ S: {{}} }}\n"
            );
            let source = Source::new(FileId(0), "surface.ecs", &text).unwrap();
            let errors = crate::lower(&source).err().unwrap();
            assert_eq!(errors[0].code, "E348", "{errors:?}");
            assert!(errors[0].message.contains(what), "{errors:?}");
        }
    }
}
