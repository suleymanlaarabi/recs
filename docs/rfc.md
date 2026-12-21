# RFC 0001 — ECS Language

RECS is an ECS language compiled ahead of time to native code. This RFC defines its language and execution guarantees. The [roadmap](roadmap.md) describes its implementation.

The compiler prepares memory accesses, dependencies and system order. The programmer describes the behavior of the world with queries and ordinary accesses.

## Source imports

For a file import `use name;`, RECS looks for `name.ecs` beside the importing
file, then `../libs/name/name.ecs` relative to that same directory. Local
files take precedence. Each canonical file is linked once into the shared
namespace. The built-in imports `engine` and `ui` remain reserved.

## First program

```ecs
struct Health(value: u32)
event Hit(target: entity, damage: u32)

player {
    Health: {100}
}

system Attack {
    emit Hit(player, 10);
}

on Hit(hit) as ApplyHit after Attack {
    if let hp = hit.target[Health] {
        hp.value -= min(hp.value, hit.damage);
        print("hp: {hp.value}");
    }
}
```

The first tick of this program leaves the player with 90 health. [hit.ecs](../tests/support/hit.ecs) demonstrates the same handler with periodic event producers. Each example below is an independent fragment.

## Types and expressions

| Type | Rule |
| --- | --- |
| `bool` | `true`, `false`; conditions are strictly boolean. |
| `i8`…`i64`, `u8`…`u64` | Signed or unsigned integers, with overflow and division checks. |
| `f32`, `f64` | IEEE 754, round to nearest even; NaN and infinities preserved, no implicit reassociation. |
| `f32x4`, `f32x8` | Fixed-width `f32` SIMD vectors (16-byte / 32-byte aligned); element-wise arithmetic and lane indexing. |
| `string` | Owned UTF-8 text; interpolation `"Score: {score}"`. |
| `duration` | Unsigned 64-bit nanoseconds; checked arithmetic. |
| `entity` | Opaque handle made of an index and a generation. |
| `enum Name { A, B }` | A closed set of named values, stored in one byte. |
| `[T; N]`, `[T; Enum]` | A fixed array of plain data, stored inline. |
| `Buffer<T>` | Contiguous growable storage for plain values in a mutable global. |

- Literals without context: integer `i32`, decimal `f64`. A typed context fixes their type; suffixes such as `0u32` make it explicit.
- No implicit change between different numeric types; `value as Type` converts with a range check. Float to integer: truncation toward zero, NaN and infinities rejected.
- Decreasing precedence: access/call, unary `!`/`-`/`~`/`&`/`&mut`, conversion `as`, `*`/`/`/`%`, `+`/`-`, `<<`/`>>`, `&`, `^`, `|`, comparisons, equality, `&&`, `||`. Binary operators of one level associate to the left; `&&` and `||` short-circuit.
- Bitwise operators `~`, `&`, `|`, `^`, `<<`, `>>` (and compound assignments `&=`, `|=`, `^=`, `<<=`, `>>=`) operate on matching integer types. Shifts fail with `N101` when the shift count is negative or at least the operand's bit width; `>>` is arithmetic on signed integers and logical on unsigned integers.
- `trailing_zeros(x)`, `leading_zeros(x)` and `count_ones(x)` accept any integer type and return `u32`. At zero, `trailing_zeros` and `leading_zeros` return the operand's bit width.
- `f32x4` and `f32x8` construct vectors from one splat `f32` (`f32x8(0)`) or from 4 / 8 `f32` lanes. They support unary `-`, element-wise `+`, `-`, `*`, `/` (and `+=`, `-=`, `*=`, `/=`), equality `==`/`!=`, lane indexing `v[i]` (checked for dynamic integer indices), and lane-wise `min`, `max`, `clamp`, `abs`, `sqrt`, `floor`, `fract`, `fma` and `select`.
- `fma(a, b, c)` computes fused multiply-add `a * b + c` with a single rounding for `f32`, `f64`, `f32x4` and `f32x8`. `select(cond, yes, no)` returns `yes` where `cond > 0` and `no` otherwise, lane-wise for SIMD vectors.
- Arguments and operands are evaluated from left to right. Strings are compared by content; interpolation uses the canonical decimal format, independent of the host language.
- Global declarations are visible in the whole file; names are unique per scope. `let` is immutable, `mut` allows assignment; a component borrow infers its mutability from its accesses.
- `sin(x)`, `cos(x)` and `atan2(y, x)` accept matching `f32` or `f64` operands
  and retain their type. Angles use radians. The two-argument arctangent
  returns the signed angle from +X in [−π, π]. Constant evaluation and
  native math libraries may differ in the last bits.
- `min` and `max` accept two numbers of the same type; `sqrt` retains the float type of its argument.
- `abs(x)` accepts any number and keeps its type. `abs` of the most negative
  signed integer is an overflow. `clamp(x, low, high)` takes three numbers
  of one type. It returns `low` if `x < low`, `high` if the first test fails
  and `x > high`, and `x` otherwise. A NaN input passes through.
- `floor(x)` rounds toward negative infinity. `fract(x)` returns
  `x - floor(x)`. Both retain the float type of their argument.
- `hash(value: u32 | entity) -> u32` applies xor shifts of 16, 15 and 16 bits,
  with wrapping multiplications by `0x7feb352d` and `0x846ca68b` between them.
  For an `entity`, it first folds the low 32-bit index and high 32-bit
  generation as `index ^ (generation * 0x9e3779b1)`.
  `rand01(seed: u32) -> f32` scales the high 23 bits of the hash by
  2⁻²³ to give a deterministic value in [0, 1).
- `if condition { value } else { other }` evaluates the condition once
  and produces the value of the selected branch. The branches must have
  one type. An `else if` can supply the alternative.
- `match value { A | B => x, C => y, _ => z }` produces the value of the
  first arm whose pattern equals the value. Patterns and coverage follow the
  `match` statement. Commas separate the arms, and only the selected arm is
  evaluated. The value is a plain variable, field or global, so each test
  reads the same value.
- Recursive functions: return annotated with `-> Type`. Other returns are inferred; without a returned value, the result is `unit`.
- Parameter `T`: independent value; `&T`: read borrow; `&mut T`: exclusive write borrow. No borrow can be returned or stored beyond the call.
- Queries and `entity[Component]` give aliases without copying. `copy(alias)` produces an independent value. Passing or storing an alias by value copies plain data implicitly. A value that owns a string needs an explicit `copy`, because copying it allocates.

### Enums

```ecs
enum Dir { East, South, West, North }

const STEP_X: [i32; Dir] = [1, 0, -1, 0];

fn turned(d: Dir, turn: i32) -> Dir {
    return ((d as i32 + turn + 4) % 4) as Dir;
}

fn reverse(d: Dir) -> Dir {
    match d {
        East => return Dir.West,
        West => return Dir.East,
        South | North => return turned(d, 2),
    }
}
```

- An enum has 1 to 256 variants. `Dir.East` names a variant. Values compare with `==` and `!=`.
- `as` converts between an enum and an integer. The integer of a variant is its position, from 0. Converting an integer outside the variants is a runtime error.
- Interpolation formats a variant by its name.
- An enum can index an array: `[T; Dir]` has one element per variant, and its index needs no runtime check.

### Fixed arrays

```ecs
struct Grid(cells: [[u8; 4]; 3])

fn total(g: &Grid) -> u32 {
    mut sum: u32 = 0;
    mut row = 0;
    while row < 3 {
        mut col = 0;
        while col < 4 {
            sum += g.cells[row][col] as u32;
            col += 1;
        }
        row += 1;
    }
    return sum;
}
```

- `[T; N]` stores `N` elements inline, with `N` from 1 to 65536. `N` is an integer literal, an integer constant or an enum name.
- In a constant initializer, `[for i in START..END { value }]` constructs a
  fixed array in ascending index order. The bounds are constant `u32` values
  and the range excludes `END`. The item expression sees `i` as a `u32`.
- `[a, b, c]` lists every element. `[value; N]` repeats one value. An expected type fixes the element type, and `[value; 4]` fills a `[T; Enum]` of four variants.
- Elements are plain data: an array cannot own strings.
- `a[i]` reads or writes one element. An integer index is checked at run time, unless its type or its constant value proves it in bounds. An out-of-bounds index stops the program with its location.
- `array[name]` with a component name is a component access only when the base is an entity; on an array, `name` is a value.

### Struct operators

```ecs
struct V2(x: f32 = 0, y: f32 = 0)

inline const operator + (a: V2, b: V2) -> V2 { return V2 {a.x + b.x, a.y + b.y}; }
inline const operator * (a: V2, k: f32) -> V2 { return V2 {a.x * k, a.y * k}; }
inline const operator * (k: f32, a: V2) -> V2 { return a * k; }
inline const operator - (a: V2) -> V2 { return V2 {-a.x, -a.y}; }

const HALF: V2 = V2 {1, 2} * 0.5;

system Step {
    mut p = V2 {};
    p += 2 * HALF;
    p = p + -HALF;
}
```

- `operator` defines `+`, `-`, `*`, `/` or `%` for operand types of which at least one is a struct. A one-parameter `-` defines negation.
- Each combination of symbol and operand types has at most one definition. Overloads are chosen from the operand types, without conversions. An unmatched combination is an error.
- A number literal takes the numeric operand type of the only overload that fits, so `2 * v` needs no suffix.
- `a op= b` on a struct calls `op` and assigns the result. The target is a plain variable, field or global.
- An operator follows the rules of a function, including `inline` and `const`.

A mutable global `mut contacts: Buffer<Contact> = [];` owns a growable
sequence. Elements have a fixed layout and may contain entity handles,
arrays and plain records. Index with a `u32`. Only elements below
`.count` are accessible. `.capacity` reports reserved slots.
`.reserve(n)` ensures total capacity for at least `n` elements.
`.push(value)` appends an already evaluated value. `.clear()` removes
all elements and `.truncate(n)` reduces the count to at most `n`.
Both retain capacity. Buffers cannot be copied or used as reactive
change sources. An element borrow prevents structural writes through
the buffer for the duration of the loan.

`buffer.checked_end(n)` takes and returns a `u32`. It raises N111 if
`n > buffer.count`. A saved end is an ordinary value. The compiler can
reuse the check for indices below that end as long as it proves the
buffer cannot shrink and the index has not changed since the comparison.
After a possible shrink, an access still checks the current length.

A call can borrow multiple whole elements of one buffer, including dense
query columns. For example, `exchange(&mut items[i], &mut items[j])`
reserves each element until the call returns. Each index must be in bounds.
Equal literal indices with an exclusive borrow cause E320. If distinctness
is unknown, overlapping arguments cause N105 before the call. Guard the
call with `if i != j` when equal indices should skip the operation.

## Bodies and control flow

```ecs
fn capped_damage(hp: u32, damage: u32) -> u32 {
    if hp == 0 { return 0; }
    return min(hp, damage);
}

system Inspect {
    mut remaining = 3;
    while remaining > 0 {
        remaining -= 1;
        if remaining == 1 { continue; }
        if remaining == 0 { break; }
    }
    if let hp = player[Health] {
        hp.value -= capped_damage(hp.value, 10);
    } else {
        // Composant absent ou entité supprimée.
    }
}
```

| Construct | Contract |
| --- | --- |
| `{ statements }` | Block with a local scope; braces are required. |
| `let name[: Type] = expression;` | Immutable value; `mut` replaces `let` for a modifiable value. |
| `target = expression;` | Assignment; `+=`, `-=`, `*=`, `/=`, `%=` evaluate the target and read its old value only once, before the right-hand side. |
| `expression;` | Call or expression whose result is ignored. |
| `if condition { ... } else if condition { ... } else { ... }` | A single branch; `else` parts are optional. |
| `if let name = access { ... }` | Optional component, pair, or query binding. The alias is scoped to the success block. An `else` branch is optional. |
| `if let a, b = e[A, B] { ... }` | Bind several components of one entity when all are present. |
| `while condition { ... }` | Boolean condition reevaluated before each iteration. |
| `match value { A => ..., B \| C => { ... } _ => ... }` | Run the first arm whose pattern equals the value. |
| `for bindings in Query { ... }` | ECS traversal; local form `for typed bindings { ... }`. |
| `parallel for i in start..end { ... }` | Parallel loop over a `u32` range; iterations run on the worker pool with checked indirect buffer accesses. |
| `break;` / `continue;` | Leave the nearest loop / go to its next iteration; error outside a loop (`break` and `return` are forbidden inside `parallel for`). |
| `return expression;` / `return;` | Leave a function with a value / `unit`; error outside a function. |

- `match` evaluates its value once and tests the arms in order. A pattern is an enum variant, `_`, or an expression compared with `==`. An arm body is a block, or one simple statement followed by a comma. A match on an enum covers every variant or ends with `_`; a match on an integer ends with `_`. A duplicate variant or an arm after `_` is an error.
- `if` and `while` conditions require a `bool`. Blocks produce no value; all exits of a function return the same type and no path can omit its value return.
- Local bindings are visible after their declaration, in their block and its sub-blocks. Redeclaring in the same scope is forbidden; a nested scope can shadow an outer name.
- `break`, `continue` and `return` release the borrows they leave; they do not publish commands. Publication remains at the end of the system or batch.
- Simple statements end with `;`; no `;` follows a control block. `emit`, `transition`, `despawn` and `stop` are also statements, described below.
- Identifiers: ASCII letters or `_`, then letters, digits or `_`; keywords are reserved. Comments: `//` to the end of the line and `/* ... */` without nesting.
- Strings use double quotes; escapes `\\`, `\"`, `\n`, `\r`, `\t`, `\{`, `\}`. An interpolation `{expression}` uses the same typed expressions as the rest of the language; booleans, numbers, durations, strings and enum variants can be formatted, other types are rejected.

### Lexical and syntactic details

- Decimal numerals start with a digit. A decimal point must be followed by a digit. An exponent uses `e` or `E`, an optional sign, and at least one digit.
- Integer type suffixes attach to whole numerals. Float and duration suffixes attach to whole or decimal numerals. Durations must represent an exact number of nanoseconds.
- Comma-separated lists allow a final comma. World entries are adjacent without commas.
- In a block header, a bare `{` starts the body. Parenthesize a record initializer used directly in the header, as in `if value == (Position {0, 0}) { ... }`.

### Standard output

```ecs
system ShowScore in Startup {
    let score = 42;
    print("Score ");
    println(score);
    println("Double score = {score * 2}");
}
```

- `print(value)` writes one value to standard output. `println(value)` also writes one LF byte. Both return `unit` and flush standard output before returning. Use `println("")` for an empty line.
- The names are reserved for global declarations. The argument follows the same type and formatting rules as interpolation. Strings are written as UTF-8 bytes. A present component field can be read directly.
- The argument is evaluated once before the call writes any bytes. A call writes its bytes together with respect to other RECS output calls. Calls in the same execution follow evaluation order. Existing scheduling constraints apply between producers. Independent producers can write in either order.
- Output happens at the call, including inside functions, systems, event handlers and hooks. Each executed call writes, including calls repeated by a loop. Initializers and pure calculations cannot perform this effect, including through a function call.
- A write or flush failure is fatal and diagnosed at the call. Bytes already written remain visible.

## Components and tags

```ecs
struct Position(x: f32, y: f32)

struct Velocity(x: f32, y: f32)

struct Health(value: u32 = 100)

tag NoIntegrate()
tag Enemy()
tag Player()
```

## Constants and global state

```ecs
const DELTA_TIME: f32 = 0.016;
mut count = 0;
mut gravity: f32 = 9.81;
mut selected = player;
player {}
```

- A `const` is evaluated at compile time. It can reference other constants declared anywhere in the file. A cycle between constants or default fields, or an invalid constant calculation, is a compile error.
- Declaration initializers use literals, constants, built-in operations, value constructions and static entity handles. A static handle is reserved before startup, so it is a constant.
- Initializers and field defaults can call `const fn` and the constant built-ins. World access, mutable globals, time, state, and ordinary function calls are forbidden. Use a `Startup` system to compute a value from the world.
- Global accesses during execution take part in dependency analysis.

## Entities

```ecs
player {
    Position: {0, 0}
    Velocity: {1, 1}
    Player
}

wall {
    Position: {10, 20}
    NoIntegrate
}
```

The compiler prepares defaults, prefab templates, global initializers and initial entity data. At startup, the executable reserves all static entity handles before materializing those values and installing components and relations. A relation can therefore target an entity declared later. It validates the complete world before derivations and entry hooks. An invalid initial calculation prevents startup and is diagnosed at its expression.

## Entity component access

```ecs
system HealPlayer {
    if let hp = player[Health] {
        hp.value += 1;
    }
}
```

- `entity[Component]` borrows the component, without copying.
- Despawned entity or absent component: the block is skipped.
- Reads, writes and borrow conflicts are checked automatically.

## Prefabs

```ecs
prefab ZeroPositioned {
    Position: {0, 0}
}

prefab Monster : ZeroPositioned {
    Health: {100}
    Enemy
}

player : ZeroPositioned {
    Velocity: {1, 1}
}

enemy : Monster {
    Health: {200}
}
```

- Single inheritance, without cycles; the instance overrides inherited values.
- In a prefab's descendants, `self` names the root entity of the instance. A child can target it, as in `(DrivenBy, self)`, or pass it to a nested prefab.
- Omitted field: declared default value, otherwise an error. Initializations are positional or named, not mixed.
- Each declaration lists each component or `(relation, target)` pair at most once. After overrides are applied, relations respect `exclusive` and `acyclic`.
- The compiler prepares the prefab template once. Each instance receives independent values. `spawn` evaluates its overrides when it issues the command.

### Entity trees

```ecs
struct Dimensions(width: f32, height: f32)
tag Visible()

prefab Panel {
    Dimensions: {1, 2}
    expose Dimensions.width
}

prefab House(span: f32 = 3) {
    door : Panel { width: span }
    with Visible {
        for i in 0..3 {
            Panel { width: span + i }
        }
    }
}

village {
    cottage : House(span: 4) {}
}

query Parts(d: Dimensions, (ChildOf, = village.cottage))

system Inspect in Startup {
    if let d = village.cottage.door[Dimensions] { println(d.width); }
    let second = spawn House(span: 6) {};
}
```

- A nested entity declares a direct child. Each child has its own handle.
  Nesting supplies `relation ChildOf() exclusive acyclic` when needed.
  Within an engine scene an explicit declaration must have both modifiers.
  Reparenting replaces the pair. Despawning a parent detaches its children.
- `name : Prefab { ... }` names an instance. A bare prefab name followed by
  a body creates an anonymous instance. Use `_ : Prefab { ... }` for an
  explicit anonymous name. Other bare identifiers name ordinary entities.
- Names are unique among siblings. A dotted path identifies a named static
  entity at compile time. It keeps referring to the original handle after
  reparenting. Dynamic children can be selected by relation queries.
- Prefabs inherit children and exposed properties. A child template expands
  once per instance. Recursive construction and duplicate child names are
  errors. A composite `spawn` reserves the root and its descendants in
  parent-first order and returns the root handle. Normal publication rules
  apply to all the commands.
- Parameters are typed values. Supply named arguments in parentheses after
  the prefab name. Missing arguments use their declared defaults or produce
  an error. Arguments for static entities must be constant. Arguments of a
  dynamic instance are bound once in parameter order.
- A prefab parameter declared with `const`, as in `prefab Grid(const size: u32)`,
  takes a compile-time argument in both static and dynamic instances. It can
  determine the shape of the instance through a scene loop bound.
- `expose Component.field` makes the field an initializer property.
  `expose Component as alias` exposes the whole component. Both allow an
  explicit alias with `as`. A property patches the corresponding field of
  the inherited record. A full component entry replaces that record.
- `with Tag, Component: { ... } { ... }` supplies defaults to the entities
  directly in its scope. Inner defaults and explicit entries take priority
  in that order. Defaults do not cross an entity boundary.
- `if condition { ... } else { ... }` in a scene body keeps the entities of
  one branch. The condition is a constant `bool`, evaluated per instance
  and per loop iteration, so a prefab parameter declared `const` or a loop
  value can choose the shape. `else if` chains are allowed.
- Scene loops declare entities at compile time. `for i in 0..size` accepts
  constant `u32` bounds and excludes the upper bound. Equal or reversed
  bounds give an empty range. `for x in [-1, 1]` iterates a list in source
  order. `for item in ITEMS` iterates a constant array in index order,
  including arrays of records. Each iteration has its own value binding. Names must remain unique
  after instantiation. These loops are distinct from query loops inside
  executable bodies.
- A repetition has the same initial world, identities, relation targets,
  and initializer effects as instantiating each iteration in source order.
  The compiler may describe a regular group with one template, its ranges,
  and typed expressions. It may defer an expression only when it proves
  validity across its full range and preserves the language's numeric rules.
  Check logical cardinality against the target's entity capacity, counting
  both individually expanded entities and entities represented by templates.
  Bound compile-time loop expansion and exhaustive evaluation and diagnose a
  budget failure at its source.


## Queries

```ecs
query Movable(pos: Position, vel: Velocity, !NoIntegrate)
query Enemies(Enemy, hp: Health)
query Players(Player, pos: Position)
query AllPositions(pos: Position)
query OptionalHealth(pos: Position, hp: ?Health)
```

`!` excludes a component. `?` makes its presence optional. Read and write accesses are inferred from each use.

`Enemies.count` gives the number of rows as `u32`. `Enemies.nth(i)` returns
the entity at zero-based index `i: u32` in traversal order. An index at or
beyond the count is a runtime error. Both operations require a named query
without `changed`, relation or projection terms. They use the sizes of
matching tables and membership changes only at publication.

A named single-entity query can declare private columns initialized
from constants.

```ecs
query Bodies(id: entity, body: RigidBody, collider: Collider) {
    local quiet: u32 = 0;
}
```

`Bodies.quiet[i]` reads or writes the column at dense offset `i` and
`Bodies.nth(i)` returns the handle at that offset. `Bodies.index(id)`
returns the current dense offset or `4294967295u32` when the handle is
absent. A normal named query loop follows ECS table order. A query
with an entity binding and locals also accepts named dense bindings.

```ecs
for id, body, collider, row: index, ticks: quiet in Bodies {
    ticks += 1;
}
```

`row: index` binds the immutable `u32` offset `Bodies.index(id)` for the
current member. `ticks: quiet` aliases the writable place `Bodies.quiet[row]`.
Each binding is optional. Only positional bindings participate in the
loop arity and the optional leading ordinal still counts ECS visits.
Treat offsets as temporary and use full handles for persistent identities.
Optional terms do not determine membership. Required and excluded terms
do. A query local cannot be observed by a reactive change source.

Structural publication keeps values for entities that remain in the
query. A published exit removes the row and can move the final row into
its place. An entry initializes all columns from their declared values.
Initial members receive their defaults before Startup.

```ecs
on enter Bodies(id) as Register in Physics before StepPhysics {
    // Look up current membership if needed.
}
on leave Bodies(id) as Unregister in Physics before StepPhysics {
    // The full old handle remains suitable for clearing external caches.
}
```

Each handler is scheduled like an event handler. The payload is an
entity handle. Membership is compared before and after the structural
publication, so removing and restoring a required component in one
publication preserves the row and produces no notification. Entry
handlers also receive the initial members. The world can change before
the handler's slot. Use a checked lookup when accessing a member from a
notification.

`name: Component of Relation` binds a component of the target of the
source's `Relation` pair, as in `query Balls(p: Transform3d, game: Match of
ChildOf)`. A row whose source has no such pair, or whose target lacks the
component, is skipped. A non-exclusive relation produces a row per target.
The binding takes its place in the loop like the other bindings, and `&` or
`&mut` choose its access. The target itself stays hidden; add a
`(Relation, as target)` term to bind it too. Lookup terms are allowed in
loops, not in projections or per-entity systems.

A named query loop can take an additional first binding, as in
`for i, hp in Enemies { ... }`. The binding is the zero-based `u32` index
of each visited row, including when a previous iteration used `continue`.

A loop can request a read borrow with `for &position in Positions` or allow
writes with `for &mut position in Positions`. A local query places the same
marker before the binding, as in `for &mut position: Position`. Named queries
declare their selection once and each loop chooses its access. An unmarked
binding infers access from its use. `if let &position = e[Position]` and
`if let &mut position = e[Position]` use the same markers.

In `if let &mut p, &v = e[Position, Velocity] { p.x += v.x; }`, each
binding chooses its own access. A group has at least two distinct names and
the same number of distinct component, tag or projection names, paired by
position. Projections are read-only. Pair accesses use the single-binding form.

Evaluate the entity expression once, before introducing any aliases. Check
the accesses from left to right with the rules of nested single bindings.
A dead entity or the first missing entry ends the checks and selects the
optional `else` branch. Only attempted accesses contribute dependencies.
Borrow conflicts remain errors. All aliases are scoped to the success block
and refer to the original data. No partial binding survives a failed check.

## Systems

```ecs
system Move {
    for &mut pos, &vel in Movable {
        pos.x += vel.x * DELTA_TIME;
        pos.y += vel.y * DELTA_TIME;
    }
}

system Gravity before Move {
    for pos, &mut vel in Movable {
        vel.y -= gravity * DELTA_TIME;
    }
}
```

- By default: one execution per pass of the phase, so once per tick in `Update`.
- `before` / `after`: execution order.
- `when`: activation condition.
- `when changed` / `every`: reactive or periodic trigger.

## States and transitions

```ecs
state Game {
    Menu,
    Playing,
    Paused
}

system Movement when Game.Playing {
    // Déplacer le joueur.
}

on enter Game.Menu {
    // Afficher le menu.
}

on exit Game.Menu {
    // Retirer le menu.
}

event StartGame()

on StartGame(start) when Game.Menu {
    transition Game.Playing;
}
```

- One active variant per machine; the first one is the initial state.
- `transition` applies at the end of the current system or batch.
- Order: exit → state change → entry → notifications.
- Entry hooks of the initial state run at startup.
- Returning to the active state does not replay hooks.
- Identical requests are merged; conflicting destinations for the same machine in the same wave are rejected before its exit hooks.
- Changing state never destroys an entity automatically.

Conditions combine: `when Game.Playing && Connection.Online`.
To order hooks, name them:

```ecs
on enter Game.Menu as BuildMenu {
    // ...
}

on enter Game.Menu as FocusMenu after BuildMenu {
    // ...
}
```

### A transition from a hook

```ecs
on enter Game.Menu as SkipMenu {
    transition Game.Playing;
}

on enter Game.Playing as Begin {
    // Le menu a terminé tous ses hooks avant cette entrée.
}
```

- A wave groups the requests of the initial system or batch; the next wave groups those of all hooks of the previous wave. No recursive hook call.
- For each wave: all exit hooks → change of all affected machines → all entry hooks. An exit reads the old states; an entry reads the new ones.
- Each hook finishes its body and then applies its structural commands: a hook ordered after it sees its writes and its created entities. Its transition requests wait for the next wave.
- Within the exit stage or the entry stage of a wave, `before` and `after` constrain hook execution. The relative order of hooks left unordered is unspecified, including when they write the same data.
- Two hooks requesting different destinations for the same machine cause an error, even if they are ordered; there is no "last one wins". A request for the already active state is ignored.
- Waves finish before the cadence update, notifications and events. Cadence activation and event eligibility use the final states. Derivations remain readable and up to date in hooks, without waking reactions between two waves.
- These rules also apply to initial hooks. Each publication allows at most 1,024 transition waves by default; exceeding this limit stops the program with the chain of machines and hooks. The limit is configured with `--max-transition-waves N` at compilation, for a strictly positive integer.

## Time management

```ecs
system Physics every 16ms when Game.Playing {
    let step = time.step.seconds() as f32;
    for pos, vel in Movable {
        pos.x += vel.x * step;
        pos.y += vel.y * step;
    }
}

system Autosave every 30s {
    // This system remains active while the game is paused.
}
```

- A frame is one host tick. `time.delta` is the monotonic duration between the starts of the previous and current frames. The first frame measures from the end of `Startup`.
- RECS samples the duration once at frame start. Every system, handler, hook, function and runtime derivation reads the same value throughout the frame, including every catch-up step.
- Before the first frame, `time.delta` is `0ns`. `Shutdown` reads the last frame's delta, or `0ns` if no frame ran.
- At frame start, publish any change in `time.delta` before the first scheduled work. Invalidate dependent derivations, stabilize the observed results and notify reactions as at other publications. Derivations compare their published results under the normal value equality rules.
- `time.elapsed` gives the current position on the simulation timeline. Inside a periodic phase or a system with a cadence it is the current deadline. Elsewhere it is the simulation time at the start of the frame. It is available everywhere, so animations need no clock of their own.
- `time.step` gives the constant cadence period inside a periodic system or
  handler body, including a body scheduled in a periodic phase.
- `time.since(Target)` gives the simulation time since the last deadline of
  a periodic system or periodic phase, or since its activation before its first
  deadline. It stays below one period unless the cadence falls behind. A system
  that draws state stepped by `Target` uses it to interpolate between steps.
- Durations use `ns`, `us`, `ms` or `s`. `duration.seconds()` returns an `f64`. Convert explicitly to `f32` when needed. A fixed-step calculation uses the cadence period as its integration step.

An ordinary system can read the frame duration directly. For example, `system LogFrame { println(time.delta.seconds()); }` logs the duration in seconds on every frame.

**Cadences.** `every D` schedules the first deadline one period after activation. `D` is a positive constant duration. The simulation timeline advances by the frame delta. Periodic work catches up in deadline order. The default catch-up limit is eight steps per system or periodic phase per frame. When the earliest remaining deadline reaches that limit, later deadlines in the same phase wait. Later phases see the latest published state. Pending deadlines carry over to the next frame.

**Pause and resume.** Initialize cadences from the states settled at startup. After each publication, update the cadences that depend on a changed final state. Deactivation clears pending deadlines. Reactivation starts a full period after the simulation time frozen at frame start, even when a late step triggers the state change. Simulation time starts at zero before the first frame.

Two separate publications that pause and resume `Physics every 16ms` during a frame at simulation time `32ms` set the next deadline to `48ms`. If the same state changes occur within one publication, the final state remains active and the cadence keeps its deadline.

Each ordinary phase has one cadence group for its periodic systems. The group runs deadlines in chronological order and publishes after each invocation. Internal `before` and `after` constraints order work at the same deadline. The relative order of unconstrained work at that deadline is unspecified. The group has one slot in the phase and its order relative to ordinary systems and handlers follows the phase's ordering constraints.

Cadences combine with reactions.

```ecs
system Refresh every 100ms when Game.Playing && changed score {
    // Refresh at a deadline when the score has changed.
}
```

A deadline with no pending change passes without invoking the body. A pending change remains until the reaction handles it. Cadence clauses apply to systems and phases. Hooks run during their triggering publications. Event handlers run at their phase slots. Cadences run at frame boundaries with work due.

## Local queries

```ecs
system Stop {
    for vel: Velocity, NoIntegrate {
        vel.x = 0;
        vel.y = 0;
    }
}
```

A query used only once can be declared directly in a loop.

## Functions

```ecs
fn length(v: &Velocity) {
    return sqrt(v.x * v.x + v.y * v.y);
}

fn accelerate(v: &mut Velocity, amount: f32) {
    v.x += amount;
}

fn accelerated(v: Velocity, amount: f32) {
    mut result = v;
    result.x += amount;
    return result;
}

system Acceleration {
    for vel: Velocity {
        accelerate(&mut vel, 2); // Modifie le composant.
        let preview = accelerated(copy(vel), 2); // Calcule une autre valeur.
    }
}
```

- The signature fixes how an argument is passed, for a local value as for a component.
- `&value` lends for reading; `&mut value` lends for writing. Fields remain accessible with `.`.
- A local value passed to `T` is copied semantically; references are never inserted implicitly.
- `copy` copies fields and string contents, without sharing mutable data.
- Function return types and effects are inferred, including through borrows.

A `const fn` takes parameters by value. It may read constants, build values,
update local variables, branch, loop, and call other constant functions. A call
in a constant initializer is evaluated during compilation. Each evaluation
permits up to 256 active calls and one million evaluated expressions and flow
steps in constant functions. An exceeded limit or an invalid calculation is
diagnosed at the operation. Calls in executable bodies use ordinary function
execution and its runtime checks.

Several functions can share a name when their parameter types differ.
A call chooses by argument types. Arguments other than number literals are
typed first, from left to right, each with the parameter type its remaining
candidates share. Number literals follow: an expected result type narrows
the candidates, then a literal takes the only numeric parameter type left,
or the type of the first declaration left. A call must end with one
candidate. Two declarations with the same parameter types are an error.

An `inline fn` requires native inlining at direct call sites, including in
unoptimized builds. It can also be declared `inline const fn`. A function
in a recursive call group cannot require inlining.

### Borrow duration

```ecs
system HealTwice {
    if let hp = player[Health] {
        hp.value += 1; // Dernière utilisation de hp.
        if let again = player[Health] {
            again.value += 1; // Même composant, nouvel emprunt valide.
        }
    }
}
```

- On the same data, several read borrows or a single write borrow. A borrow of the whole component or pair covers its fields. Explicit borrows of distinct fields are disjoint.
- The borrow starts when a loop or `if let` alias is bound, or when `&` or `&mut` is evaluated. Outside argument passing, it ends as soon as no remaining possible path reuses the alias, at the latest when its block or loop iteration exits.
- `&` and `&mut` can reborrow through an existing alias. During the reborrow, incompatible accesses through the original alias are suspended. A borrowed argument stays reserved until the call returns, including during the evaluation of the other arguments.
- A proven conflict is reported at compile time with both accesses. If the conflict depends on runtime identity, the check precedes the second borrow. An absence remains an unsatisfied `if let`. Accesses proven compatible need no dynamic check.
- A conditional acquisition reached through a function is checked when that acquisition executes, including when the caller provides a known entity.

## Relations

```ecs
relation ChildOf()
relation Targeting()
relation Owns()

Level1 {}

enemy : Monster {
    (ChildOf, Level1)
    (Targeting, player)
}

query Children(pos: Position, (ChildOf, = Level1))
query Targets(e: entity, (Targeting, as target))

system Follow {
    for e, target in Targets {
        // Suivre la cible.
    }
}
```

- A `(relation, target)` pair is unique per source; several targets are allowed.
- In a query, `(Link, = entity)` filters by a static entity. `(Link, as target)` binds each matched target. `(Link, _)` matches any target without binding it. Excluded terms use `=` or `_`.
- Despawning an entity removes its incoming and outgoing relations, without despawning the other entities.
- Adding an existing pair replaces its data; removing an absent pair does nothing.

```ecs
relation Parent() exclusive acyclic
```

`exclusive` limits each source to one target: an addition replaces the old pair.
`acyclic` rejects any addition that creates a cycle, including a self-loop, before it is applied.

## Relations with data

```ecs
relation Damages(amount: u32)

trap {
    (Damages, player): {25}
}

query DamageSources(source: entity, d: (Damages, as victim))

system ApplyDamage {
    for source, d, victim in DamageSources {
        if let hp = victim[Health] {
            hp.value -= min(hp.value, d.amount);
        }
    }
}
```

- `source: entity` always binds the traversed entity; `victim` binds the target of `Damages`.
- `d` borrows the data of this pair. One row is produced per matching pair.
- The loop takes the bindings in query order: source, data, target.
- A target binding cannot be redeclared as a source; a name collision is an error.

Each source contributes one choice per matching pair for each pair term.
A fixed target contributes at most one choice. A required term with no choice
skips the source. An optional term with no choice contributes one absent data
and target binding. An excluded term skips the source if any pair matches.
When several pair terms contribute choices, the query emits one row for each
combination. Component terms apply to the source for every combination.

### Reading and modifying a pair

```ecs
system ConfigureTrap {
    trap.add((Damages, player), {amount: 25});
    trap.add((Targeting, player));
    trap.remove((Targeting, player));
}

system WeakenTrap after ConfigureTrap {
    if let damage = trap[(Damages, player)] {
        damage.amount = 10;
    }
}
```

- `source[(Relation, target)]` borrows a specific pair, like `source[Component]`; despawned target or source, or absent pair: `if let` fails. The accesses take part in borrows, conflicts and reactive dependencies.
- `source.add((Relation, target), {fields})` adds or replaces the complete data. Positional or named fields, not mixed; omitted fields use their default values. Without explicit data, all fields must have a default; a relation without data simply uses `add((Relation, target))`.
- `source.remove((Relation, target))` removes only this pair; absent pair, or source or target already despawned: no effect.
- `add` and `remove` are deferred to publication. Modifying a borrowed field is immediate and notifies at publication, like a component; a read never creates anything implicitly.
- When an addition is applied, source and target must exist, including when they come from an earlier `spawn` in the same batch. The `exclusive` and `acyclic` constraints are checked against the result of the preceding commands; an exclusive replacement is validated before the old target is removed.

## Dynamic creation

```ecs
system Spawn {
    let e = spawn {
        Position: {20, 30}
        Velocity: {1, 0}
    };
    let enemy = spawn Monster { Position: {20, 30} };
}
```

- `spawn { ... }` takes a list of component, tag and relation pair entries. These entries define the entity's initial composition. `spawn {}` creates an entity with no components, tags or pairs.
- `spawn Prefab { ... }` starts with the named prefab and applies the entries as overrides. Both forms return an `entity`. Entry values and relation targets are evaluated when the command is issued.
- A spawn site fixes its component, tag and relation types at compilation. A loop or branch can determine how many times a site runs. Later structural commands can change the entity's composition.

## Structural changes

```ecs
system Freeze {
    for e: entity, hp: Health {
        if hp.value == 0 {
            e.add(NoIntegrate);
            e.remove(Velocity);
        }
    }
}

system Cleanup after Freeze {
    for e: entity, hp: Health {
        if hp.value == 0 {
            despawn e;
        }
    }
}
```

- Structural commands are applied in their emission order at the end of the system or batch; query composition stays as it was before this publication.
- `spawn` reserves a handle immediately; its components become visible at publication. Later commands can use this handle.
- `add` replaces a component that is already present; removing an absent component and repeating `despawn` have no effect. Other mutations on a despawned entity are errors.
- A stale handle never designates a new entity; an exhausted generation permanently retires its slot.
- A delay is removed only if all observations remain identical.

### Write, then publish

```ecs
mut health: u32 = 100;
derive alive = health > 0;

system Defeat {
    health = 0;
    let remaining = health; // 0, immédiatement.
    let stillAlive = alive; // false, recalculé à la lecture.
    // Les réactions attendent la fin du système.
}
```

- An assignment modifies the value immediately: later reads in the system or batch see this write, including through a function or a valid alias.
- An invalidated derivation is recomputed if it is read in the same body. Its pure reads can temporarily reborrow for reading the sources already borrowed for writing in the current call chain. These reads end with the calculation, before the body resumes.
- At publication: structural commands → transitions and hooks → cadence update → derivation stabilization → notifications and events become available.
- Several writes in the same body produce one merged notification. Sources notify even if they return to their initial value; derivations compare their final result with the last published result, without exposing intermediate results to subscribers.
- Other systems observe the result after publication, according to their order. Publication is not a transaction: an error does not undo any write already performed.
- A publication with no pending effect passes its order point with a local test. The compiler removes this test when the body's effects prove that the point is empty. A publication with work consults only the affected commands, transitions, cadences, derivations and batches.

## Change detection

```ecs
query ChangedPositions(pos: changed Position)

system Sync {
    for pos in ChangedPositions {
        // Synchroniser uniquement les positions modifiées.
    }
}
```

- Each system, handler or hook keeps one cursor per named query or local query declaration. Traversals through a function share the consumer's cursor. A `derive` rejects this filter, because it depends on a consumer's execution history.
- An invocation freezes the change window until its publication. In a handler or a per-entity system, this window stays the same for the whole batch. Two traversals of `ChangedPositions` in this window select the same rows. Their values remain readable and up to date after a write.
- When the invocation succeeds, each traversed query acknowledges the publications visible at entry, including when the traversal is empty or interrupted by `break`. A skipped query keeps its cursor. Writes published by the invocation remain eligible for the next pass.
- On the first traversal, all rows that match the filters are eligible. An added component counts as changed; a removed component leaves the query. A write counts only when it stores a value different from the current one; fields are compared one by one and floats by bits. A write of an equal value notifies no query, reaction or derivation and leaves the renderer clean, so a system can assign every frame without guarding its stores.
- The index keeps the last published version per live entity and tracked component. Rewriting the component replaces this entry, however far behind the consumers are. A removal deletes the entry, a migration that keeps the component keeps its version, and an addition receives a new version.
- After the first traversal, an up-to-date cursor gives an empty result directly. For a sparse window, the query starts from the entries newer than the cursor and applies its filters to these candidates. The first traversal and dense windows use a contiguous traversal.

## Automatic reactivity

```ecs
mut health: u32 = 100;
mut score: u32 = 0;

derive alive = health > 0;

struct Title(text: string = "")
mut title = Title { text: "" };

system UpdateTitle when changed score {
    title.text = "Score: {score}";
}
```

**`derive` computes a value.**

- Read-only, inferred type, dependencies tracked automatically.
- Pure calculation: no effect on the world; local calculations remain allowed.
- Recomputed before observation if a dependency is invalidated.
- Identical result: subscribers are not woken. `health` goes from 100 to 99? `alive` stays true.
- Owned and comparable result; strings compared by content, structures by fields, floats by bits.
- Global or per-entity derivations; calculation cycles are rejected. Types without defined comparison and borrowed results are rejected.

**`when changed` triggers an action.**

- A first execution initializes the output.
- Only the sources after `changed` trigger the system.
- Several sources: `when changed (score, alive)`.
- Pending notifications are merged; a reaction runs at most once per pass of its phase, or per deadline if it is periodic. A change after its execution waits for the next pass.
- An inactive state condition keeps the need for refresh until resumption.
- A reaction cannot modify its own sources, directly or indirectly.

A derived read reflects the writes already performed; it never moves a producer system forward.
A reaction waits for a slot compatible with its phase, its cadence and its ordering constraints. If this slot has passed, its invalidation waits for the next pass.
A notification is acknowledged after successful execution.
To keep each occurrence rather than the last value, use an event.

### Explicit order takes precedence

```ecs
mut score: u32 = 0;
mut seenBefore: u32 = 0;
mut seenAfter: u32 = 0;
derive doubled = score * 2;

system ReadBefore before Increase { seenBefore = doubled; }
system Increase { score += 1; }
system ReadAfter after Increase { seenAfter = doubled; }
```

First tick: `seenBefore = 0`, then `score = 1`, then `seenAfter = 2`.
Computing `doubled` does not move `Increase` before `ReadBefore`. On the second tick, the reads give 2 and 4 respectively.
The read of `doubled` follows the schedule. Without a constraint placing a reader relative to `Increase`, it may observe either the previous value or the value published by `Increase`.

### A UI that follows the selection

```ecs
mut selected = player;
mut inspector = Title { text: "" };

fn selected_health() {
    if let hp = selected[Health] {
        return hp.value;
    }
    return 0u32;
}

derive selectedHealth = selected_health();

system UpdateInspector when changed (selected, selectedHealth) {
    inspector.text = "Health: {selectedHealth}";
}
```

- The calculation follows the selection, the presence of `Health` and its `value` field.
- Changing the target replaces the old subscriptions; despawning the target invalidates the calculation.
- Also observing `selected` refreshes the UI even if two targets have the same health.
- Here, an absent component gives zero; its presence can be derived to distinguish the cases.

Derivations also follow active branches, relations and changes in query composition.
An aggregation can still traverse its query again during recomputation.

Strings and interpolation are part of the language. Formatting runs only during refresh; widgets and rendering remain the application's responsibility.

### A UI with several items

```ecs
struct Item(name: string, count: u32)
struct Text(value: string = "")

derive ItemView for (item: Item) {
    label = "{item.name} ×{item.count}";
    empty = item.count == 0;
}

system UpdateRow for (view: ItemView, text: Text) when changed view {
    text.value = view.label;
}
```

- `derive ... for (...)` creates a read-only computed component on each matching entity; its fields are inferred.
- Filters, tags, exclusions and optional terms are those of local queries. A projection does not accept relation traversals that produce several rows per entity; it can read a target from a pure function.
- Each entity owns its result and its subscriptions. Unchanged fields do not notify their readers.
- An added input initializes the projection; losing a required component removes the projection; destroying the entity frees its tracking. Changes stabilize before the publication's observers.
- Query aliases and `entity[ItemView]` designate this entity's projection. Each read fetches the current value, even through an already borrowed `&` parameter. `copy(view)` captures the current value in an independent copy. `&mut`, `add` and `remove` are rejected on a projection.
- `system ... for (...)` runs its body for each eligible row. `changed view` tracks only this row; `changed view.label` observes a specific field.
- A new row runs a first time, including when `Text` is added after `ItemView`. Leaving the query deletes its tracking; returning to it resets the reaction.
- Changes are merged per row. Inactive rows keep their invalidation until resumption; writes to `Text` do not trigger this reaction.
- The processed rows form a batch: commands and events are published at its end. With `every`, a single schedule triggers the system and only its invalidated rows are processed.

```ecs
system Restock for (item: Item, view: ItemView) before UpdateRow {
    if view.empty {
        item.count = 1;
        let stillEmpty = view.empty; // false via le même alias.
    }
}
```

A write to a dependency invalidates the row's value. The next read recomputes it on demand, then later reads reuse the cache until a new invalidation. The projection's composition and its notifications change at publication. The compiler can read the cache directly as long as it proves that no write has invalidated it.

## Events

The [first program](#first-program) emits a `Hit` and handles it with `on Hit(hit)`.

- `emit` buffers; each producing publication forms one batch per event type. `on` runs its body once per event of this batch.
- Several producers may emit the same event without an ordering constraint between them. The relative order of their batches is unspecified whenever the schedule leaves those publications unordered, including when periodic systems share a deadline. Use `before` or `after` to order those producers when the order matters.
- Publication happens after the producer's structural commands and transitions.
- Each eligible consumer receives each event once; reading does not deprive the others.
- `when` fixes eligibility at publication, for the whole batch. A consumer inactive at that moment does not receive this batch; a later state change does not withdraw a batch already accepted.
- A reached guard acknowledges its changed queries even when it returns false. Batches for the current publication are captured before guard evaluation. Guards run in event declaration order and then handler declaration order. Their ordinary writes are immediately visible. Their commands, transitions, notifications and emissions publish together after all captured batches have been routed.
- Within a batch, events are processed in their order: the writes of the first are readable by the next. Structural commands, transitions, notifications and new emissions wait for the end of the batch. No other system runs in between.
- Emissions from a handler form a new batch, without an immediate recursive call. The number of events triggers no invocation limit; captured batches are processed entirely.
- Consumer queues reference a shared typed batch, freed after its last read. The list of possible recipients is compiled per event type. A type without consumers has no buffer; its arguments keep their observable effects and errors.
- Impacts on the same entity are not parallelized without a proof of safety.

Like hooks, handlers accept a name with `as` and `before` / `after` constraints. They also accept `in Phase` and `when Condition`.

Two `Hit(player, 10)` in the same batch remove 10 health in turn. If the first event requests `despawn player`, the second can still read `Health`: the despawn happens at the end of the batch. To make the structural effects of one event visible to the next, emit them from two ordered systems: they create two separate publications.

### Component filters on entity pairs

An event whose first two fields are scalar entities accepts two component
filters. The bindings are entity handles. An optional first binding gives
the payload in its original orientation.

```ecs
event Impact(a: entity, b: entity, speed: f32)
on Impact(charge: Charge, other: RigidBody) { detonate(charge); }
on Impact(hit, charge: Charge, other: RigidBody) {
    if hit.speed > 3 { detonate(charge); }
}
```

Arguments evaluate once. At `emit`, the dispatcher checks published component
membership before queuing a match. Pending commands do not affect that test.
Dead handles cannot match. A handler can still receive a handle that has
since died. Unfiltered handlers receive the original event once.

Each distinct matching assignment produces one delivery, in forward then
reverse order. Equal component filters use only the forward order. A pair
with identical handles matches at most once per subscription. Consumers with
the same ordered filters share a batch. Filtered batches follow ordinary
batches for guard evaluation, in source event declaration order and then
order of first subscription to each filter combination.

`Impact.subscribed` is a compile-time boolean. It is true when the program
declares any handler for `Impact`, including filtered and entity-scoped
handlers, independently of runtime guards. Producers can use it to skip
work needed only for event tracking.

### Entity-scoped events

An entity or prefab can handle any event that declares a `target: entity`
field. The payload binding is optional. Inside the body, `self` is the
target handle. Anonymous entities use the same syntax.

```ecs
event Hit(target: entity, damage: u32)
mut health: u32 = 75;
player {
    on Hit(hit) { health -= min(health, hit.damage); }
}
```

Local handlers share one ordinary consumer per event type. Each payload
is dispatched to its exact target before the next payload. Prefab handlers
run before the instance's own handlers. Multiple handlers on one owner
run in declaration order. Static targets use a compile-time match on entity
handles. Shared templates use a private tag on their instances, including
spawned instances. Handler bodies can read the payload, globals and
components through `self`. Scene parameters and iteration variables are
outside the handler scope. Scheduling clauses belong to top-level handlers.

### An event between two phases

```ecs
phase Rendering after Update
event RefreshTitle(value: u32)

system Produce in Update { emit RefreshTitle(10); }
on RefreshTitle(message) as ApplyTitle in Rendering {
    // Traité pendant Rendering, après la publication de Produce.
}
```

- The handler without `in` belongs to `Update`. A batch waits for the handler's next slot in its own phase, respecting `before`/`after`.
- Later phase: processed during its next pass. Phase already passed, slot already passed, or periodic phase without an available step: wait until the next compatible pass, even on the next tick.
- Pending batches keep their values and their eligibility; the handler reads the current world at processing time, without a snapshot of the emission world.
- Each consumer keeps accepted batches in publication order. Waiting between phases neither merges nor loses occurrences.
- At the end of `Shutdown`, batches still pending are freed: no phase that has already finished is replayed.


## Execution and stop

```ecs
event Quit()
on Quit(message) { stop; }
```

- The executable creates a single world and runs its initialization and then `Startup`, without a prior tick. It then starts the ticks; each tick runs all ordinary phases and the due periodic steps in their order.
- The host targets a tick every 16 ms. Executables that can open a
  native window use the engine's default period. `--tick-period D`
  sets a positive period. The host sleeps until the next deadline.
  If a tick overruns, the next starts as soon as possible and sets
  its own deadline one period later. The first deadline is one
  period after startup completes.
- Simulation time starts at zero and advances once per frame by `time.delta`. Due periodic work catches up on that timeline.
- Simulation time keeps advancing during a pause. A guard such as `when Game.Playing` controls the systems that declare it.
- `stop;` requests a normal stop, without interrupting the current body, batch or tick. Their publications and remaining phases finish, then `Shutdown` runs once and the world is freed. Several requests are merged; from `Startup`, no tick starts; from `Shutdown`, the request has no effect.
- `stop` is a forbidden effect in `derive`. An interrupt or termination signal sent to the executable requests the same normal stop; a fatal error stops without running `Shutdown`.
- `recs run file.ecs --ticks N --tick-period D` runs up to `N` frames on a virtual clock without waiting. Each frame sets `time.delta` to `D` and advances simulation time by `D`. Initialization and body execution take no virtual time. Zero frames run initialization, `Startup` and `Shutdown`. The generated executable accepts the same options.
- `recs run` compiles with `-O1` by default and `recs build` with `-O3`. Both accept `-O0`, `-O1` and `-O3`. The level never changes program behavior. `recs run` can reuse a previous executable when the inputs, compiler, runtime, toolchain identity and options match.
- On Linux x86-64 (`x86-64-v3`, enabling AVX2, FMA, BMI1/BMI2 and POPCNT), `recs build` emits a native executable by default. `--emit=obj` produces an ELF relocatable object including the required runtime members. `--emit=llvm-ir` writes the verified LLVM module for inspection. The default extensions are `.o` and `.ll` respectively.
- With identical parameters, this mode fixes clock advances. Results and effect order are reproducible if the program is insensitive to the orders that the [Guarantees section](#guarantees) leaves free.

### Native diagnostics

`recs run FILE -O3 --profile PATH` writes a versioned JSON report after
Shutdown. It measures elapsed nanoseconds with the host's monotonic clock,
including when the game runs on a virtual clock. Output from the program
still goes to stdout. Timing has separate distributions for startup, the
first 64 frames, later frames and shutdown. An admitted fixed step gets
its own sample, including each step executed during catch-up. Invocation
samples combine the two systems in a fused kernel. An event handler is
sampled once per processed batch. A direct call to a function without an
explicit `inline` declaration has a function series per source call site.
The series records the callee, call site and enclosing declaration when
available. Argument evaluation belongs to the caller. Explicitly inlined
work stays in the enclosing sample. Timing frequent small calls can add
substantial overhead.

Inclusive time covers nested samples. Exclusive time subtracts their
elapsed intervals. Both include some measurement overhead. Percentiles use
histogram bucket upper bounds capped at the observed maximum. Durations
through 7 ns use exact buckets. Longer durations use four buckets per power
of two. Sample counts and totals saturate at the unsigned 64-bit limit.
The report counts discarded samples when the 64-level timing stack or a
distribution's sample count is full. The numeric series ID is local to the
report. Source identities use the declaration and its file-local byte span. Paths
are relative to the entry file's directory.

The report counts commands consumed, archetype migrations, versioned row
updates, published event rows and handler deliveries. Query counts include
visited scan candidates and rows passed to the body. A cardinality kernel
adds its logical row count. A relation join can yield several results from
one source candidate. Point probes count component and relation lookups
for dynamic presence tests in compiled bodies. The total for each stage
includes all recorded work. Each timing series lists counters attributed
to its own scope. Storage growth counters cover emitted LLVM growth
sites and report allocations requested and bytes copied from static images.
The allocator may move data during reallocation. Its internal copy volume
and the peak live allocation are unmeasured.

`recs build FILE -O3 --explain PATH` writes a versioned JSON report of the
RECS compiler's fusion, query, parallel execution and storage decisions.
Function entries count buffer checks, proven subscripts and indexed stores
in lowered blocks before LLVM optimization. The report lists the number of
compilation partitions. For an executable, `machine` describes surviving
function and row kernel symbols in the linked ELF, including addresses,
sizes, direct calls and jumps to explicitly inline functions, transfers to
`recs_fail` and packed SSE floating-point adds, subtracts, multiplies and
divides. These instruction counts describe static sites. A failure site
may serve multiple checks of any kind. Packed operations can also occur
within one iteration. Counts are partial when `decoded` is false.
Machine data is null for other artifacts or when unavailable.
When the linker emits
vectorization remarks, the report includes them as YAML in its LLVM section.
The section reports `unknown` when remarks are unavailable, including cache
hits where the backend does not rerun. The RECS decisions remain available
in those builds. Profile and explain destinations must be different from the
source files and the build artifact. Only profiled executables link the
profiling runtime.

## Phases

```ecs
phase Physics every 16ms after Update
phase Rendering after Physics

const physics_step = 16ms;

system Accelerate in Physics before Integrate {
    let dt = physics_step.seconds() as f32;
    for vel: Velocity {
        vel.y -= gravity * dt;
    }
}

system Integrate in Physics {
    let dt = physics_step.seconds() as f32;
    for pos, vel in Movable {
        pos.x += vel.x * dt;
        pos.y += vel.y * dt;
    }
}

system Render in Rendering {
    for pos in AllPositions {
        // Afficher l'entité.
    }
}
```

- Standard phases: `Startup` → `Update` → `Shutdown`. `Startup` and `Shutdown` run only once, at startup and at normal stop; `Update` runs on every tick.
- Without `in` or a constraint targeting a phase, systems belong to `Update`. `before`/`after` a phase places the system in an adjacent slot; a contradictory placement is rejected.
- An ordinary phase runs once per tick, in graph order. Each cadence group processes its deadlines there at its slot.
- A periodic phase repeats its entire graph at each due deadline. Acceleration and integration run together at 16 ms and again at 32 ms before rendering. Both steps read the current frame's delta. Each step exposes its own deadline through `time.elapsed`.
- In a periodic phase, systems inherit its cadence: an additional `every` clause is rejected. State conditions and reactions remain allowed; handlers and reactions pass their slot once per step. Batches received or invalidations that occur after this slot wait for a later step; work destined for another phase remains pending.
- A periodic phase starts one period after activation and applies the catch-up limit to complete steps.
- `Startup` and `Shutdown` are not periodic; a cadence on one of their systems is rejected. Custom phases run between these two lifecycle phases.
- Optional clauses appear in this order. Handlers can use `as`, followed by `in`, the system row query `for (...)`, the system cadence `every D`, `when`, and repeatable `before` or `after` constraints.

### Fixed slots in each phase

- The schedule respects `before` and `after`, their transitive constraints, and the ordering rules for phases, deadlines and publications. Work left unordered by those rules may run in either order. Source position and shared access create no ordering constraint, even when both bodies write the same value.
- Overlapping accesses must preserve the behavior of a valid serial order. Work may run in parallel when this preserves the required order, effects and memory safety.
- Each system without a cadence, each handler and each cadence group has one slot in this order. An ordinary system passes through it once; a reaction runs there if it is invalidated and active. A slot without work is passed without running a body.
- A handler captures the pending batches when it is reached, then processes them in order, with a publication after each batch. A batch received during its processing waits for its next pass; captured batches are neither merged nor dropped if the state changes.
- A publication can activate a reaction or feed a handler located later in the order, during the same pass. The pass resumes at the next slot. Systems without their own cadence evaluate their state condition at their slot. An own cadence follows the states at publications and tests its possible `changed` at the deadline. Event eligibility remains the one from their publication.
- A periodic phase opens a new pass at each step; a periodic system in an ordinary phase is invoked in its group at each allowed deadline. Chronology and catch-up limits take priority.
- Thus, `Produce → UpdateTitle → Render` refreshes and displays the title in the same pass. A change after `UpdateTitle` waits for its next pass: no stabilization loop replays the UI.

### Cadences before a UI

```ecs
system Sample every 10ms before UpdateTitle { /* ... */ }
system Simulate every 16ms before UpdateTitle { /* ... */ }
system UpdateTitle when changed score { /* ... */ }
```

At 32ms, with no earlier delay: `Sample@10 → Simulate@16 → Sample@20 → Sample@30 → Simulate@32 → UpdateTitle`. If `score` is invalidated, the title is refreshed only once, with the final result; a handler placed after this group captures all its available batches.

The compiler rejects `Sample → UpdateTitle → Simulate` because the order would split the cadence group. Place the UI after the group or put it in a periodic phase to run it at each step. External constraints apply to the entire group. Internal constraints break deadline ties.

### Trigger cost

- Slots and their ranks are precomputed. The scheduler advances among ready slots and indexes deadlines by time. A state change reevaluates only the conditions that depend on it. Batches already accepted keep their slot.
- A fixed dependency shares its description between the rows of a projection, for example `Item.count → ItemView.empty` on the same entity. Dynamic choices, such as `selected[Health]`, maintain links per target. Notifications are deduplicated and use IDs and reused buffers, without individual allocation.
- At publication, only calculations that are both invalidated and observed are stabilized, including for a paused reaction. A value without a subscriber waits for its next read; projection presence stays up to date. A notification already acquired remains pending even if a later publication returns the value to its initial state.
- A write to `Item.count` invalidates the affected calculations of this item. A fixed global dependency uses a shared version: the write advances this version, then the publication processes the subscribed rows that depend on it. An aggregation can traverse its query again if the compiler cannot maintain its result from the changes alone.

### Order constraints

- Add `UpdateTitle after Increase` to display the value published by `Increase` in the same pass, or `before Increase` to display the preceding value.
- The compiler reports cyclic constraints and constraints that split a cadence group.

## Automatic parallelism

```ecs
system MoveX {
    for pos, vel in Movable {
        pos.x += vel.x;
    }
}

system MoveY {
    for pos, vel in Movable {
        pos.y += vel.y;
    }
}
```

The compiler analyzes accesses down to fields and takes publication effects into account. These systems can be parallelized if their machine accesses are disjoint and if publications keep their observable effects and order.

```ecs
system MovePlayers {
    for pos: Position, Player {
        pos.x += 1;
    }
}

system MoveOthers {
    for pos: Position, !Player {
        pos.x -= 1;
    }
}
```

Disjoint queries can also allow parallel writes to the same component.

### Explicit parallel ranges

```ecs
parallel for k in start..end {
    out[k] = fma(a[k], scale, b[k]);
}
```

- `parallel for i in start..end { ... }` evaluates `start` and `end` as `u32` once and runs iterations `start..end` in parallel across the worker pool (empty when `start >= end`).
- Structural commands (`spawn`, `despawn`, `add`, `remove`), `emit`, `transition`, `stop`, `print`/`println`, buffer structural mutations (`push`, `clear`, `truncate`, `reserve`), `break`, `return`, mutations of outer locals, mutations of non-indexed globals and calls to functions with such effects are rejected at compile time (`E310` / `E315`).
- Direct writes to `buffer[i]` (indexed by the loop variable `i`) are proved disjoint at compile time with zero runtime overhead.
- Indirect accesses to a buffer or dense query column written at a non-`i` index are guarded by per-element atomic generation stamps and trap deterministically with `N105` if two distinct iterations access the same element and at least one writes it. Multiple iterations may read a shared element.

## Reductions

```ecs
mut total: u64 = 0;

system CountHealth {
    total = 0;
    for hp: Health {
        total += hp.value as u64;
    }
}
```

The compiler can split the accumulation across contiguous slices and combine the local results. It proves that intermediate values, overflow checks and observable effects allow this grouping. Mathematical associativity alone is not enough.

## Automatic fusion

```ecs
system Accelerate {
    for vel: Velocity {
        vel.x += 1;
    }
}

system Integrate after Accelerate {
    for pos, vel in Movable {
        pos.x += vel.x;
    }
}
```

The compiler can fuse traversals over shared tables if the dependency stays local to each row and if the intermediate publication is unobserved. It also processes the tables that match only one of the queries. An error or an effect whose order would change prevents fusion.

## Local imports

Write `use traffic_light;` before the first declaration to load
`traffic_light.ecs` beside the importing file. A local module name is a
single identifier. The name `engine` selects the built-in engine. The
compiler resolves imports while loading the entry file.

The entry file comes first. The compiler visits files in discovery order,
reading each file's leading directives from left to right. A canonical path
contributes declarations once, including when a cycle or several imports
reach the same file. Each file must contain complete declarations. All
files share one scope and the usual duplicate declaration rules apply.
An unresolved local import reports `E208` at its name. Source locations
refer to the file containing the declaration.

## Native game engine

`use engine;` brings the built-in engine declarations into file scope. Write it
at most once per file. All imports share the same engine declarations. The engine is part of the native executable and uses the same
entities, queries, commands and publication boundaries as the game.

```ecs
use engine;

camera {
    Transform3d: {position: Vec3 {0, 0, 4}}
    Camera3d: {}
}

screen {
    Window: {title: "Cube Demo"}
    (View, camera)
}

cube : Cube { Color: {255, 115, 64} }
light { Transform3d: {} DirectionalLight: {} }
```

The engine defines vector and rotation math on `Vec3` and `Quat`. Every
operation is an `inline const` function or operator, so it costs plain
arithmetic and works in constants.

| Operation | Result |
| --- | --- |
| `a + b`, `a - b`, `-a` | Component-wise `Vec3` arithmetic. |
| `v * k`, `k * v`, `v / k` | Scale a `Vec3` by an `f32`. |
| `dot(a, b)`, `cross(a, b)` | Dot product (`f32`) and cross product (`Vec3`). |
| `length(v)`, `normalize(v)` | Euclidean length, and the unit vector. A zero vector gives NaN components. |
| `axis_angle(axis, angle)` | The rotation by `angle` radians around a unit `axis`. |
| `q * r` | The rotation `r`, then `q`. |
| `q * v` | `v` rotated by the unit quaternion `q`. |
| `conj(q)` | The inverse of a unit quaternion. |
| `look_along(forward, up)` | The rotation that points local -Z along `forward`. |

### Scene data

```ecs
use engine;

screen : Window {
    size: {960, 540}
    camera : Camera3d { position: {0, 1, 6} look_at: {0, 0, 0} }
}
model : Spatial {
    rotation: {0, 30deg, 0}
    Cube { position: {1, 0, 0} scale: 0.5 color: #ff8040 }
}
```

- `Spatial` exposes the three fields of `Transform3d`. `Mesh3d` extends
  it with `Color` exposed as `color`. All primitive prefabs extend `Mesh3d`.
  A scalar scale supplies all three axes. A positional rotation triple
  calls `rotation_euler`. The `deg` suffix converts a literal to radians
  as an `f32`. A six-digit RGB literal such as `#ff8040` builds a `Color`.
- `Window`, `Camera3d`, `DirectionalLight`, `PointLight`, `SpotLight`, `Water`, `ParticleEmitter` and `Trail` in the base position construct
  entities with the corresponding component and expose its fields.
  Window `size` sets width and height. Direct camera children create a
  full-window `View` each. Cameras, lights, water and trails also have spatial properties.
  The `look_at` property sets the initial local rotation using the local
  position, the supplied target and +Y as up.
- A transform is local to its parent. Rendering combines each parent world
  pose with its child local pose. Scale multiplies component by component.
  Rotation is the parent quaternion times the local quaternion. The child
  offset is scaled, rotated and then translated by the parent. This model
  uses translation, rotation and scale with no shear. A grouping node
  without a transform passes its parent pose through. Detaching a child
  keeps its local values. Queries read and write those local values.

- `Vec3` holds three `f32` coordinates with zero defaults. `Quat` holds
  `x, y, z, w` with the identity as its default. In `Transform3d`, the
  fields are `position`, `rotation` and `scale`. Scale defaults to one
  on every axis. Axes form a right-handed frame with +Y up and cameras
  looking down local -Z.
- `rotation_euler(pitch, yaw, roll)` uses radians and applies roll, pitch,
  then yaw to a vector. `look_at(eye, target, up)` creates an orientation
  facing the target. It returns the identity when the direction or up
  vector cannot define the orientation. Both functions support constant
  evaluation.
- The engine provides `sin_cos(angle)` returning `SinCos(s, c)`,
  `lerp(a, b, t)` returning `a + (b - a) * t`, and `smoothstep(a, b, x)`
  returning `t * t * (3 - 2 * t)` with `t = min(1, max(0, (x - a) / (b - a)))`.
  These constant functions take `f32` or `f64`; `sin_cos` of an `f64`
  returns `SinCos64`. `lerp` also blends `Vec2` and `Vec3` by an `f32`.
- `Vec2(x, y)` is a plane vector with `+`, `-`, scaling, `dot`, `length`,
  `normalize` and `distance`, like `Vec3`. `from_xz(p, y)` returns
  `Vec3 {p.x, y, p.y}` and `to_xz(v)` returns `Vec2 {v.x, v.z}`.
  `heading(d)` is `atan2(d.x, d.y)`, the yaw that turns local +Z toward a
  plane direction. `rotation_y(angle)` is the rotation around +Y.
  `distance(a, b)` is also defined for `Vec3`.
- `time_fraction(period: f64) -> f32` gives the elapsed fraction of a
  positive period in seconds on the simulation timeline. `wrap_angle(angle:
  f32) -> f32` wraps an angle to [−π, π).
- Each primitive prefab adds its mesh tag, `Transform3d` and `Color`.
  In a query, the prefab name selects its mesh tag.

  | Prefab | Mesh tag | Local geometry |
  | --- | --- | --- |
  | `Cube` | `BoxMesh` | Side length 1 |
  | `Cylinder` | `CylinderMesh` | Radius 0.5 and height 1 along Y, with flat caps |
  | `Sphere` | `SphereMesh` | Radius 0.5 |
  | `Torus` | `TorusMesh` | Ring radius 0.375 and tube radius 0.125, with its axis along Y |
  | `Cone` | `ConeMesh` | Base radius 0.5 at Y = -0.5 and tip at Y = 0.5 |
  | `TriangularPrism` | `TriangularPrismMesh` | XZ triangle with vertices (-0.5, -0.5), (0.5, -0.5) and (0, 0.5), extruded from Y = -0.5 to Y = 0.5 |

  Each mesh tag on an entity with `Transform3d` draws its own shape.
  `Transform3d.scale` sets its dimensions from the local geometry.
  Curved surfaces use smooth shading. The engine chooses their tessellation
  from the projected size so the silhouette stays within about half a pixel
  of the finest shape. It can skip a mesh whose projected radius is below
  half a pixel. These choices never change components or query results.
  Shapes are white when `Color` is absent.
  `Color(r, g, b)` holds opaque sRGB bytes, all 255 by default.
### Lighting and bloom

- `DirectionalLight(color, intensity, priority, shadows, ambient, shadow_distance)`
  defaults to white, one, zero, false, 0.25 and 64. It shines down local -Z. A view chooses
  the light with the highest priority on its layers and breaks ties by
  ascending entity handle. The selected light supplies diffuse lighting
  and uniform ambient light scaled by `ambient` in linear RGB. The ambient
  level is independent of intensity and must be between zero and one.
  With an empty selection, ambient light equals the base color.
- `PointLight(color, intensity, range, priority)` defaults to white, one,
  six world units and zero. `SpotLight` adds `outer_angle_degrees`,
  `shadows` and `volumetric`, which default to 60, false and zero. Point lights emit in all
  directions and spots emit toward local -Z. Both use the world position
  and ignore transform scale. Diffuse contribution falls to zero at
  `range` using `(1 - distance² / range²)²` inside the range. Spot
  falloff interpolates between the cosines of the inner and outer
  half-angles. The inner angle is 80% of the outer angle.
- `SpotLight.volumetric` is a finite scattering strength from zero to one.
  Zero disables the beam. A view draws the first four enabled beams in
  local light selection order. Each beam adds light along the camera ray
  inside the finite cone up to the nearest opaque surface. The scattering
  approximation uses the segment midpoint and does not sample shadow maps.
  Surface lighting and shadow selection remain independent.
- `Water` draws a rectangular sheet in local XZ. Its extents are the
  absolute world X and Z scales. Displacement follows world Y.
  `shallow_color`, `deep_color` and `foam_color` default to `#48dad2`,
  `#1588b3` and `#d8fffa`. The finite fields `wave_height`, `wave_length`,
  `wave_speed` and `foam_width` default to 0.04, 2, 1 and 0.08.
  Length is positive. Height and foam width are nonnegative. Distances
  use world units. Speed advances the base phase in radians per simulation
  second. Zero foam width disables contact foam. The renderer estimates
  shallows from visible opaque depth. The same world-space wave field
  drives all views. Projected pixel size filters fine detail. Geometric
  displacement fades smoothly between four and eight wavelengths from
  the eye in the horizontal plane.
- `ParticleEmitter` draws a plume of camera-facing soft particles.
  The source follows the current world position. Absolute world Y scale
  multiplies all distances. Rotation does not change the world axes.
  `color` defaults to white. `lifetime` defaults to 4 seconds and must be
  positive. World velocities `drift_x`, `rise`, `drift_z` default to 0, 0.6,
  0 units per second. Horizontal `spread` defaults to 0.25. Initial and
  final diameters `size` and `end_size` default to 0.16 and 1. Spread and
  diameters are nonnegative. Peak `opacity` defaults to 0.45 in [0, 1].
  `duty` in [0, 1] controls emission at birth. Zero disables emission,
  one (default) is continuous and intermediate values give intermittent
  bursts. Lower values shorten bursts. Existing puffs fade during pauses.
  All numeric fields must be finite. Age depends on simulation time and
  entity identity. Current parameters apply to the entire plume. Particles
  fade in and out, respect opaque depth and render layers, and cast no
  shadows. Views may reduce density or omit subpixel particles.
- `Trail` follows the world position of its entity. It defaults to white
  `color`, 2 seconds of `lifetime`, 0.12 world units of `spacing`, and
  widths from `width` 0.1 to `end_width` 0.7. These values must be finite.
  Lifetime and spacing are positive and widths are nonnegative.
  Sampling retains up to 32 distance-spaced points per entity. A jump
  of 32 spacings or more resets the history. Points fade with age and
  expire in simulation time. A plain ribbon faces the camera. Setting
  `foam` to true spreads the ribbon horizontally and adds speed-dependent
  froth. A nearby matching sheet supplies wave displacement.
- Surfaces use `RenderLayers` and the opaque depth of each view. They
  do not write opaque depth or cast shadows. Sheets draw in ascending
  order of world center height, followed by trails. Intersecting sheets
  do not perform per-pixel sorting.

- `RenderLayers(mask: u64 = 1)` controls matching between a view and an
  object or light. A local light and a mesh must share a layer in the view.
  The renderer retains up to 256 local lights per view and up to eight
  per 32 × 32 physical-pixel tile. It orders candidates by descending
  priority, then by maximum linear light color channel times the smaller
  of one and squared range divided by squared camera distance. Stored
  entities break ties by ascending handle and precede compact copies,
  which break ties by template leaf and then by loop index.
- A view can draw shadows from the selected directional light and at most
  two shadow-enabled spots, in local light selection order. The sun
  draws shadows up to `shadow_distance` world units from the camera,
  clipped to the far distance. Two cascades end at one quarter of this
  range and at its full length. Both use the distance to the camera, so
  turning it keeps the same surfaces in range. A shorter range gives
  sharper shadows. They fade across its last 10%. A shadow
  caster shares a layer with the light and view, and may be outside the
  view. The `NoShadowCast` tag lets a mesh receive shadows while excluding
  it from all maps.
- `Bloom(color, intensity)` defaults to white and one. Put it on the same
  entity as a mesh tag to give its visible surface a halo of the specified
  color. The mesh color sets the core, which retains at least its base
  brightness multiplied by intensity clamped to one. Intensity zero
  disables the effect. The halo is filtered within each view after depth
  testing. Use a local light with bloom to illuminate surrounding objects.

```ecs
use engine;

lamp : Spatial {
    Sphere {
        position: {0, 3, 0}
        color: #ffffff
        Bloom: {color: #79ffe8, intensity: 1.5}
    }
    SpotLight {
        position: {0, 2.7, 0}
        rotation: {-90deg, 0, 0}
        color: #79ffe8
        range: 7
    }
}
```

### Windows and views

- `Window(title, width, height, clear, close_on_request)` defaults to a
  resizable window titled `RECS` at 960 × 540 logical units, RGB
  `{18, 22, 32}`, and automatic closing enabled. Width and height must be
  positive and fit in `i32`. The host applies title and size changes at
  window synchronization. A title must contain no null bytes.
- `Camera3d(fov_y_degrees, near, far)` defaults to 60°, 0.1 and 1000.
  The vertical field of view is between zero and 180 degrees, and the
  clip distances satisfy `0 < near < far`. Projection uses the physical
  pixel dimensions of its view and ignores camera scale.
- `View(x, y, width, height, order, layers, enabled)` relates a window to a
  camera. Defaults are the full window, order zero, layer mask one and
  enabled. The rectangle must fit in the normalized window with origin
  at the top left. The host rounds its bounds down to pixel coordinates
  and skips empty pixel rectangles. A higher order draws later, with an
  independent depth test and the window background in its rectangle.
  Equal orders draw by ascending camera handle.
- One camera may serve several windows. A window may have several views
  with distinct camera targets. Removing a required component keeps a
  view dormant until the component returns. Removing an endpoint entity
  removes its relation pairs through the ordinary ECS despawn rule.
- The engine validates active render parameters and reports invalid data
  as a native engine error. Mesh positions and scales must be finite.
  A mesh with a zero scale axis draws nothing. Rendered rotations must be
  finite nonzero quaternions. Light intensity must be finite and
  nonnegative. A `shadow_distance` must be finite and positive. A local light needs a finite position and a finite positive
  range. A spot angle is strictly between zero and 180 degrees. Bloom
  intensity must be between zero and sixteen, inclusive.

### Field animation

With `use engine;` or `use ui;`, a tween targets a component or a nested
field through an entity handle. The compiler checks the destination type
and resolves the field path. The destination can be a user-defined component.

```ecs
use engine;

struct Shield(strength: f32 = 1)
door : Cube { Shield }

animation DoorOpen {
    wait 80ms
    parallel {
        tween Transform3d.position.y to 4 over 300ms ease EaseOut
        tween Transform3d.rotation to rotation_y(90deg) over 300ms ease EaseInOut
    }
    keyframes Transform3d.scale {
        0ms: Vec3 {1, 1, 1},
        80ms: Vec3 {1.1, 1.1, 1.1} ease cubic(0.1, 0.9),
        180ms: Vec3 {1, 1, 1}
    }
}

system Open in Startup {
    play(door, DoorOpen);
    tween(door[Shield].strength, to: 0, over: 2s, ease: Bounce);
    tween(door[Color], to: #ff8040, over: 250ms, delay: 50ms, repeat: 2, ping_pong: true);
}
```

- A direct tween requires `to` and `over`. Its duration and optional `delay`
  are duration expressions. The default delay is zero. A zero duration sets
  the final value at the first eligible sample.
- `play(entity, Clip)` evaluates the entity once and queues the clip's tracks.
  Clip times are duration literals. Steps run in order. A `parallel` group
  ends with its longest branch. Nest a `sequence` to chain steps in a branch.
  `wait` advances the timeline. Key times increase relative to the start of
  their block. An ease on a key applies to the interval leading to it.
- A segment can end with `repeat 3 ping_pong`. The positive integer count
  gives the total number of cycles, defaulting to one. Each ping-pong cycle
  includes a return leg of the same duration. Direct tweens use named
  options as in the example. Elapsed simulation time determines the cycle
  and leg, including when a frame spans several cycles.
- Easing defaults to `Linear`. `EaseIn`, `EaseOut` and `EaseInOut` use quadratic
  curves. `Elastic` can overshoot, `Bounce` rebounds, and `Step` holds the start
  until the end. `cubic(a, b)` is a scalar cubic Bézier with control values
  0, a, b and 1. Its numeric control points are compiled to coefficients.
- Numeric scalars and vectors interpolate componentwise. Integer and duration
  results round to nearest with ties away from zero and saturate at the type
  limits. Unit quaternions take the shortest arc. `Color` and `UiPaint`
  interpolate sRGB channels in linear light and alpha linearly. `UiLength`
  interpolates matching units. A unit change takes effect at the endpoint.
  For example, `tween(panel[UiSize].width, to: 200, over: 150ms);` targets pixels.
- Other values, including strings, enums, arrays and user records, switch
  at completion. To interpolate a custom value, provide a `const fn` taking
  two values of the field type and the eased `f32` progress, returning a value
  of that type. Use `using: mix` on a direct tween or `using mix` on a clip
  segment. All uses of a field path share one interpolator.
- The engine evaluates destinations when requested and captures the starting
  value when the segment first runs. A new request replaces active and queued
  segments on overlapping paths of that entity, including ancestors and
  descendants. Sibling fields run independently. Within a clip, intervals on
  a single path must be disjoint. A clip cannot mix a path with its descendant.
- The animation phase samples once per frame after `Update` and before UI
  collection and rendering. Writes follow normal change tracking and binding
  rules. Computed engine snapshots are read-only. For a bound UI property,
  animate its source. Removing the component or despawning the entity cancels
  its tracks. A missing target at sampling cancels its queue. Migration that
  retains the component preserves playback.

The compiler shares typed sampling loops by destination path and computes
fixed start times during elaboration. Each loop visits active entries and
wakes due heads from a deadline heap. Future segments stay queued behind
their predecessor. The compiler omits the animation phase and its runtime
when there are no tween targets.

### Retained window UI

`use ui;` imports the engine and the [UI declarations](../src/syntax/ui.ecs).
An explicit `use engine;` is also allowed. A UI needs no camera or application
system. A program that only imports the engine does not initialize the UI.
The native build uses SDL3 GPU, PangoCairo for reachable text, Cairo for
reachable icons and GdkPixbuf for reachable images. See the
[inventory dashboard](../examples/ui/01-dashboard/example.ecs).

```ecs
use ui;

app : Window {
    size: {500, 300}
    screen : Root {
        Row {
            padding: {0, 20} gap: 12
            Node { width: 160 shrink: 0 }
            content : Panel { grow: 1 basis: 0 }
        }
    }
}
```

- A `Root` is a direct child of a window and fills its logical viewport
  with the theme canvas. Set `background: #00000000` on a root drawn over
  a 3D view. `Node`, `Column`, `Row` and `Stack` are transparent
  containers. `Panel` is a decorated column with a trailing `actions`
  slot. `Text`, `Heading`, `Image` and `Icon` are leaves. A missing link to
  the window makes the subtree inactive. Initial children follow expanded
  source order. New and reparented children append at publication.
  `reorder(child, index)` moves the existing handle to a zero-based sibling
  position, clamped to the end. `despawn_tree(root)` queues the published
  descendants before their parent. Ordinary despawn still detaches children.
- `expose optional Component.field as alias` and
  `expose optional Component as alias` add no component by themselves.
  Assigning a property materializes its record, applying inherited values
  and field defaults. Missing required fields and overlapping assignments
  are errors. An explicitly transparent fill still matches `UiBackground`.
- `UiLength` accepts a numeric pixel count, an adjacent percentage suffix
  such as `50%`, or `percent(points)`. Binary `%` remains remainder.
  `Auto` selects intrinsic sizing or an unspecified offset. `None` removes
  a maximum or aspect ratio. Engine `Color` remains RGB. In a `UiPaint`
  context RGB implies alpha 255 and `#RRGGBBAA` supplies alpha last.
  Enum properties accept an unqualified variant of the expected UI type.
- Sizes constrain the border box. Margins are outside it. One edge value
  applies everywhere, two mean vertical and horizontal, four run clockwise
  from the top. Corner radii run clockwise from the top left. Gaps are
  uniform or `{row, column}`. A border is `{widths, paint}`, a shadow is
  `{x, y, blur, paint}`. Padding and borders cannot produce negative content
  sizes. Minimums take precedence over maximums. Negative margins and offsets
  are allowed. Nonnegative inputs clamp at runtime and opacity clamps to 0–1.
- The [box and layout rules](../rfc-ui.md#5-values-and-box-model) apply to
  flow, wrapping, baseline alignment, flexible sizing, stacking and absolute
  children. Percentages on indefinite axes measure as automatic. Hidden
  subtrees keep layout. Collapsed children contribute no size or gap.
  Overflow clips at the rounded inner border. Scrolling controls are separate.
- `UiFont` and `UiForeground` inherit down the tree. Text defaults to 16
  logical pixels, normal weight and word wrapping. `family`, `language`
  and `text_direction` select the shaping context. The same shaped advances
  and baseline drive measurement and glyph placement. Image `source` paths
  resolve from the entry file directory. `fit` accepts `Contain`, `Cover`,
  `Fill` and `Native`. Missing images contribute zero intrinsic size.
- `Icon` draws a built-in Lucide symbol selected by `name: IconName`. Its
  `size` sets its intrinsic square in logical pixels. The built-in themes
  default to 20.
  The symbol is centered and scaled to fit the content box and uses the
  inherited foreground color. `IconName.None` leaves the square empty.
  Generated native code retains the referenced paths, or the full catalog
  when a numeric cast can select a name. The renderer caches masks in the
  shared atlas by icon name and physical size.
- A `Button` or `Checkbox` with children lays them out as its visible
  content using the usual flow rules. The `label` still supplies the fallback
  accessible name. An icon-only button should supply an `accessible_name`.
- After publication the engine computes local `UiLayout` border and content
  rectangles, baseline and content extent, and a `UiClip.chain` reference
  (zero for no inherited clip). Queries read the last completed layout.
  Applications cannot write these results. UI draws after all camera views,
  ordered by increasing `z_index` then sibling order. Each subtree composites
  as a group. DPI conversion and shared-edge snapping happen at paint time.

### Slots, bindings and controls

The [settings panel](../examples/ui/02-settings/example.ecs) uses the same
section prefab twice. A prefab may put `slot children` anywhere in its tree
to place unqualified children and `slot actions` to place the contents of
an `actions { ... }` group. Slot names are inherited and unique across the
prefab hierarchy. A group introduces no entity. Empty slots insert nothing.
Supplied children resolve arguments in the caller's scope and take their
paths from the physical insertion parent. Without slots, children append.

```ecs
use ui;

mut health: u32 = 75;
prefab Section : Column {
    Column { slot children }
    footer : Row { slot actions }
}
app : Window {
    screen : Root {
        stats : Section {
            Text { value: bind "{health} / 100" }
            actions { reset : Button { label: "Reset" } }
        }
    }
}
on Activate(action) {
    if action.target == app.screen.stats.footer.reset { health = 100; }
}
```

- `bind expression` on an exposed property creates a typed projection and a
  change-triggered update for its owner. The expression follows the purity,
  optional access, dependency and equality rules of `derive`. Use a pure
  helper with `if let` and a typed fallback for a source that can disappear.
  The first update precedes layout. A binding lives with its owner.
- A local initializer supersedes an inherited binding to the same field.
  Writes to other fields remain legal. A write or structural command that
  conflicts with an owned destination is an error. Dynamic alias checks run
  at the access. Bindings cannot form cycles or consume `UiLayout` or
  `UiClip`. Application systems can read the previously committed geometry.
- The host publishes routed input before application updates. After
  `Update`, `UiCollectionInputs` applies bound list configuration and
  `UiCollections` reconciles query children. Then `UiBindings` samples
  the published world including newly created rows. Each changed
  result updates its destination once. Later invalidations wait for the next
  pass. Normal event batches and phase deadlines still apply. The engine
  resolves presentation states, lays out the tree and presents each window.
- A root uses `UiDark` by default. Set `theme: UiLight`, `theme: bind
  appearance`, or a custom `UiTheme` on a root or a nested node. The
  nearest scope supplies the palette, typography, metrics and recipes.
  `ui_theme(palette, typography, metrics)` builds recipes from typed
  tokens. A custom theme may update the result's recipe fields before
  publishing it. Both built-in themes use the same typography and metrics.
- Recipes supply effective properties. Theme defaults for fills, borders,
  corners, shadows and control or panel spacing need no authored style
  components. Explicit properties retain their component membership and
  take precedence over recipe bases. Explicit inherited text properties
  remain inherited across theme scopes. `Heading.level` accepts `Title`
  or `Section`. Text uses `Default` or `Muted` tone. Buttons accept
  `Secondary`, `Primary`, `Quiet` and `Danger` variants. Controls with
  a `density` property accept `Regular` and `Compact`.
- Visual states resolve per paint field, in order from checked or selected
  through invalid, hover, focus visible, pressed and disabled. A local
  state declaration can override `background`, `color`, `opacity`,
  `outline` or `shadow` without replacing the other fields. Disabled
  controls cannot hover, press or take focus. Focus outlines consume no
  space.
- A `Field` contains one control. Its bound or static `label`,
  `description` and `error` appear inline and describe the control to
  assistive input. An explicit `accessible_name` replaces its accessible
  label. A nonempty error sets invalid state. `Badge` has `Neutral`,
  `Success`, `Warning` and `Danger` tones. `Progress` displays a
  fraction clamped to its range. `Separator` is decorative.
- `hit` accepts `Auto`, `SelfOnly`, `Children`, `None` and `Both`. Decorative
  nodes pass through by default. Pointer coordinates are logical pixels.
  Hit testing uses the previous layout, stacking order and ancestor clips.
  Capture keeps a slider dragging beyond its bounds. Escape, removal,
  disability and window focus loss cancel the press.
- An application can define `fn route_ui(record: &UiDispatch) -> UiResponse`.
  It runs synchronously on the snapshotted path in `Capture`, `Target` and
  `Bubble` order. The record carries the target, current node, local point,
  input kind, device, code, delta and text. Return `stop_propagation` to skip
  remaining nodes or `prevent_default` to suppress the action. An ordinary
  buffered handler cannot change that decision.
- `on HoverEnter { ... }` and `on HoverLeave { ... }` run when the first
  pointer enters and the last pointer leaves a hit target. The visual
  `hover { ... }` block works independently. Use `on Activate { ... }`
  for a button across input devices or `on Click(click) { ... }` for
  pointer-specific data.
- A matching pointer release sends `Click(target, position, button)`.
  `Button` emits `Activate(target)`. `Checkbox` proposes a new `checked`
  state in `ToggleRequested(target, checked)`. `Slider` sends
  `SliderRequested(target, value)` using `min`, `max` and `step`. The
  application commits controlled values in ordinary handlers.
- `Switch` presents a checkbox as a track with a thumb on the right of its
  label. It shares `checked`, `ToggleRequested` and checkbox accessibility.
  `Checkbox` defaults to `UiCheckStyle.Box`. A custom prefab can set
  `check_style: UiCheckStyle.Switch`, reserve at least 48 logical pixels of
  right padding and set `accent` for the checked track.
- Tab and Shift+Tab traverse enabled controls. Arrow keys and the controller
  D-pad use `focus_left`, `focus_right`, `focus_up` and `focus_down` links,
  then nearest centers. Left and right adjust a focused slider. Space,
  Enter and the controller's south button activate on release. A
  `modal: true` subtree scopes input and restores previous focus on close.
- `accessible_name` overrides the control label. On Linux, native programs
  with controls use the `atk` and `atk-bridge-2.0` development packages.
  The AT-SPI tree exposes roles, state, values, bounds and actions in logical
  order. Assistive actions go through the control's ordinary event path.

### Scrolling and query children

A `Scroll` has one content child. It clips its viewport, measures content
without a limit along enabled axes and clamps effective offsets to the
content bounds. Vertical scrolling is enabled by default. Use `horizontal`,
`vertical`, `offset_x` and `offset_y` to configure the axes and requested
logical coordinates. Wheel input passes the unused delta to enclosing
scroll containers. Moving focus can reveal a control.

```ecs
struct Item(name: string, count: u32)
tag InInventory()
query Inventory(id: entity, item: Item, InInventory)
prefab InventoryTable : Column {
    Table {
        height: 320
        row_height: 40
        for id, item in Inventory order by item.name {
            TableRow {
                Text { value: bind item.name grow: 1 }
                Text { value: bind "{item.count}" }
            }
        }
    }
}
```

- A named query in a static UI container creates a persistent group at
  the loop's sibling position. Each iteration has one root and local
  names. Bind the source entity first. Read component data through
  `bind` or a handler. The compiler reacquires the source for each read.
  Each generated node carries a read-only `UiRowSource` with `source`
  and `target`. With no target both fields identify the source.
- The key includes the entity generation. For a relation with several
  targets use `for id, item, target in Items key (id, target)`. Multiple
  independent target dimensions, ambiguous keys, duplicate live keys
  and a template that directly populates its own query are errors.
- The default order compares index then generation for each handle.
  `order by` accepts a string or a numeric component field. It compares
  UTF-8 bytes or values converted to `f64`, breaking ties by key.
  A live key keeps its row across moves and archetype changes. Removing
  a key releases the owned subtree. Store durable state on the source.
- `VirtualList` requires one query group, a definite viewport height and
  a positive literal `row_height` including spacing. Use internal padding
  for spacing. `overscan` defaults to two rows on each side. `Table` uses
  three and defaults to the theme's control height. `filter` matches a case-sensitive substring of
  a string sort key. `descending` reverses value order.
- At offset `y`, viewport height `h`, extent `r` and overscan `k`, realize
  `[floor(y/r) - k, ceil((y+h)/r) + k)` intersected with the source range.
  A zero-height viewport has no ordinary rows. Focus or capture can pin a
  row. Inserting above the viewport preserves the first visible key and
  its intra-row offset. Arrow, Page Up, Page Down, Home and End navigate
  rows. Linux exposes list size, item position and a zero-based seek value.

### Editing and overlays

- `TextInput` edits one line. Bind `value` to the model and accept changes
  with `on EditRequested(action) { draft = copy(action.value); }`.
  Composition is transient until commit. Selection and deletion use Pango
  cursor boundaries. Shift extends the selection. Control or Command
  supports select all, cut, copy, paste, undo and redo.
- Overlays paint outside ancestor clips and retain their logical parent
  for routing and theming. A modal scopes focus. A tooltip ignores hits.
- A completed drag emits `Dropped(target, destination)` on its origin.
  The [inventory editor](../examples/ui/03-editor/example.ecs) transfers
  stock between the two source entities.
- F12 logs the picked node and ancestors, source locations, constraints,
  geometry, effective paint and invalidation information.

`Select` owns its open popup and takes a controlled `selected` key. Each
`Option` has a unique `u32` key and a label. The compiler rejects duplicate
literal keys. Dynamic keys are checked when the options or their keys change.
Arrow keys, Home and End focus enabled options. Activation sends
`OptionRequested(target, key)`. The popup
opens above the trigger when there is more room there and it cannot fit
below. It scrolls when the available height is smaller than the options.
Escape and outside clicks dismiss the popup. Tab and Shift+Tab dismiss it
and continue focus traversal from the trigger. Place a `Menu` with `MenuItem`
children under its trigger button. Menu items use `Activate`. Place a
`Tooltip` under a trigger to show its text after 500 ms of hover or focus.

`Modal.open` controls visibility. A modal has a title, a content slot and
an actions slot. Escape sends `DismissRequested(target)`. Closing it
restores the previous eligible focus. `Tabs` takes a zero-based controlled
`selected` index and sends `TabRequested(target, index)`. A `Tab` owns
its label and mounted content. Arrow keys, Home and End move among tab
headers. Activation requests selection. Inactive content is collapsed.

`SplitPane` takes `first` and `second` slots, optional minima, an axis and
an initial fraction. The divider takes eight logical pixels. Dragging starts
with a press on the divider and preserves the grab position. The divider
moves by eight pixels with each corresponding arrow key. When the minima do not
fit, the panes share the available extent proportionally. `TreeItem`
owns its expanded state. A `TreeView` takes a selected entity and emits
`TreeSelectionRequested(target, item)`. Left and Right navigate and
collapse or expand. Up and Down move among visible items.

`Table` places its header outside a fixed-height virtual viewport. Its
body is a single query group with a unique source entity per `TableRow`.
The default row height comes from the theme's control height. An explicit
positive `row_height` sets a fixed extent. The controlled selection uses the
source handle. Row activation sends `SelectionRequested(target, source)`.
Nested controls keep their own activation. Sorting and filtering are
authored inputs.

### Input and host boundaries

- `WindowInput` provides `focused`, `x`, `y`, `dx` and `dy` per window.
  Coordinates are logical client units. `WindowSize` provides `width`,
  `height`, `pixel_width` and `pixel_height`. These components are
  read-only in the world. The engine maintains observed snapshots.
- `key_down`, `key_pressed` and `key_released` take a physical key code
  such as `Key.Up` or `Key.Escape`. Pass a window first to read that
  window, as in `key_down(screen, Key.Up)`. With one argument, as in
  `key_down(Key.Up)`, the call reads the primary window.
- The primary window is the earliest opened window that is still open.
  Windows opened in the same synchronization follow the window query's
  traversal order. The next open window becomes primary when the host
  synchronizes the removal of the primary window.
- `mouse_down`, `mouse_pressed` and `mouse_released` take a window
  entity and a button code such as `MouseButton.Left`.
  Key and button reads return false when the selected window is absent.
  A press and a release during one host tick can both be true.
  Repeated key-down events do not produce new press edges.
- Poll the host and publish input before the tick's systems. The same
  edges and motion are visible in every periodic step of that host tick.
  Losing keyboard focus releases the window's held keys and buttons.
  `window_input(window)` and `window_size(window)` return snapshot values,
  with zeroed values for absent windows. Derivations can read the
  components to subscribe to changes.
- Synchronize native windows after `Startup` and after the tick's
  publications. Executables that can open a native window default to a
  4 ms tick period. `--tick-period` overrides this default in both real
  and virtual runs. The engine submits the resulting scene when a
  swapchain image is available, at most once per window per tick.
  Presentation is synchronized to the display. Uncovered pixels show the
  window background. Minimized windows skip presentation.
- A close request emits `WindowCloseRequested(window)` before the tick's
  scheduled work. At the end of the tick, the engine removes `Window`
  from the requesting entity if `close_on_request` still holds. A request
  can be handled in `Update` to change this flag. The last window closes
  the application normally unless a live entity has `KeepAlive`. The
  rule starts after the program has opened its first window. Several
  requests for the same window in a tick produce one event.
- A finite `--ticks` run uses virtual windows, requested sizes and neutral
  input. It initializes no display or GPU. On Linux, building an
  executable with native windows requires development files for SDL3
  3.2 or newer. Real presentation uses SDL GPU with Vulkan.


## Compilation

```text
RECS source → typed IR → ECS analysis and lowering → native code
```

### Closed-world compilation

The executable's set of component, tag and relation types is fixed at compilation. The compiler resolves their identities, sizes, alignments, field offsets and value operations for the selected target and storage layout. Generated code uses typed loads and stores, constants and calls to known routines. An internal type ID is emitted only where a lookup or dispatch needs it. Initialization and execution require no component registration or runtime type registry. Internal IDs and layouts are specific to the executable.

| Operation | Generated work | Runtime facts when needed |
| --- | --- | --- |
| `entity[Health]` | A typed alias into the resolved column and row. | Handle liveness and location, column presence and any alias check that depends on runtime identities. |
| `hp.value = value` | A typed store through the existing alias. Emit only the change tracking required by observers. Bind value cleanup to the field type. | The new value and any affected rows or dynamic subscriptions. A tracked write still counts when the value stays equal. |
| `spawn` | A known component insertion path, typed entries and a compiled template when a prefab is named. | A reserved handle, entry values, relation targets and table capacity. |
| `add` and `remove` | Typed insertion, replacement or removal. Emit only the copy, move, drop and notification work required by the affected types and observers. | Handle liveness and composition at publication, unless proven after accounting for earlier commands. Replacement writes in place. An absent removal stops after the required checks. |
| `despawn` | Use the cleanup plan for the entity's actual table and the compiled relation operations. | Handle liveness, the current row and the relations attached to the entity. |
| State transitions | Compile the hook lists and their ranks per machine and variant. | The active and requested variants, any conflicts and the number of waves. Execute the selected exit and entry lists at their defined stages. |

Pair operations bind the relation type and its constraints at compilation. Target identity, liveness and the graph check for an `acyclic` addition can depend on the current world. Runtime checks for presence, arithmetic or aliases are emitted where proof leaves an obligation. For example, `hp.value -= min(hp.value, hit.damage)` needs no underflow check because the minimum cannot exceed the value being reduced.

Omit initialization, buffers and execution code for services that whole-program effects prove unused. For example, a program that never emits an event needs no event routing or queues. Preserve argument effects and errors when removing emission of an event with no consumer.

### Tables and hot loops

Entity compositions can change during execution. A table describes a composition and its column locations. Compile known layouts and transitions ahead of time and allocate their storage as needed. For a newly encountered composition, bind its column locations and query matches once. Use compiled column construction code with fixed layouts and operations for the types present. Prepare any still-unknown migration plan once for the relevant transition and reuse it. Plans describe only the columns and value operations needed by the table or transition. A repeated migration reuses the bound plan without rediscovering type properties or comparing signatures. Relation targets are indexed world data outside table signatures.

`Movable` binds its `Position` and `Velocity` columns before the row loop. Optional column presence and other table-invariant filters are resolved at the same boundary. The loop walks contiguous slices with no per-row column lookup or allocation for traversal. Where composition is proven, the executable can address the column directly. A dynamic handle can require its table's column map. That map answers where the component is stored in the current table.

Bound the number of generated variants. Share typed kernels that accept bound columns when cloning a loop would cost more in code size or compilation time. RECS can split fields when access patterns benefit and preserve full-value and migration semantics. Use proved alignment, alias and range facts during native code generation. Apply fusion, SIMD and parallel execution when they preserve effects, errors and numerical rules. Small batches use a local path when worker dispatch would cost more.

The native backend may split a fixed table into contiguous row ranges for
a single scan or two fused scans with independent, infallible row bodies.
Within each row the original system order holds. All ranges finish before
the next scheduled work. The runtime shares a worker pool across eligible
scans. Scans with shared writes, observable ordering or early exits stay
sequential.

For a compact mutable group, derive initial handles and internal relation
targets from the group's slot range and template offsets. An intact slot
requires no location entry. When an entity moves or is destroyed, record
its exceptional location or generation at publication. Resolve commands
against the state produced by preceding commands. Reuse prepared transition
plans and preserve ownership, hooks, and notifications.

Bind query columns and block representations before passing slices to typed
kernels. A read can use a constant, evaluate a proved expression, or read
a materialized column. Allocate sparse pages only for the columns touched
by mutation. Bind dense writable scans to contiguous columns. Keep location
and generation exceptions separate from component data and use them to
split scans into runs. Compute handles only when the query needs them.

## Guarantees

```ecs
system A after B {}
system B after A {}
// Erreur : ordre cyclique.

query Impossible(Position, !Position)
// Erreur : requête impossible.
```

- Programs may omit ordering constraints between work items that access the same data. The result can vary with the chosen schedule. Borrow validity and publication rules apply in every schedule.
- Static checks when possible, dynamic checks otherwise.
- Valid component borrows, with no implicit copy and no access to a stale entity.
- Derivation cycles and reactive feedback are rejected.
- Reactions and handlers do not go back within a pass; an event chain that continues therefore waits for a later pass. Only transition waves are capped per publication: there is no counter per event, reactive row, derivation or hook.
- The wave counter restarts at zero for each publication, including the one for initial hooks and those of `Startup` / `Shutdown`. Initial entries count as a first wave. A wave covers all its machines and all its hooks; a request without a change does not create a wave. The limit is checked before the exits of the excess wave. It bounds transitions, not the total time of a tick or the loops written by the programmer.
- Stabilizing a publication finishes transition waves and derivations; it replays no system or handler. Those follow their fixed slots, phases and cadences. Deferred work keeps its batch or its invalidation for the next compatible pass.
- The traversal order of entities or pairs is free, including with a virtual clock. If the result depends on this order, it can vary with storage or optimizations. A parallel reduction requires the same result for all permutations.
- Between ordered producers, events follow publications. Within each batch, they follow the emission order of the chosen traversal. For example, changing the order of a query that emits one `Hit` per row can change the order of impacts.
- Any runtime error stops the program with a diagnostic; writes performed and effects already published are not undone.

At startup: initial world → derivations → entry hooks → `Startup`. Initial reactions wait for their first slot in their phase; those of `Startup` run during `Startup`. Ticks then go through `Update` and the custom phases; a normal stop runs `Shutdown`.

## Goal

Describe the behavior of the world; the compiler chooses storage and execution without changing these rules.
