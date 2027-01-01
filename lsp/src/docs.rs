//! Short reference texts for keywords and built-ins, condensed from the RFC. The
//! declarations of the engine are documented by the comments of their `.ecs` files.

use crate::index::doc_before;
use crate::model::Builtin;
use recs::syntax::LIBRARY_SOURCE;
use std::collections::HashMap;
use std::sync::OnceLock;

/// The curves after `ease` in a track. Their names stay free elsewhere.
pub fn curve(word: &str) -> Option<&'static str> {
    Some(match word {
        "ease" => "The curve that leads to this key: `ease Out`. Linear when absent.",
        "Linear" => "Constant speed.",
        "In" => "Quadratic acceleration from rest.",
        "Out" => "Quadratic deceleration to rest.",
        "InOut" => "Quadratic acceleration, then deceleration.",
        "Smooth" => "The curve of `smoothstep`: a slow start and a slow end.",
        "Bounce" => "Rebounds at the end, lower each time.",
        "Elastic" => "A spring that goes past the end and comes back.",
        "Step" => "Holds the value, then jumps at the end.",
        _ => return None,
    })
}

pub fn keyword(word: &str) -> Option<&'static str> {
    Some(match word {
        "struct" => {
            "Declares a component with typed fields: `struct Health(value: u32 = 100)`.\n\nFields may declare defaults. Initializers are positional or named, never mixed."
        }
        "tag" => {
            "Declares a component without data: `tag Enemy()`.\n\nTags filter queries and can be added or removed like components."
        }
        "relation" => {
            "Declares a relation between entities: `relation ChildOf()`.\n\nA pair `(Relation, target)` is unique per source. `exclusive` allows one target per source; `acyclic` rejects cycles. Relations may carry data: `relation Damages(amount: u32)`."
        }
        "exclusive" => {
            "Relation modifier: one target per source. Adding a new pair replaces the previous one."
        }
        "acyclic" => {
            "Relation modifier: an addition that creates a cycle, including a self loop, is rejected before it applies."
        }
        "event" => {
            "Declares an event: `event Hit(target: entity, damage: u32)`.\n\n`emit` buffers it; each producing publication forms a batch, and `on` runs once per event of the batch."
        }
        "const" => {
            "Declares a compile-time constant: `const DELTA: f32 = 0.016;`.\n\nA `const fn` can run during compilation. A `const` prefab parameter needs a compile-time argument."
        }
        "inline" => {
            "Requires native inlining of a function, including in an unoptimized build. The function must be outside recursive call groups."
        }
        "mut" => {
            "`mut` declares a mutable global or local: `mut score: u32 = 0;`.\n\nIn a parameter type, `&mut T` borrows exclusively for writing."
        }
        "let" => {
            "Declares an immutable local: `let name[: Type] = value;`.\n\n`if let alias = entity[Component] { ... }` borrows an optional component, pair or binding."
        }
        "prefab" => {
            "Declares an entity template: `prefab Monster : Base { Health: {100} }`.\n\nSingle inheritance; instances override inherited values. `spawn Monster { ... }` creates an instance."
        }
        "mesh" => {
            "Declares a shape made of parts: `mesh Lamp(const arms: u32 = 3) { Cylinder { ... } }`.\n\nThe compiler builds it once with its levels of detail. Place it, spawn it or use it as a prefab base like `Cube`. Inspect it with `recs mesh`."
        }
        "surface" => {
            "Declares what a material looks like: `surface Rock(tint: Color = #808080) { return Material { color: tint * (1 + 0.3 * fbm(p, 2)), bump: 0.1 * fbm(p, 1) }; }`.\n\nThe body runs on the GPU for every visible point `p`. `Rock` is a component of any shape and a property of the parts of a mesh. `shade(Rock {}, p)` reuses it in another surface."
        }
        "fn" => {
            "Declares a function: `fn name(a: T, b: &T, c: &mut T) -> R { ... }`.\n\n`T` passes a value, `&T` a read borrow, `&mut T` an exclusive borrow. Result and effects are inferred; recursive functions annotate their result."
        }
        "query" => {
            "Declares a named query: `query Movable(pos: Position, vel: Velocity, !Frozen)`.\n\n`!` excludes, `?` makes optional, `changed` keeps changed rows. Loop with `for pos, vel in Movable { ... }`."
        }
        "resource" => {
            "Declares what exists once.\n\n`resource Match(score: u32 = 0, lives: u32 = 3)`: read and write `Match.score`; `Match.reset();` gives every field its first value.\n\nA field of an `enum` without fields is a state once it has a transition or a hook: `resource Match(round: Round = Menu)`, `transition Match.round -> Playing;`, `on enter Match.round.Playing { ... }`."
        }
        "track" => {
            "Declares a value that follows time: `track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth }`.\n\nIt needs `use std;`. `Lift(t)` takes seconds as an `f32`, or a `duration`. The value holds before the first key and after the last one."
        }
        "private" => {
            "Keeps a declaration in its file: `private fn step() { ... }`. Another file cannot name it, and can use the same name for something else."
        }
        "from" => {
            "`for need: (Needs, as kind) from recipe { ... }` follows only the pairs of one source."
        }
        "enum" => {
            "Declares one value among several: `enum Kind { Coal, Iron }`.\n\nA variant can have fields: `enum Trip { Home, Waiting(till: entity, ticket: i32) }`. As a component, read it with `match trip { Waiting(w) => ... }` or `if let w = id[Trip.Waiting]`, change it with `transition id[Trip] -> Home;`, react with `on enter Trip.Home(id)` and `on exit Trip.Waiting(id, w)`. `trip.age` is the time in the variant."
        }
        "phase" => {
            "Declares a phase: `phase Physics every 16ms after Update`.\n\nStandard phases run `Startup` → `Update` → `Shutdown`. A periodic phase repeats its whole graph at each deadline."
        }
        "system" => {
            "Declares a system: `system Name [in Phase] [for (...)] [every D] [when C] [before|after X] { ... }`.\n\nBy default a system runs once per pass of `Update`. Clauses appear in this order."
        }
        "on" => {
            "Declares an event handler or a state hook.\n\n`on Hit(hit) [as Name] [in Phase] [when C] { ... }` runs once per event.\n`on enter Match.round.Menu { ... }` and `on exit Match.round.Menu { ... }` run on transitions."
        }
        "enter" => {
            "`on enter Match.round.Playing { ... }` runs when the variant becomes active, including the first one at startup.\n\n`on enter Trip.Home(id)` does it for an entity, `on enter Slowed(id)` when an entity gets a component, `on enter Movers(id)` when it enters a query."
        }
        "exit" => {
            "`on exit Match.round.Playing { ... }` runs when the variant stops being active. `on exit Slowed(id)` runs when an entity loses a component or leaves a query."
        }
        "bind" => {
            "Follows other values: `width: bind health.value` in a scene, or a field of a resource: `resource Hud(alive: bool = bind health() > 0)`.\n\nPure, read-only and recomputed on demand. Unchanged results do not wake subscribers."
        }
        "as" => {
            "`value as Type` converts numbers with a range check; float to integer truncates toward zero.\n\nIn a handler header, `as Name` names the handler for ordering."
        }
        "in" => {
            "`in Phase` places a system or handler in a phase. In a loop, `for a, b in Query` iterates a named query."
        }
        "for" => {
            "`for a, b in Query { ... }` iterates a named query; `for pos: Position, !Frozen { ... }` declares a local query.\n\n`for i in start..end { ... }` counts with a `u32`. `for v in items`, `for &mut v in items` and `for i, v in items` go through a buffer or an array.\n\nIn a header, `system S for (view: View) { ... }` runs the body once per eligible row."
        }
        "every" => {
            "`every D` runs a system or phase periodically on the simulation timeline. `D` is a positive constant duration such as `16ms`."
        }
        "when" => {
            "`when Condition` activates a system or handler only while the condition holds: `when Match.round == Playing && changed score`."
        }
        "before" => "`before X` orders this work before the system, handler or phase `X`.",
        "after" => "`after X` orders this work after the system, handler or phase `X`.",
        "changed" => {
            "`changed` observes changes.\n\nIn a query term, `pos: changed Position` keeps changed rows. `on changed(Match.score)` or `on changed(a, b.c)` runs once at the start, then after a published change."
        }
        "if" => {
            "`if condition { ... } else { ... }`. Conditions must be `bool`.\n\n`if let alias = entity[Component] { ... }` runs only when the component is present."
        }
        "else" => "The alternative branch of an `if`.",
        "while" => {
            "`while condition { ... }` re-evaluates the boolean condition before each iteration."
        }
        "break" => {
            "`break;` exits the innermost loop. It releases borrows but does not publish commands."
        }
        "continue" => "`continue;` skips to the next iteration of the innermost loop.",
        "return" => {
            "`return value;` or `return;` exits a function. All exits return the same type."
        }
        "emit" => {
            "`emit Hit {target, 3};` buffers an event. Handlers receive it after the producer publishes."
        }
        "transition" => {
            "`transition Match.round -> Playing;` or `transition id[Trip] -> Home;` requests a state change, applied at the end of the system or batch.\n\nOrder: exit hooks → state change → enter hooks → notifications."
        }
        "despawn" => {
            "`entity.despawn();` removes an entity at publication. Its relations are removed too. A repeated despawn has no effect."
        }
        "despawn_tree" => {
            "`entity.despawn_tree();` removes an entity and all its descendants at publication."
        }
        "spawn" => {
            "`spawn { entries }` creates an entity from inline entries. `spawn Prefab { overrides }` starts with a prefab. Both reserve a handle immediately and publish the entity at the end of the invocation or batch."
        }
        "stop" => {
            "`stop;` requests a normal shutdown after the current tick. `Shutdown` then runs once."
        }
        "true" | "false" => "A `bool` literal.",
        _ => return None,
    })
}

pub fn builtin(builtin: Builtin) -> (&'static str, &'static str) {
    match builtin {
        Builtin::Function(op) => (op.row().signature, op.row().doc),
        Builtin::Engine => (
            "use engine;",
            "Imports the built-in engine declarations into this file, including windows, cameras, scene prefabs, and input functions. Import it once per file.",
        ),
        Builtin::WindowSize => (
            "size: {width, height}",
            "Sets the initial width and height in logical pixels. Both dimensions are `u32`.",
        ),
        Builtin::LookAtProperty => (
            "look_at: Vec3",
            "Orients the entity toward a point in the parent's coordinate space.",
        ),
        Builtin::SurfaceAxis => (
            "u, v: f32",
            "The position on a `Surface`, from 0 to 1 in each direction. The compiler picks the number of cells.",
        ),
        Builtin::QueryRows => (
            "rows: u32",
            "Bound of the rows of a query with locals, free rows included.",
        ),
        Builtin::QueryCount => (
            "count: u32",
            "Number of rows in a named query without changed, relation or projection terms.",
        ),
        Builtin::QueryNth => (
            "fn nth(index: u32) -> entity",
            "Returns the entity at a zero-based index in the query traversal. An index at or beyond the count is a runtime error.",
        ),
        Builtin::Print => (
            "fn print(value: T)",
            "Writes one formattable value to standard output and flushes. Booleans, numbers, durations and strings are formattable.",
        ),
        Builtin::Println => (
            "fn println(value: T)",
            "Writes one formattable value followed by a line feed, then flushes.",
        ),
        Builtin::Time => (
            "time",
            "Frame clock. `time.delta` is the duration of the current frame; `time.elapsed` is the current deadline on the simulation timeline.",
        ),
        Builtin::Delta => (
            "time.delta: duration",
            "Monotonic duration between the starts of the previous and current frames. `0ns` before the first frame. Read the same value everywhere in a frame.",
        ),
        Builtin::Elapsed => (
            "time.elapsed: duration",
            "The current deadline on the simulation timeline. Available in systems with a cadence, periodic phases and functions they call.",
        ),
        Builtin::Spent => (
            "time.spent: duration",
            "Wall time since the current frame started, sampled at each read. Zero under a virtual clock. Use it to spread long work over frames.",
        ),
        Builtin::Step => (
            "time.step: duration",
            "The constant cadence period of a periodic system, handler or enclosing phase.",
        ),
        Builtin::Dt => (
            "time.dt: f32",
            "The seconds that this run covers: `time.step` with a cadence, else `time.delta`. A function takes it as a parameter.",
        ),
        Builtin::Since => (
            "fn time.since(System | Phase) -> duration",
            "The simulation time since the last deadline of a periodic system or phase. Interpolate state stepped by it.",
        ),
        Builtin::Seconds => (
            "fn seconds(self: duration) -> f64",
            "The duration in seconds as `f64`. Convert explicitly with `as f32` when needed.",
        ),
        Builtin::Add => (
            "fn add(self: entity, component, data?)",
            "Adds or replaces a component, tag or pair at publication: `e.add(Frozen)`, `e.add(Data, {10})`, `e.add((Damages, target), {amount: 5})`.",
        ),
        Builtin::Remove => (
            "fn remove(self: entity, component)",
            "Removes a component, tag or pair at publication. Removing an absent one has no effect.",
        ),
        Builtin::Startup => (
            "phase Startup",
            "Runs once at startup, before the first tick.",
        ),
        Builtin::Update => (
            "phase Update",
            "Runs once per tick. Systems without `in` belong to `Update`.",
        ),
        Builtin::Shutdown => (
            "phase Shutdown",
            "Runs once at normal shutdown, after `stop` or an interrupt.",
        ),
        Builtin::Type => ("type", "A built-in type."),
    }
}

/// The comment above each public declaration of the libraries of the engine.
pub fn library(name: &str) -> Option<&'static str> {
    static DOCS: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    let docs = DOCS.get_or_init(|| {
        let mut docs = HashMap::new();
        let mut start = 0;
        for line in LIBRARY_SOURCE.split_inclusive('\n') {
            if let Some(name) = declared(line)
                && let Some(doc) = doc_before(LIBRARY_SOURCE, start)
            {
                docs.entry(name).or_insert(doc);
            }
            start += line.len() as u32;
        }
        docs
    });
    docs.get(name).map(String::as_str)
}

/// The name that a line at the root of a library declares.
fn declared(line: &str) -> Option<&str> {
    let mut words = line
        .split(|c: char| c != '_' && !c.is_alphanumeric())
        .skip_while(|word| matches!(*word, "const" | "inline" | "private"));
    let kind = words.next()?;
    let known = matches!(
        kind,
        "struct" | "tag" | "relation" | "event" | "enum" | "prefab" | "fn"
    );
    words.next().filter(|name| known && !name.starts_with("__"))
}

pub fn primitive(name: &str) -> Option<&'static str> {
    Some(match name {
        "bool" => "`true` or `false`. Conditions must be strictly boolean.",
        "i8" | "i16" | "i32" | "i64" => {
            "Signed integer with checked overflow and division. Integer literals default to `i32`."
        }
        "u8" | "u16" | "u32" | "u64" => "Unsigned integer with checked overflow and division.",
        "f32" | "f64" => {
            "IEEE 754 float, round to nearest even. Decimal literals default to `f64`."
        }
        "string" => "Owned UTF-8 text. Interpolate with `\"Score: {score}\"`.",
        "duration" => {
            "Unsigned 64-bit nanoseconds with checked arithmetic. Literals: `16ms`, `1s`, `250us`, `10ns`."
        }
        "entity" => {
            "Opaque entity handle: index and generation. A stale handle never designates a new entity."
        }
        "MeshFile" => {
            "A `.glb` model embedded by the compiler, written as a path relative to this source. `load_mesh(&mut data, file)` copies it into a `MeshData`, `mesh_bone(file, name)` finds a bone. `\"body.glb#Hair\"` keeps one shape of the file."
        }
        "Texture" => {
            "A PNG or JPEG picture embedded by the compiler, written as a path relative to this source. `sample(texture, p.uv)` reads it in a `surface`."
        }
        "unit" => "The result of a function without a returned value.",
        _ => return None,
    })
}
