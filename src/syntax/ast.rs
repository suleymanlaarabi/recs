//! Indexed syntax nodes. Every list occupies a contiguous range in its own table.

use std::borrow::Cow;
use std::fmt::{self, Debug};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::num::NonZeroU32;

use crate::source::{FileId, Source, Span};
use crate::write_table;

macro_rules! node_ids {
    ($($id:ident),+ $(,)?) => {
        $(
            #[derive(Clone, Copy, Eq, Hash, PartialEq)]
            #[repr(transparent)]
            pub struct $id(NonZeroU32);

            impl $id {
                pub fn from_index(index: usize) -> Self {
                    // IDs are bounded by the number of source bytes.
                    Self(NonZeroU32::new((index + 1) as u32).expect("AST index overflow"))
                }

                pub fn index(self) -> usize {
                    self.0.get() as usize - 1
                }
            }

            impl Debug for $id {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.debug_tuple(stringify!($id)).field(&self.index()).finish()
                }
            }
        )+
    };
}

node_ids!(Symbol, DeclId, BlockId, StmtId, ExprId);

#[derive(Clone, Copy)]
pub struct List<T> {
    start: u32,
    end: u32,
    item: PhantomData<fn() -> T>,
}

impl<T> PartialEq for List<T> {
    fn eq(&self, other: &Self) -> bool {
        (self.start, self.end) == (other.start, other.end)
    }
}

impl<T> Eq for List<T> {}

impl<T> std::hash::Hash for List<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.start, self.end).hash(state);
    }
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            start: 0,
            end: 0,
            item: PhantomData,
        }
    }
}

impl<T> Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(&(self.start..self.end), f)
    }
}

/// One scratch buffer per item type, shared by all nested productions.
pub(crate) struct Lists<T> {
    items: Vec<T>,
    pending: Vec<T>,
}

impl<T> Default for Lists<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            pending: Vec::new(),
        }
    }
}

impl<T> Lists<T> {
    pub(crate) fn store(&mut self, values: impl IntoIterator<Item = T>) -> List<T> {
        let start = self.items.len() as u32;
        self.items.extend(values);
        List {
            start,
            end: self.items.len() as u32,
            item: PhantomData,
        }
    }

    /// Drops a list whose items turned out to be a copy, if it is the last one.
    pub(crate) fn reclaim(&mut self, list: List<T>) {
        if list.end as usize == self.items.len() {
            self.items.truncate(list.start as usize);
        }
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut()
    }

    pub fn mark(&self) -> usize {
        self.pending.len()
    }
    pub fn push(&mut self, item: T) {
        self.pending.push(item);
    }

    /// Drops the items pushed since `mark`.
    pub fn discard(&mut self, mark: usize) {
        self.pending.truncate(mark);
    }

    pub fn finish(&mut self, mark: usize) -> List<T> {
        if self.pending.len() == mark {
            return List::default();
        }
        let start = self.items.len() as u32;
        self.items.extend(self.pending.drain(mark..));
        List {
            start,
            end: self.items.len() as u32,
            item: PhantomData,
        }
    }

    pub fn get(&self, list: List<T>) -> &[T] {
        &self.items[list.start as usize..list.end as usize]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node<T> {
    pub span: Span,
    pub kind: T,
}

#[derive(Clone, Copy, Debug)]
pub struct Name {
    pub symbol: Symbol,
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub struct TypeRef {
    pub span: Span,
    /// The element type for an array.
    pub name: Name,
    pub mode: PassMode,
    /// Array dimensions, innermost first: `[[f32; 3]; Dir]` stores `3, Dir`.
    /// Each is a constant integer or an enum name.
    pub dims: List<ExprId>,
    pub buffer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassMode {
    Value,
    Shared,
    Exclusive,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: Name,
    pub ty: TypeRef,
    pub default: Option<ExprId>,
    pub constant: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ValueField {
    pub name: Option<Name>,
    pub value: ExprId,
}

#[derive(Clone, Copy, Debug)]
pub enum WorldKey {
    Component(Name),
    Pair { relation: Name, target: ExprId },
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub span: Span,
    pub key: WorldKey,
    pub value: Option<ExprId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    Required,
    Excluded,
    Optional,
    Changed,
}

#[derive(Clone, Copy, Debug)]
pub enum QueryTarget {
    Fixed(Name),
    /// `= expression` in a loop or a search, evaluated once before it.
    Value(ExprId),
    Binding(Name),
    Any,
    /// `(Claims, from worker)`: the row is the target, and the name binds the
    /// one source that holds it. `from _` only asks whether one does.
    From(Option<Name>),
}

#[derive(Clone, Copy, Debug)]
pub enum Selector {
    Name(Name),
    Pair {
        relation: Name,
        target: QueryTarget,
    },
    /// `binding: Component of Relation` reads a component of the target of
    /// the source's pair. `Component of Second of First` goes on from there:
    /// `relation` is the pair of the source and `path` the relations that
    /// follow, in the order they are taken.
    Lookup {
        component: Name,
        relation: Name,
        path: List<Name>,
    },
    /// `from entity` after the terms: only the pairs of this source.
    From(ExprId),
}

#[derive(Clone, Copy, Debug)]
pub struct QueryTerm {
    pub span: Span,
    pub binding: Option<Name>,
    pub borrow: Option<PassMode>,
    pub filter: Filter,
    pub selector: Selector,
}

/// `first`, `any` or `count` over the rows of a query.
#[derive(Clone, Copy, Debug)]
pub struct Search {
    pub kind: SearchKind,
    /// A named query, whose declared binding names are in scope.
    pub query: Option<Name>,
    /// The terms written after `for` when there is no named query.
    pub terms: List<QueryTerm>,
    pub filter: Option<ExprId>,
    /// `by key`: the row with the smallest key.
    pub key: Option<ExprId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchKind {
    First,
    Any,
    Count,
}

#[derive(Clone, Copy, Debug)]
pub struct Order {
    pub span: Span,
    pub direction: Direction,
    pub target: Name,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Before,
    After,
}

#[derive(Clone, Copy, Debug)]
pub struct Cadence {
    pub period: ExprId,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Schedule {
    pub phase: Option<Name>,
    pub query: Option<List<QueryTerm>>,
    pub cadence: Option<Cadence>,
    pub condition: Option<ExprId>,
    pub order: List<Order>,
}

#[derive(Clone, Copy, Debug)]
pub enum Trigger {
    Membership {
        event: DeclId,
        query: Name,
        binding: Name,
        /// The name of the component that left, in `on exit Blocker(id, old)`.
        old: Option<Name>,
    },
    Event {
        event: Name,
        binding: Name,
        filters: List<GroupBinding>,
    },
    State {
        entering: bool,
        state: Name,
        variant: Name,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RangeDecls {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum Decl {
    Struct {
        name: Name,
        fields: List<Field>,
    },
    Tag {
        name: Name,
    },
    Relation {
        name: Name,
        fields: List<Field>,
        exclusive: bool,
        acyclic: bool,
        /// A target has one source at most.
        unique: bool,
    },
    Event {
        name: Name,
        fields: List<Field>,
    },
    Global {
        mutable: bool,
        name: Name,
        ty: Option<TypeRef>,
        value: ExprId,
    },
    Entity {
        name: Name,
        base: Option<Name>,
        entries: List<Entry>,
    },
    Prefab {
        name: Name,
        base: Option<Name>,
        entries: List<Entry>,
    },
    Function {
        name: Name,
        constant: bool,
        inline: bool,
        /// Set for `operator`. Subtraction with one parameter is negation.
        operator: Option<Binary>,
        params: List<Field>,
        result: Option<TypeRef>,
        body: BlockId,
    },
    Query {
        name: Name,
        terms: List<QueryTerm>,
        locals: RangeDecls,
    },
    MembershipEvent {
        query: Name,
        entering: bool,
        /// The component whose last value a handler reads.
        old: Option<Name>,
    },
    QueryLocal {
        name: Name,
        ty: TypeRef,
        default: ExprId,
    },
    /// A resource field of an `enum` that changes by `transition`: `ty` is
    /// the enum and `initial` the variant it starts in.
    State {
        name: Name,
        ty: TypeRef,
        initial: Name,
    },
    Enum {
        name: Name,
        variants: List<Name>,
    },
    Phase {
        name: Name,
        /// `4 times in Physics`: the count and the phase that contains it.
        repeat: Option<(ExprId, Name)>,
        cadence: Option<Cadence>,
        order: List<Order>,
    },
    System {
        name: Name,
        schedule: Schedule,
        body: BlockId,
    },
    Handler {
        trigger: Trigger,
        name: Option<Name>,
        schedule: Schedule,
        body: BlockId,
    },
    Derive {
        name: Name,
        /// The type written for a bound field of a resource.
        ty: Option<TypeRef>,
        value: ExprId,
    },
    Projection {
        name: Name,
        query: List<QueryTerm>,
        fields: List<ValueField>,
    },
}

/// The base of a prefab, then the property, the component and the field of each
/// thing it exposes.
pub(crate) type Exposure = (Option<Symbol>, Vec<(Symbol, Symbol, Option<Symbol>)>);

/// An entity written in the source, for the editor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Site {
    /// Where its name starts.
    pub name: u32,
    /// The place after its brace.
    pub at: u32,
    /// The prefab it comes from, if that is one.
    pub base: Symbol,
    pub entries: List<Entry>,
}

/// A declared `surface`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Surface {
    pub component: Name,
    /// The function that shades a point.
    pub shade: DeclId,
    /// The function that hands the values of an entity to the renderer. Two
    /// queries follow it, then the systems for all rows and for changed rows.
    pub paint: DeclId,
}

/// A declared `machine`: the component `name`, the enum of its variants and one
/// struct for each payload.
#[derive(Clone, Debug)]
pub struct Machine {
    pub name: Name,
    pub state: Name,
    pub variants: Vec<(Name, Option<Name>)>,
}

#[derive(Clone, Copy, Debug)]
pub struct GroupBinding {
    pub name: Name,
    pub borrow: Option<PassMode>,
    pub component: Name,
}

#[derive(Clone, Copy, Debug)]
pub enum Condition {
    Group {
        source: ExprId,
        bindings: List<GroupBinding>,
    },
    Value(ExprId),
    Let {
        binding: Name,
        borrow: Option<PassMode>,
        value: ExprId,
    },
    /// A name for a place that is always there: the payload of a variant, once
    /// the variant is known.
    View {
        binding: Name,
        borrow: Option<PassMode>,
        value: ExprId,
    },
    /// `let id, &mut g = first Query ...`. Each name is a binding of the query.
    First {
        names: List<QueryTerm>,
        search: ExprId,
    },
    /// `a && let b = c[D] && ...`, from left to right.
    Chain(List<Condition>),
}

#[derive(Clone, Copy, Debug)]
pub enum Pattern {
    /// A bare variant of the scrutinee's enum.
    Variant(Name),
    /// A constant expression such as `3` or `Dir.East`.
    Value(ExprId),
    Wildcard(Span),
}

#[derive(Clone, Copy, Debug)]
pub struct Arm {
    pub span: Span,
    pub patterns: List<Pattern>,
    pub body: BlockId,
}

/// An arm of a `match` expression.
#[derive(Clone, Copy, Debug)]
pub struct ValueArm {
    pub span: Span,
    pub patterns: List<Pattern>,
    pub value: ExprId,
}

#[derive(Clone, Copy, Debug)]
pub enum Else {
    Block(BlockId),
    If(StmtId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Assign {
    Set,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl Assign {
    pub fn is_bitwise(self) -> bool {
        matches!(
            self,
            Self::BitAnd | Self::BitOr | Self::BitXor | Self::Shl | Self::Shr
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Stmt {
    Block(BlockId),
    Bind {
        mutable: bool,
        name: Name,
        ty: Option<TypeRef>,
        value: ExprId,
    },
    Assign {
        target: ExprId,
        op: Assign,
        value: ExprId,
    },
    Expr(ExprId),
    If {
        condition: Condition,
        body: BlockId,
        alternative: Option<Else>,
    },
    /// `let a = e[A] else { return; }`. The block leaves the scope.
    Unless {
        condition: Condition,
        otherwise: BlockId,
    },
    While {
        condition: ExprId,
        body: BlockId,
    },
    ParallelFor {
        index: Name,
        start: ExprId,
        end: ExprId,
        partition: Option<[ExprId; 3]>,
        body: BlockId,
    },
    Match {
        /// Internal matches on static entity handles have an implicit no-op default.
        entity_dispatch: bool,
        /// The `match` keyword names the hidden scrutinee local.
        binding: Name,
        scrutinee: ExprId,
        arms: List<Arm>,
    },
    /// `for i in start..end`.
    Range {
        index: Name,
        start: ExprId,
        end: ExprId,
        body: BlockId,
    },
    For {
        terms: List<QueryTerm>,
        query: Option<Name>,
        /// What follows `in`. A lone name is also in `query`: it can name a
        /// query, a buffer or an array.
        source: Option<ExprId>,
        /// `where condition`.
        filter: Option<ExprId>,
        body: BlockId,
    },
    Return(Option<ExprId>),
    Break,
    Continue,
    Emit {
        event: Name,
        fields: List<ValueField>,
    },
    Transition {
        state: Name,
        variant: Name,
    },
    Despawn(ExprId),
    Stop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Number {
    Integer,
    Generated(u32),
    GeneratedDuration(u64),
    /// The bits of an `f32`.
    GeneratedF32(u32),
    /// A scene loop variable. Its value is that of the first instance.
    Iteration {
        slot: u16,
        value: u32,
    },
    Degrees,
    Decimal,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Nanoseconds,
    Microseconds,
    Milliseconds,
    Seconds,
}

#[derive(Clone, Copy, Debug)]
pub enum StringPart {
    Text(Span),
    Interpolation(ExprId),
}

impl StringPart {
    /// Decode only text parts. Escape-free parts borrow the original source.
    pub fn text<'a>(self, source: &Source<'a>) -> Option<Cow<'a, str>> {
        let Self::Text(span) = self else { return None };
        let text = super::engine::literal_text(source, span)?;
        let Some(first) = text.find('\\') else {
            return Some(Cow::Borrowed(text));
        };
        let mut decoded = String::with_capacity(text.len());
        decoded.push_str(&text[..first]);
        let mut chars = text[first..].chars();
        while let Some(ch) = chars.next() {
            decoded.push(if ch == '\\' {
                super::lexer::escape(chars.next()?.try_into().ok()?)? as char
            } else {
                ch
            });
        }
        Some(Cow::Owned(decoded))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unary {
    Not,
    Negate,
    BitNot,
    Borrow,
    BorrowMut,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Binary {
    Multiply,
    Divide,
    Remainder,
    Add,
    Subtract,
    Shl,
    Shr,
    BitAnd,
    BitXor,
    BitOr,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    And,
    Or,
}

impl Binary {
    pub fn is_bitwise(self) -> bool {
        matches!(
            self,
            Self::BitAnd | Self::BitOr | Self::BitXor | Self::Shl | Self::Shr
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Expr {
    Name(Name),
    Bool(bool),
    Number(Number),
    String(List<StringPart>),
    Group(ExprId),
    Unary {
        op: Unary,
        arg: ExprId,
    },
    Binary {
        op: Binary,
        left: ExprId,
        right: ExprId,
    },
    Cast {
        value: ExprId,
        ty: Name,
    },
    Call {
        callee: ExprId,
        args: List<ExprId>,
    },
    Member {
        base: ExprId,
        field: Name,
    },
    Access {
        base: ExprId,
        key: WorldKey,
    },
    Pair {
        relation: Name,
        target: ExprId,
    },
    Record {
        ty: Option<Name>,
        fields: List<ValueField>,
    },
    Spawn {
        prefab: Option<Name>,
        entries: List<Entry>,
    },
    /// `spawn piece.makes { ... }`, where the value is a `prefab<B>`. `choices`
    /// names an entry of `Ast::spawn_choices`.
    SpawnValue {
        value: ExprId,
        entries: List<Entry>,
        choices: u32,
    },
    Changed(List<ExprId>),
    /// `[a, b, c]`.
    Array(List<ExprId>),
    /// `[value; count]`.
    Repeat {
        value: ExprId,
        count: ExprId,
    },
    /// `base[index]` with an index other than a bare name or a pair.
    /// A bare name parses as `Access` and indexes when the base is an array.
    Index {
        base: ExprId,
        index: ExprId,
    },
    /// `if condition { then } else { otherwise }`. Only the chosen branch
    /// is evaluated. `else if` nests another `If` as `otherwise`.
    If {
        condition: ExprId,
        then: ExprId,
        otherwise: ExprId,
    },
    ArrayFor {
        index: Name,
        start: ExprId,
        end: ExprId,
        item: ExprId,
    },
    /// `Lamp.size` or `Lamp(arms: 5).size`, an index in `Ast::extents`.
    Extent(u32),
    /// `any Query where ...`, an index in `Ast::searches`.
    Search(u32),
    /// The empty value of the expected type: the payload of the variants that
    /// a machine is not in.
    Zero,
    /// `match value { A | B => x, _ => y }` produces the value of the first
    /// matching arm. The scrutinee is a plain variable, field or global.
    Match {
        scrutinee: ExprId,
        arms: List<ValueArm>,
    },
}

/// The size or a corner of a mesh, measured while scenes expand.
#[derive(Clone, Debug)]
pub struct Extent {
    pub mesh: Name,
    pub args: Vec<ValueField>,
    /// `min`, `max` or `size`.
    pub field: Name,
    pub(crate) value: Option<[f32; 3]>,
    /// Why the mesh has no size.
    pub(crate) fault: Option<Box<crate::source::Diagnostic>>,
}

macro_rules! list_accessors {
    ($($name:ident: $item:ty),+ $(,)?) => {
        $(
            pub fn $name(&self, list: List<$item>) -> &[$item] {
                self.$name.get(list)
            }
        )+
    };
}

/// What a spawn of a prefab value does when the value is of one `prefab<B>`.
#[derive(Debug)]
pub(crate) struct SpawnChoice {
    /// The enum of the prefabs that the type accepts.
    pub ty: Symbol,
    /// A `match` on the value, one spawn per prefab.
    pub matched: ExprId,
    /// Why one of these prefabs cannot be spawned with these entries.
    pub errors: Vec<crate::source::Diagnostic>,
}

/// A repeated child of a deferred constructor.
#[cfg(feature = "native")]
pub(crate) struct SpawnDomain {
    pub span: Span,
    pub child: usize,
    pub first_slot: u16,
    pub first: Vec<u32>,
    pub range: SpawnRange,
    pub count: usize,
}

/// Independent inner loops share one child. Dependent bounds have one
/// child per outer value, including empty ranges, in source order.
#[cfg(feature = "native")]
pub(crate) struct SpawnRange {
    pub values: std::ops::Range<u32>,
    pub children: Vec<SpawnRange>,
}

#[cfg(feature = "native")]
impl SpawnRange {
    pub fn visit(
        &self,
        indices: &mut Vec<u32>,
        f: &mut impl FnMut(&[u32]) -> Option<()>,
    ) -> Option<()> {
        for (i, n) in self.values.clone().enumerate() {
            indices.push(n);
            match self.children.as_slice() {
                [] => f(indices)?,
                [shared] => shared.visit(indices, f)?,
                children => children[i].visit(indices, f)?,
            }
            indices.pop();
        }
        Some(())
    }
}

/// One scene loop nest. Only its first instance appears in the declarations.
#[derive(Clone, Debug)]
pub(crate) struct InstanceSet {
    pub span: Span,
    /// Bounds of each loop, outermost first. Slots are consecutive.
    pub ranges: Vec<(u32, u32)>,
    pub first_slot: u16,
    /// Generated parameter declarations, including arguments used only by the shape.
    pub parameters: std::ops::Range<usize>,
    pub declarations: std::ops::Range<usize>,
}

impl InstanceSet {
    pub fn count(&self) -> usize {
        self.ranges
            .iter()
            .map(|&(start, end)| (end - start) as usize)
            .product()
    }
}

const PRIVATE_PATH: &str = "__private_";

#[derive(Default)]
pub struct Ast<'source> {
    pub(crate) persist_import: Option<Span>,
    pub(crate) selections: Vec<(Name, Name, Option<Name>)>,
    /// The tags of the prefabs whose spawned instances are saved.
    pub(crate) kept: Vec<DeclId>,
    /// The components that these prefabs save.
    pub(crate) kept_components: std::collections::HashSet<Symbol>,
    /// The generated tables that hold them.
    pub(crate) kept_tables: std::collections::HashSet<DeclId>,
    pub(crate) persist: Vec<PersistField>,
    /// The fields of the resources, with their path: `Match.score`.
    pub(crate) resources: Vec<(DeclId, String)>,
    pub(crate) persist_api: Vec<(String, DeclId)>,
    /// The restore function that waits for the engine, and its import.
    pub(crate) persist_kept: Option<(Span, BlockId)>,
    /// Each saved relation, with the function that counts its changes.
    pub(crate) persist_pairs: Vec<(Name, DeclId)>,
    /// The program calls `save.mark()`.
    pub(crate) persist_steps: bool,
    /// The components of each `exclusive(...)`: an entity has one at most.
    pub(crate) exclusions: Vec<Vec<Name>>,
    pub(crate) subscriptions: std::collections::HashSet<Symbol>,
    pub(crate) surfaces: Vec<Surface>,
    pub machines: Vec<Machine>,
    /// Where diagnostics about the functions of machines and timers point.
    pub template_anchor: Option<Span>,
    /// The variable behind `time.scale`, when the program names it.
    pub(crate) time_scale: Option<Symbol>,
    /// The entities written in scenes and prefabs, without the prefabs.
    pub(crate) sites: Vec<Site>,
    /// What each prefab exposes of its own components. Without a field, it is the
    /// whole value.
    pub(crate) exposures: std::collections::HashMap<Symbol, Exposure>,
    /// The names that only their file can use.
    pub privates: std::collections::HashSet<Symbol>,
    /// Names that stand for a type.
    pub type_aliases: Vec<(Symbol, Symbol)>,
    /// Declarations with the span of what asked for them, which an editor skips.
    pub hidden: std::collections::HashSet<DeclId>,
    /// The enums without fields that entities have: the component and the value.
    pub enum_values: Vec<(Symbol, Symbol)>,
    /// Each variant that the program names, after its machine.
    pub machine_uses: Vec<(Name, Name)>,
    /// The field that holds the variant of a machine, when there is one.
    pub(crate) machine_state: Option<Symbol>,
    /// The surfaces of mesh parts, by number, with their values.
    pub(crate) materials: Vec<(usize, crate::semantic::Data)>,
    pub(crate) scene_values: std::collections::HashMap<ExprId, Span>,
    pub(crate) ui_sites: Vec<Span>,
    pub(crate) ui_sources: std::collections::HashSet<Symbol>,
    pub(crate) ui_bindings: Vec<(Symbol, Symbol, Symbol)>,
    pub(crate) instances: Vec<InstanceSet>,
    /// See `Expr::SpawnValue`: one choice per `prefab<B>` of the program.
    pub(crate) spawn_choices: Vec<Vec<SpawnChoice>>,
    #[cfg(feature = "native")]
    pub(crate) spawn_constructors: Vec<(DeclId, Vec<SpawnDomain>)>,
    pub(crate) expanded_ranges: Vec<Span>,
    pub extents: Vec<Extent>,
    /// Names of the declared meshes.
    pub(crate) mesh_names: std::collections::HashSet<Symbol>,
    /// Distinct meshes placed or spawned by the program.
    pub(crate) meshes: std::rc::Rc<[std::rc::Rc<crate::geometry::Custom>]>,
    /// The declared meshes that the program places or spawns.
    pub(crate) placed: std::collections::HashSet<Symbol>,
    /// One shape of each declared mesh, preferably one that is placed.
    pub(crate) built: std::collections::HashMap<Symbol, std::rc::Rc<crate::geometry::Custom>>,
    pub(crate) warnings: Vec<crate::source::Diagnostic>,
    pub(crate) origin: Option<(FileId, &'source str)>,
    pub(crate) symbols: Vec<Span>,
    pub(crate) engine: Option<Span>,
    pub(crate) ui: Option<Span>,
    pub(crate) engine_start: usize,
    pub(crate) editor_scenes: Option<Box<(usize, super::Scenes)>>,
    pub(crate) declarations: Vec<Node<Decl>>,
    pub(crate) blocks: Vec<Node<List<StmtId>>>,
    pub(crate) statements: Vec<Node<Stmt>>,
    pub(crate) expressions: Vec<Node<Expr>>,
    pub(crate) fields: Lists<Field>,
    pub(crate) groups: Lists<GroupBinding>,
    pub(crate) terms: Lists<QueryTerm>,
    pub(crate) variants: Lists<Name>,
    pub(crate) entries: Lists<Entry>,
    pub(crate) values: Lists<ValueField>,
    pub(crate) args: Lists<ExprId>,
    pub(crate) instructions: Lists<StmtId>,
    pub(crate) parts: Lists<StringPart>,
    pub(crate) orders: Lists<Order>,
    pub(crate) patterns: Lists<Pattern>,
    pub(crate) arms: Lists<Arm>,
    pub(crate) value_arms: Lists<ValueArm>,
    pub(crate) conditions: Lists<Condition>,
    pub searches: Vec<Search>,
    /// Each `has` and `??`: the span of the called name, the component and the
    /// fields as written.
    pub optional: Vec<(Span, Name, Vec<Name>)>,
}

impl Ast<'_> {
    pub(crate) fn matches_source(&self, source: &Source<'_>) -> bool {
        self.origin.is_some_and(|(file, text)| {
            file == source.id() && (std::ptr::eq(text, source.text()) || text == source.text())
        })
    }

    pub(crate) fn has_cadence(&self) -> bool {
        self.declarations
            .iter()
            .any(|declaration| match declaration.kind {
                Decl::Phase { cadence, .. } => cadence.is_some(),
                Decl::System { schedule, .. } => schedule.cadence.is_some(),
                _ => false,
            })
    }

    pub(crate) fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    pub(crate) fn diagnostic_span(&self, source: &Source<'_>, span: Span) -> Span {
        if span.file == super::engine::file(source.id()) {
            (self.engine.or(self.persist_import).or(self.template_anchor)).unwrap_or(span)
        } else {
            span
        }
    }

    /// How a generated file names a declaration that is private to another one.
    /// The symbols of private names come first and in the order of the text, so
    /// they stay the same when generated files are added after it.
    pub(crate) fn private_path(&self, symbol: Symbol) -> Option<String> {
        (self.privates.contains(&symbol)).then(|| format!("{PRIVATE_PATH}{}", symbol.index()))
    }

    /// The private declaration that `private_path` names.
    pub(crate) fn private_at(&self, path: &str) -> Option<Symbol> {
        let index: usize = path.strip_prefix(PRIVATE_PATH)?.parse().ok()?;
        let symbol = (index < self.symbols.len()).then(|| Symbol::from_index(index))?;
        self.privates.contains(&symbol).then_some(symbol)
    }

    pub fn spelling<'a>(&self, source: &Source<'a>, symbol: Symbol) -> Option<&'a str> {
        let span = *self.symbols.get(symbol.index())?;
        super::engine::literal_text(source, span)
    }

    /// The size and the triangles of a declared mesh.
    pub fn mesh_summary(&self, name: Symbol) -> Option<([f32; 3], usize)> {
        let fine = &self.built.get(&name)?.fine;
        let size = std::array::from_fn(|i| fine.max[i] - fine.min[i]);
        Some((size, fine.mesh.triangles()))
    }

    /// Original property initializer for editor completion.
    pub fn scene_value_text<'a>(&self, source: &Source<'a>, value: ExprId) -> Option<&'a str> {
        super::engine::literal_text(source, *self.scene_values.get(&value)?)
    }

    pub fn persist_import(&self) -> Option<Span> {
        self.persist_import
    }

    /// The variables that are fields of a resource or of a saved group, with
    /// their path: `Match.score`.
    pub fn grouped(&self) -> impl Iterator<Item = (DeclId, &str)> {
        let saved = (self.persist.iter()).map(|field| (field.id, field.key.as_str()));
        saved.chain(self.resources.iter().map(|(id, path)| (*id, path.as_str())))
    }

    /// Whether a variable is a field of a `resource`.
    pub fn resource_fields(&self) -> impl Iterator<Item = DeclId> {
        self.resources.iter().map(|(id, _)| *id)
    }

    pub fn grouped_global(&self, symbol: Symbol) -> Option<DeclId> {
        self.grouped().map(|(id, _)| id).find(|&id| {
            matches!(self.declaration(id).kind,
                Decl::Global { name, .. } | Decl::State { name, .. } if name.symbol == symbol)
        })
    }

    /// The source range used to anchor the built-in engine declarations.
    pub fn engine_import(&self) -> Option<Span> {
        self.engine
    }

    /// Scene syntax before elaboration, and the range of generated declarations.
    pub fn editor_scenes(&self) -> Option<(std::ops::Range<usize>, &super::Scenes)> {
        self.editor_scenes.as_deref().map(|(count, scenes)| {
            let end = if self.engine.is_some() {
                self.engine_start
            } else {
                self.declarations.len()
            };
            (*count..end, scenes)
        })
    }

    /// The components that `surface` declares.
    pub fn surfaces(&self) -> impl Iterator<Item = DeclId> {
        self.surfaces
            .iter()
            .map(|surface| DeclId::from_index(surface.shade.index() - 1))
    }

    pub fn declarations(&self) -> impl ExactSizeIterator<Item = (DeclId, &Node<Decl>)> {
        self.declarations
            .iter()
            .enumerate()
            .map(|(i, decl)| (DeclId::from_index(i), decl))
    }

    pub fn declaration(&self, id: DeclId) -> &Node<Decl> {
        &self.declarations[id.index()]
    }

    pub fn block(&self, id: BlockId) -> &Node<List<StmtId>> {
        &self.blocks[id.index()]
    }
    pub fn statement(&self, id: StmtId) -> &Node<Stmt> {
        &self.statements[id.index()]
    }
    /// Whether a name inside some expressions matches. The second argument
    /// of `matches` tells the index that an array declares.
    pub(crate) fn any_name(
        &self,
        pending: Vec<ExprId>,
        mut matches: impl FnMut(Name, bool) -> bool,
    ) -> bool {
        self.any_expression(pending, |kind| match *kind {
            Expr::Name(name)
            | Expr::Access {
                key: WorldKey::Component(name),
                ..
            } => matches(name, false),
            Expr::ArrayFor { index, .. } => matches(index, true),
            _ => false,
        })
    }

    /// Whether an expression inside some expressions matches.
    pub(crate) fn any_expression(
        &self,
        mut pending: Vec<ExprId>,
        mut matches: impl FnMut(&Expr) -> bool,
    ) -> bool {
        while let Some(id) = pending.pop() {
            let kind = self.expression(id).kind;
            if matches(&kind) {
                return true;
            }
            match kind {
                Expr::Group(v)
                | Expr::Unary { arg: v, .. }
                | Expr::Cast { value: v, .. }
                | Expr::Member { base: v, .. }
                | Expr::Pair { target: v, .. }
                | Expr::Access { base: v, .. } => pending.push(v),
                Expr::Binary { left, right, .. }
                | Expr::Index {
                    base: left,
                    index: right,
                } => pending.extend([left, right]),
                Expr::Repeat { value, count } => pending.extend([value, count]),
                Expr::Extent(index) => {
                    pending.extend(self.extents[index as usize].args.iter().map(|a| a.value))
                }
                Expr::If {
                    condition,
                    then,
                    otherwise,
                } => pending.extend([condition, then, otherwise]),
                Expr::SpawnValue { value, entries, .. } => {
                    pending.push(value);
                    for entry in self.entries(entries) {
                        pending.extend(entry.value);
                    }
                }
                Expr::Match { scrutinee, arms } => {
                    pending.push(scrutinee);
                    pending.extend(self.value_arms(arms).iter().map(|arm| arm.value));
                }
                Expr::ArrayFor {
                    start, end, item, ..
                } => pending.extend([start, end, item]),
                Expr::Search(index) => {
                    let search = self.searches[index as usize];
                    pending.extend(search.filter.into_iter().chain(search.key));
                }
                Expr::Call { args: items, .. } | Expr::Array(items) => {
                    pending.extend(self.args(items))
                }
                Expr::Record { fields, .. } => {
                    pending.extend(self.values(fields).iter().map(|field| field.value))
                }
                Expr::String(parts) => {
                    pending.extend(self.parts(parts).iter().filter_map(|part| match part {
                        StringPart::Interpolation(v) => Some(*v),
                        _ => None,
                    }))
                }
                _ => {}
            }
        }
        false
    }

    /// The names that some expressions read.
    pub(crate) fn names_in(&self, roots: impl Iterator<Item = ExprId>, out: &mut Vec<Name>) {
        let mut indices = Vec::new();
        self.any_name(roots.collect(), |name, index| {
            if index { &mut indices } else { &mut *out }.push(name);
            false
        });
        out.retain(|name| {
            indices
                .iter()
                .all(|index: &Name| index.symbol != name.symbol)
        });
    }

    pub fn expression(&self, id: ExprId) -> &Node<Expr> {
        &self.expressions[id.index()]
    }

    list_accessors! {
        groups: GroupBinding, fields: Field, terms: QueryTerm, variants: Name, entries: Entry, values: ValueField,
        args: ExprId, instructions: StmtId, parts: StringPart, orders: Order,
        patterns: Pattern, arms: Arm, value_arms: ValueArm,
        conditions: Condition,
    }

    /// Write flat tables to keep inspection linear even for long expression chains.
    pub fn dump(&self, out: &mut impl Write, source: &Source<'_>) -> io::Result<()> {
        writeln!(out, "AST {:?}", source.name())?;
        write_table(
            out,
            "symbols",
            self.symbols
                .iter()
                .map(|span| super::engine::literal_text(source, *span).unwrap_or("<unavailable>")),
        )?;
        write_table(out, "instances", &self.instances)?;
        write_table(out, "declarations", &self.declarations)?;
        write_table(out, "blocks", &self.blocks)?;
        write_table(out, "statements", &self.statements)?;
        write_table(out, "expressions", &self.expressions)?;
        write_table(out, "fields", &self.fields.items)?;
        write_table(out, "groups", &self.groups.items)?;
        write_table(out, "terms", &self.terms.items)?;
        write_table(out, "variants", &self.variants.items)?;
        write_table(out, "entries", &self.entries.items)?;
        write_table(out, "values", &self.values.items)?;
        write_table(out, "args", &self.args.items)?;
        write_table(out, "instructions", &self.instructions.items)?;
        write_table(out, "parts", &self.parts.items)?;
        write_table(out, "orders", &self.orders.items)?;
        write_table(out, "patterns", &self.patterns.items)?;
        write_table(out, "arms", &self.arms.items)?;
        write_table(out, "value_arms", &self.value_arms.items)?;
        write_table(out, "conditions", &self.conditions.items)?;
        write_table(out, "searches", &self.searches)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PersistField {
    pub scope: u32,
    pub group: Name,
    pub field: Name,
    pub key: String,
    pub storage_key: String,
    pub id: DeclId,
    /// The fields from the record `id` to an owned value stored on its own.
    pub path: Vec<crate::ir::FieldId>,
    pub range: Option<(f64, f64)>,
    pub bounds: Option<[ExprId; 2]>,
    pub step: Option<ExprId>,
    pub label: Option<ExprId>,
    pub description: Option<ExprId>,
}
