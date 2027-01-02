# RFC 0001 — RECS Language Specification

RECS is a closed-world ECS language compiled AOT to native code (`source -> typed IR -> ECS analysis & lowering -> native`). The stages of the compiler are in [architecture.md](architecture.md).

## 1. Modules & Lexical Rules

- **File imports**: `use "./subdirectory/module.ecs";` resolves a relative `.ecs` path from the importing file. Parent paths (`../`) and string escapes are supported. The path must be a literal without interpolation.
- **Dependency imports**: `use name;` resolves a name in `[dependencies]` in the closest `recs.toml` above the entry file. Entries are non-reserved identifier keys and relative `.ecs` paths, for example `physique = "scenes/libs/physique/physique.ecs"`. Paths are relative to the manifest. The entry's manifest applies to the whole linked program and is loaded when a dependency name or the persistence module is used.
- **Linking**: File and dependency imports come before the first declaration. The entry is linked first, followed by imports in breadth-first, left-to-right order. Canonical files link once into a flat global namespace. Unresolved imports produce `E208` in the importing file.
- **Built-ins**: `engine`, `ui`, `persist` and [`std`](#standard-library-use-std) are reserved (`use engine;` max once/file; `use ui;` implies `engine` + [ui.ecs](../src/syntax/ui.ecs)).
- **Lexical**: Identifiers `[A-Za-z_][A-Za-z0-9_]*`; comments `//` and non-nested `/* ... */`. Decimals start with a digit; `.` requires following digit; exponents `e|E[+-]?digits`. Int suffixes attach to whole numerals; float/duration suffixes (`ns`, `us`, `ms`, `s`, exact ns) attach to whole or decimal numerals.
- **Strings**: Double-quoted UTF-8; escapes `\\ \" \n \r \t \{ \}`. Interpolation `"{expr}"` formats `bool`, numbers, `duration`, `string`, `enum` (variant name) in locale-independent canonical decimal; Runtime interpolation also formats an `entity` as its unsigned decimal handle, including its generation; other types rejected.
- **Syntax**: Simple statements end with `;`; control blocks do not. Trailing commas allowed in lists; world entries are adjacent without commas. Bare `{` starts block header body -> parenthesize record literals in headers: `if v == (Position {0, 0}) { ... }`. Globals are file-wide and unique per scope; inner blocks may shadow outer locals.
- **Private declarations**: `private` at the start of a line, before `fn`, `struct`, `tag`, `mut`, `const`, `query`, `system` or another named declaration, keeps the name in its file. Another file gets `E302` for it, with a note, and can declare the same name for itself. Fields and named arguments keep their public names. In that file, a parameter or a query binding cannot take the name of a private declaration (`E202`).

- **Names of libraries**: a library is a file imported with `use kit;` and the files it imports. A declaration of the game goes before that of a library with the same name, and the library keeps its own. `kit.Health` always names the one of the library. A name that two libraries declare needs this form (`E301`). Two declarations of one name inside the game, or inside a library, stay an error.
- **Generic declarations**: `struct Tween<F>(to: F.Type, over: duration)` is written again for each list of arguments that the program gives, as in `Tween<Transform3d.position>`. `struct`, `tag`, `relation`, `event`, `query`, `prefab`, `fn`, `system` and `mut` take their parameters after their name, a handler after `on`: `on<K> Full<K>(e) { ... }`. The result is the code written by hand for these arguments: nothing is left to choose at run time, and a declaration that nothing uses costs nothing.
  - An argument is a type (`Stat<Speed>`, `Pair<u32, f32>`), another instance (`Box<Stat<Speed>>`) or a **field** of a component (`Tween<Transform3d.position>`). The arguments are always written, never guessed (`E205`).
  - `F.Type` is the type of the field that `F` stands for, or `F` itself when it is a type. Where `F` stands for a field, `v: F` a query term, `id[F]` the field of an entity. The field holds one value, not an array or a buffer (`E306`).
  - `F.Owner` is the struct that has the field, or `F` itself when it is a type, and `v.F` reads the field of a value `v: F.Owner`: `fn least<F>(list: &Buffer<F.Owner>) -> F.Type { return list[0].F; }`, called as `least<Item.cost>(&list)`.
  - Nobody names the arguments of a system or a handler. It exists for each list with which the program uses a `struct`, `tag`, `relation` or `event` that it names with all its parameters: `system Tweens<F> for (&mut v: F, &mut t: Tween<F>)` exists for each `Tween` in use. One that names none is an error (`E205`).
  - An instance has its own name wherever a name is expected: `after Tweens<Transform3d.position>`, `on Tweened<Lamp.power>(e)`.

## 2. Types, Operators & Built-ins

| Type | Semantics & Constraints |
| --- | --- |
| `bool` | `true` / `false`. Conditions are strictly `bool`. |
| `i8`..`i64`, `u8`..`u64` | Checked overflow and division. Untyped int literal -> `i32`. |
| `f32`, `f64` | IEEE 754 round-to-nearest-even; NaN/Inf preserved. Repeated `+=`, `-=` or `*=` into a scalar float local can be regrouped at `-O3`, so its rounding can differ between optimization levels and compiler versions; no other implicit reassociation. Untyped decimal -> `f64`. |
| `f32x4`, `f32x8` | 16B / 32B aligned SIMD `f32`. Construct via splat `f32x8(0)` or 4/8 lanes. Supports unary `-`, lane-wise `+ - * /` (and compound), `== !=`, checked `v[i]`, and lane-wise `min/max/clamp/abs/sqrt/floor/fract/fma/select`. |
| `string` | Owned UTF-8; compared by content. |
| `duration` | Unsigned 64-bit ns; checked arithmetic; `.seconds() -> f64`. `1s * x` and `4s / x` take any number `x`: the result is a duration (negative or too large stops the program). `spent / over` between two durations is their ratio, an `f64`. |
| `entity` | Opaque 64-bit handle (low 32-bit index, high 32-bit generation). Stale handles never alias new entities; a slot retires permanently after 1,048,575 generations. A world holds at most 268,435,455 entity slots, as many rows per archetype, and 65,533 archetypes; beyond that it traps with `N107`. |
| `enum E { A, B }` | 1–256 variants, 1 byte. `E.A`, or `A` alone where an `E` is expected (a local of that name wins), `== !=`, `as` int (0-based, runtime range check). Valid zero-check index for `[T; E]`. |
| `[T; N]`, `[T; E]` | Inline plain data (no strings); `N` in `1..=65536` (literal/const/enum). Init: `[a, b]`, `[v; N]`, const-only `[for i in START..END { expr }]` (const `u32` bounds, exclusive `END`, `i: u32`). An index out of range is a fault of the program (see `Buffer`); `a[name]` is array index unless base is `entity`. |
| `Buffer<T>` | Field of a resource, or local (`mut b: Buffer<T> = [];`, freed at the end of its block), borrowed parameter (`&Buffer<T>`, `&mut Buffer<T>`) or struct field (`struct Bag(items: Buffer<T>)`, always starts empty). Growable contiguous plain elements (may contain `entity`, arrays, records). Indexed by `u32 < .count`. `.capacity`, `.reserve(n)`, `.push(v)` (evals `v` first), `.clear()`, `.truncate(n)` (retains capacity), `.append(&other)` (`other` can be the same buffer), `.insert(i, v)` (`i <= .count`), `.remove(i)` (keeps the order), `.swap_remove(i)` (the last element takes the place), `.resize(n, v)` (shortens, or adds copies of `v` up to `n`), `.fill(v)` (writes `v` in every element), and the order of the standard library. An index out of range is a fault of the program: `-O0` stops with `N111` where it happens, and the other levels do not check, so the result is undefined. Non-copyable; can be watched when it is a global or a field of a group (section 6); element borrow blocks structural buffer writes. A value with a buffer field moves like one with a string: `copy(v)` duplicates the elements, and they are freed with their component, entity or local. It has no `==` and cannot be an element. |

- **Ordered buffers**: `sort`, `sort_down`, `push_min` and `pop_min` of the [standard library](#standard-library-use-std).
- **Conversions**: No implicit numeric conversions, with one exception: the index of a loop (`for i in a..b`, `for i, v in items`, the ordinal of a query, an array comprehension), alone where a float is expected or beside a float operand, converts as with `as`: `i * 0.5`, `360deg * i / 8`, `Vec2 {i, 0}`. `i / 8` stays an integer division. `x as T` range-checks; float->int truncates toward zero and rejects NaN/Inf.
- **Completing a record**: `Look {..base, hem: 3}` takes the fields it does not name from `base`, a variable, a constant or one of their fields, and reads only those. `..` comes first and the other fields are named. It copies each field as an initializer written by hand would: `..copy(base)` when `base` is a borrow whose fields own text.
- **Tracks (`track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth, 12.4s: 5.2 }`)**: a value that follows time. `Lift(t)` takes seconds as an `f32`, or a `duration` such as `time.elapsed`, which stays exact for long runs.
  - Keys are duration literals that increase, values are constants. The type is any plain value with a `lerp(a, b, t: f32)`: `f32`, `Vec2`, `Vec3`, `Quat` (shortest way), `Color`, or a type of the program. `Lift()` is the length of the track: its cycle, or the time of its last key. The curve after `ease` leads to its key; it is one of `Linear` (default), `In`, `Out`, `InOut` (quadratic), `Smooth` (the curve of `smoothstep`), `Elastic`, `Bounce`, `Step`.
  - Before the first key the value is the first one, after the last key the last one. With `cycle`, time wraps, also below zero, and no key is after the cycle (`E205`).
  - A track needs `use std;`: its curves are the variants of `Ease`.
  - It is an ordinary function without state: it can run in any system, for any number of entities and times.
- **Precedence** (high->low, left-assoc, left-to-right eval for args/operands; `&&`/`||` short-circuit):
  `access/call` > `??` > unary `! - ~ & &mut` > `as` > `* / %` > `+ -` > `<< >>` > `&` > `^` > `|` > `< <= > >=` > `== !=` > `&&` > `||`.
- **Bitwise**: `~ & | ^ << >>` (+ compound) on matching int types. Shift `< 0` or `>= bit_width` -> `N101`. `>>` is arithmetic (signed) / logical (unsigned).
- **Loops over ranges and elements**:
  - `for i in start..end`: `i: u32` is immutable, both bounds are read once, and nothing runs if `start >= end`.
  - `for v in items`, `for &mut v in items`, `for i, v in items`: `items` is a buffer in a variable or a field, or any `[T; N]`: a variable, a field, or a value such as `for v in [a, b]`, which is read once and cannot be written. `v` is the element itself, not a copy: `copy(v)` keeps one. The length is read once.
  - A call that changes the length of `items` in the loop, or lends it with `&mut`, is `E320`. A function called by the loop must not shorten it: the next access would be out of range.
  - A lone name after `in` is a variable if one has this name, else a query.
- **Buffer checks & multi-borrows**:
  - `buf.checked_end(n) -> u32`: returns `n`, which must be `<= buf.count`. `-O0` checks it once and stops with `N111`.
  - Multi-element call borrows (`f(&mut b[i], &mut b[j])`, incl. dense query columns): equal literal exclusive indices -> `E320`; runtime overlap -> `N105` (guard with `if i != j`).
- **Built-ins**:
  - `trailing_zeros(x)`, `leading_zeros(x)`, `count_ones(x)` (any int -> `u32`; `0` returns bit width for tz/lz).
  - `fma(a, b, c)` (single-rounding `a*b+c` for `f32/f64/f32x4/f32x8`); `select(cond, yes, no)` (`yes` if `cond > 0` else `no`, lane-wise on SIMD).
  - `PI` and `TAU` (`use engine;`): `f32` constants.
  - `sin(x)`, `cos(x)`, `tan(x)`, `atan2(y, x)` (matching `f32`/`f64`, radians, a function of the program named `tan` wins, `atan2` in `[-π, π]`; const-eval vs native may differ in last bits).
  - `min(a, b)`, `max(a, b)`, `abs(x)` (min signed int overflows), `clamp(x, lo, hi)` (`lo` if `x < lo`, else `hi` if `x > hi`, else `x`; NaN passes through): preserve operand type.
  - `sqrt(x)`, `floor(x)`, `fract(x)` (`x - floor(x)`): preserve float type. `round(x)` is `floor(x + 0.5)`, `ceil(x)` is `-floor(-x)`, unless the program declares a function of this name.
  - `hash(u32 | entity) -> u32`: for `entity`, first fold `index ^ (gen * 0x9e3779b1)`; then xorshift 16, wrapping `* 0x7feb352d`, xorshift 15, wrapping `* 0x846ca68b`, xorshift 16.
  - `rand01(seed: u32) -> f32`: high 23 bits of `hash(seed)` * `2^-23` in `[0, 1)`.
  - `copy(x)`: independent deep copy (incl. strings). Plain aliases copy implicitly when passed/stored by value; string-owning aliases require explicit `copy`.
  - `print(v)` / `println(v)` (`+ \n`): reserved globals returning `unit`, flush immediately, atomic w.r.t. other RECS output calls, immediate side effect (forbidden in initializers/pure/`bind`), write/flush error is fatal at call site (written bytes stay visible).
- **Struct operators**: `operator` defines `+ - * / %` (at least one struct operand) and unary `-`. Unique per `(op, operand_types)`; exact match (no conversions); literal takes sole matching overload's numeric type; `a op= b` calls `op` and assigns (plain var/field/global); supports `inline` and `const`.

## 3. Control Flow, Functions & Borrows

- **Expressions**: `if cond { a } else [if ...] { b }` (evals cond once, single branch type); `match v { A | B => x, _ => z }` (`v` is plain var/field/global; comma-separated arms; lazy arm eval).
- **Statements**: `let` (immutable) / `mut` (mutable); `=`, `op=` (evals target & reads old value once before RHS); `if / else if / else`; `while cond { ... }`; `for i in start..end { ... }`; `for v in items { ... }`; `match v { pat => block | simple_stmt, ... }` (enum: exhaustive or `_`; int: requires `_`; no dup variant or arm after `_`); `break;` / `continue;` / `return [expr];` (release borrows, do not publish; `return;` ends a system, handler or hook early, for its current row in a per-entity system); `emit`, `transition`, `despawn`, `stop`.
- **Optional bindings**:
  - `if let [&|&mut] x = e[Comp] { ... } [else { ... }]` (also for pairs `e[(Rel, tgt)]` or query bindings). Dead entity or absent entry runs `else`.
  - Multi-bind: `if let &mut a, &b = e[A, B] { ... }` (>=2 distinct names and distinct components/tags/projections; projections read-only; pairs use single form). Evaluates `e` once, checks left-to-right, no partial bindings on failure, only attempted accesses add dependencies.
  - `&&` chains conditions and `let`s from left to right, in `if` and `else if`: `if let q = g.till[Till] && q.ready && let s = q.server[Staff] { ... }`. Each sees the names of the earlier ones. The `else` runs when one fails. `||` next to a `let` is `E201`.
  - `let x = e[Comp] else { ... }` and `let a, &mut b = e[A, B] else { ... }` keep the names for the rest of the block. The `else` block must end with `return`, `break` or `continue` (`E310`).
  - `e.has(Comp)` tests presence and reads no field. Tags count.
  - `e[Comp].field ?? value` reads a field, or gives `value` for a dead entity or an absent component. `e[Comp] ?? value` copies the whole component. Both sides are always evaluated. A pair reads the same way: `e[(Holds, coal)].count ?? 0u32`, `e.has((Holds, coal))`. `e.has((Holds, _))` is whether `e` has any pair of the relation: it reads only the pairs of `e`, and is `false` for a dead entity.
- **Functions**:
  - Params: `T` (value copy), `&T` (read borrow), `&mut T` (exclusive write borrow). Borrows cannot be returned or stored past the call.
  - Return types & effects inferred through borrows (recursive fns must annotate `-> Type`; omitted return = `unit`; all paths must match).
  - Overloading by param types (duplicate param types = error). Resolution: type non-literal args L->R using the shared param type of remaining candidates; then narrow literals by expected return type -> sole numeric type left -> first declaration left; must end with 1 candidate.
  - `const fn`: by-value params, pure (consts, locals, branches, loops, `const fn`). Const-eval limits: 256 active calls, 1,000,000 expr/flow steps. Runtime calls use normal execution/checks.
  - `inline fn` / `inline const fn`: forces native inlining at direct call sites even at `-O0`; forbidden in recursive cycles.
- **Borrows**:
  - Multiple `&` or one `&mut`. Whole component/pair borrow covers its fields; explicit borrows of distinct fields are disjoint.
  - Non-lexical: begins at binding/`&`/`&mut`; ends after last reachable use (max block/iteration exit). Call args stay reserved until call returns (incl. while evaluating subsequent args). Reborrowing suspends incompatible accesses on the original alias.
  - Proven conflict -> compile error; runtime-identity conflict -> dynamic check before 2nd borrow (including conditional acquisitions inside functions).

## 4. World Data, Prefabs, Trees & Relations

```ecs
struct Health(value: u32 = 100)
tag Enemy()
relation ChildOf() exclusive acyclic
relation Damages(amount: u32)
const DT: f32 = 0.016;
resource Match(score: u32 = 0)

prefab Base(const n: u32 = 2, hp: u32 = 100) {
    Health: {hp}
    expose Health.value as hp
    for i in 0..n { _ : Base(n: 0) {} } // if n > 0 (must not recurse)
}
```

- **Constants**: `const` is evaluated at compile time (file-wide refs; cycles/errors rejected). Initializers and field defaults allow only literals, consts, built-ins, value constructors, static entity handles, and `const fn`. What the program keeps and changes is a [resource](#7-states-time-events-phases--scheduling); `mut` only declares a variable of a body (`E203`). Resource fields join dependency analysis.
- **Startup materialization**: Static handles are reserved first (enabling forward relation refs) -> initial values/components/relations materialized -> world validated -> derivations -> initial entry hooks -> `Startup`. Invalid init aborts startup at expression.
- **Surfaces** (`surface Name(fields) { body }`, needs `use engine;`): declares the component `Name` and the function `shade(self: Name, p: SurfacePoint) -> Material`. The body sees the fields and `p` as locals. It runs on the GPU for every visible point of an entity that has the component. `surface` is a contextual keyword.
  - On an entity (`Cube { Rock: {tint: #806040} }`) it is an ordinary component: added, removed and written by systems. Values are packed when they change, and entities with equal values share a row. On a part or `Spatial` of a `mesh`, its values are constants, inherited like `color`, with at most 126 different ones per program. A part surface wins over that of the entity.
  - `SurfacePoint(position, local, normal, color, pixel, distance, time, uv)`: `position` and `normal` in the world, `local` in the axes of the entity and in world units, `color` of the part or entity, `pixel` = world width of a pixel, `distance` to the eye, `time` in seconds, which restarts every hour, `uv` from the `uvs` of a dynamic mesh, zero without them.
  - `Material(color=white, bump=0, roughness=1, metallic=0, sparkle=0, glow=0, toon=0, shade=black, limit=0, rim=black, alpha=1)`: `bump` is a height in world units whose slope bends the light, not the outline or the shadows. `roughness` 1 has no highlight. `sparkle` is the share of tiny mirrors. `glow` is the light the point gives by itself, times `color`. `toon` above 0 replaces the shading by two tones, with a sharper limit up to 1; shadows fall in the dark tone, where `shade` is the share of the direct light that stays. With `toon`, `limit` (-1..1) moves the edge of the shadow, above 0 toward more light, and `rim` is a light on the silhouette in the light tone.
  - `alpha` under 1 lets what is behind show through an entity that draws a `MeshData`. Such entities are drawn after the others, from back to front, the inside of each before its outside, and 0 draws nothing. Two that cross each other are sorted by their centers. On other meshes a point under 0.5 is cut away. Shadows ignore `alpha`. The compiler finds the surfaces that write `alpha`: only their entities leave the opaque pass.
  - **Textures**: a `Texture` is a text literal, the path of a PNG or JPEG file from the source file, where that type is expected: `surface Skin(base: Texture = "skin.png") { let t = sample(base, p.uv); return Material {color: t.color, alpha: t.alpha}; }`. The compiler embeds each file once, up to 8,192 pixels a side; a damaged one is a compile error. It is an ordinary value: a system can write another one in the field. `sample(texture, at: Vec2) -> Texel(color, alpha)` goes from the top left corner to `{1, 1}`, repeats beyond and blends neighbors in linear light. The level of detail follows `p.uv`: `sample(texture, p.uv, repeat)` reads `p.uv * repeat` at the right level, and a `sample` inside an `if` is correct. `alpha` is read as written: keep masks there. On the CPU `sample` reads the full picture.
  - `noise(Vec3)`, `noise(p, size)`, `fbm(p, size)` or `fbm(at: Vec3, size)` (five octaves) in about `-1..1`; `cells(p, size)` = distance to the nearest scattered point, in units of `size`. The forms that take `p` fade before they are finer than a pixel, as does `detail(p, size)`. `on_object(p)` makes patterns follow the entity. `lerp(Color, Color, t)` and `Color * f32` work in linear light.
  - `shade(Rock {}, p)` runs another surface, which is how surfaces combine. A program can also call `shade` on the CPU: noise is identical, colors round to 8 bits.
  - The body is constant code whose only view of the world is its reading of resource fields (`Weather.snow`, including states and bound fields): every pixel sees the value of the last frame, and a change redraws without repainting any entity. Components, entities and writes report `E311`; `const fn` takes such a value as a parameter. A surface that reads a resource is not a compile-time value. 64-bit numbers, text, recursion and the like report `E348`.
  - The compiler writes one shader for all surfaces of the program. A program without `surface` keeps its shaders. A program with one redraws the opaque scene even when the camera is still.
- **Meshes** (`mesh Name(const params) { parts }`, needs `use engine;`): one object built by the compiler, placed, spawned and derived from like a primitive. `mesh` is a contextual keyword.
  - Parts take `position`, `rotation`, `scale`, `look_at`, `color` (absent = color of the entity), `occlusion`, any `surface` and what the table gives. `occlusion` in `[0,1]` (inherited, default 0) darkens the colors of the vertices by the light that the mesh itself hides, within half its radius. It is computed at compile time, costs nothing at run time and needs a `color`. A part is one of these, another mesh (acyclic) or `Spatial` around parts. Scene `for`, `if` and `with` apply. Anything else (components, tags, systems, lights, text, `Bloom`, entity names) is an error.

    | Part | Properties |
    | --- | --- |
    | `Cube` | `bevel` |
    | `Cylinder`, `Sphere`, `Cone`, `Torus` | `facets`, `smooth` |
    | `TriangularPrism` | none |
    | `Lathe` | `profile: [Vec2; N]` (radius, height), `curve`, `facets`, `smooth` |
    | `Extrude` | `outline: [Vec2; N]`, `depth` along Z (centered), `bevel`, `curve`, `smooth` |
    | `Sweep` | `path: [Vec3; N]`, `radius` or `outline`, `closed`, `curve`, `facets`, `smooth` |
    | `Surface` | `at`: `Vec3` expression of `u`, `v` in `[0,1]`, `smooth` |
    | `Polygons` | `points: [Vec3; N]`, `faces`: indices, `-1` ends a face, `colors: [Color; N]` (optional, one per point, blended across faces, replaces `color`), `smooth` |
  - All values are const. `smooth = 30deg` is the crease angle, `curve` a centripetal Catmull-Rom curve, `facets` (3 to 64) a number of sides kept at every level. Ends close; open surfaces show both sides.
  - `Name.min`, `Name.max`, `Name.size` and `Name(args).size` are const `Vec3`. `mesh_bounds(e) -> MeshBounds(min, max)` reads the local box of any mesh entity.
  - Instances vary by transform and `color`. A mesh name cannot be queried, read or replaced on a live entity.
  - Limits, all errors that name the part: 4,096 triangles, 1,024 parts, 4,096 points per part, 8,000,000 constant steps and 48 nested meshes per mesh; 256 distinct meshes and 32 MiB per program. Curves use up to twice the error of level 1 before the triangle limit fails. Identical geometry is shared. An unplaced mesh is checked, not embedded.
  - Warning `W209`: two colors in one plane, with the offset that separates them; a `Surface` still coarse at 64 by 64.
- **Dynamic meshes** (`DynamicMesh`, needs `use engine;`): a mesh whose points and faces the program writes, at any time.
  - `MeshData(points: Buffer<Vec3>, faces: Buffer<[u32; 3]>, colors: Buffer<Color>, normals: Buffer<Vec3>)`. A face names three points, counterclockwise from outside; its back is not drawn. A shared point is smooth, a duplicated one makes a hard edge. `DynamicMesh` is `Mesh3d` with a `MeshData`; the component also works on any entity with a `Transform3d`.
  - `colors` and `normals` hold one value per point or none. Without colors the mesh takes the `Color` of its entity. Without normals the engine computes them, weighted by the area of the faces, around the points that moved.
  - There is nothing to upload or invalidate: the frame draws the tables as they are after `Update`. The engine compares only tables the program could have written and sends the pages of 256 items that differ. A mesh nobody writes costs one culling test and its draw. Changing `faces`, or the number of points, encodes the whole mesh again.
  - `uvs: Buffer<Vec2>`, one value per point or none, reach surfaces as `p.uv`. A pattern read from them follows the points when a `MeshPose` bends the mesh.
  - **Files**: `load_mesh(&mut data, file)` replaces every table of a `MeshData` by the model of a `.glb` file (binary glTF 2.0). A `MeshFile` is written as a text literal, a path from the source file, where that type is expected: `let file: MeshFile = "body.glb";`. The compiler reads and embeds the file; a damaged one is a compile error. All the triangles of the scene join one shape, `TEXCOORD_0` gives `uvs`, base and point colors give `colors`, one skin gives `bones`, `joints` and `weights`, position targets give `moves`. `"body.glb#Hair"` keeps the nodes or meshes named `Hair` with what is below them, and its sliders start at zero; an unknown name lists those of the file. Shapes of one skin keep every bone, so they share a `MeshPose`. Pictures and animations are left out. `mesh_bone(file, "name")` is the place of a bone, or `NO_BONE`. Both work without a window.
  - `Outline(color=black, width=0.01, pixels=1)` on an entity that draws a `MeshData` adds a line around it. `width` is in world units along the normals. From afar the line keeps at least `pixels` on the screen. A hard edge, made of duplicated points, opens the line.
  - Lights, shadows, `Bloom`, `RenderLayers`, `NoShadowCast` and `Visible` work as on other meshes. UI occlusion ignores it.
  - Culling and detail need no declaration. A mesh that crosses the edge of a view draws only its visible blocks of 1,024 faces, in the order of `faces`. A mesh of 2,048 faces or more that nobody writes for 30 frames gets up to five coarser levels, computed by a thread. A level is drawn when its error is under one pixel. The next write drops the levels.
  - **Instances**: `MeshInstance { (ShapeOf, clay) position: at }` draws the `MeshData` of `clay` with its own transform, `Color`, `Bloom`, layers and visibility. `ShapeOf` is an exclusive relation and works on any entity with a `Transform3d`. An entity with its own `MeshData` draws that one. The target needs a `Transform3d`. `Visible: {shown: false}` on the target hides only the target. Without its target, or without `MeshData` on it, an instance draws nothing. Instances of one shape at one level share a draw.
  - **Skeletons and sliders** are more tables of `MeshData`, all optional: `bones: Buffer<MeshBone>`, `joints: Buffer<[u16; 4]>`, `weights: Buffer<[f32; 4]>`, `moves: Buffer<SliderMove>`.
    - `MeshBone(parent: u32 = NO_BONE, rest: Transform3d)`: `rest` is the place of the bone in the shape as written, from its parent. A parent comes before its children.
    - `joints` and `weights` hold one value per point or none: the four bones that a point follows. The weights of a point are divided by their sum. A point without weight stays at rest.
    - `SliderMove(slider, point, move)`: how far a slider at one moves a point. Moves of one slider on one point add up.
    - `MeshPose(bones: Buffer<Transform3d>, sliders: Buffer<f32>)`, on the entity that draws, bends it on the GPU: sliders first, then bones. `bones` holds where each bone is from its parent, or nothing for the rest pose. A missing slider is at zero, one that no move names has no effect. Sliders take any finite value.
    - Shadows, bloom and lights follow the bent shape. A pose that does not change costs nothing.
  - Questions, with positions and lengths in the world. They see every earlier write, work without a window and inside `parallel for`, and give an empty answer for an entity without a `MeshData` of its own or through `ShapeOf`. An instance answers with its own pose. A `MeshPose` does not change the answers: they describe the rest shape.
    - `mesh_hit(e, Ray3d {origin, direction}) -> MeshHit(hit, face, distance, position, normal, local, local_normal)`: the first face that shows its front to the ray. `local` and `local_normal` are in the axes of the mesh. `Visible` and `RenderLayers` do not matter.
    - `mesh_near(e, center, radius) -> MeshNear(points, distances)`: the indices of the points in a sphere, ascending, with their distances.
    - `mesh_bounds(e)`: the box around the points in the axes of the mesh, empty at the origin without points.
    - The first question after a write reads the changed table again, in parallel. Later ones cost what their ray or sphere crosses. Neighbors in `points` and `faces` should be neighbors in space.
    - `shape_hit(&m, ray)`, `shape_near(&m, center, radius)` and `shape_bounds(&m)` ask a `MeshData` directly, in its own axes. `Ray3d.inside: true` meets the backs of the faces.
  - **Tools** change a `MeshData` in place, without an entity or a window. They fill every table for the points they make, by interpolation. Wrong lengths and numbers that are not finite stop with `R030`.
    - `mesh_cut(&mut m, &keep: Buffer<f32>)`: one number per point; what stays is where it is positive, with new points on the limit. Points without a face leave, bones and their numbers stay.
    - `mesh_refine(&mut m, &near: Buffer<bool>)`: one value per point; each side with an end that is `true` is halved. Neighbors share the new points, so no gap opens. Refine near a limit, measure again, then cut.
    - `mesh_relax(&mut m, &floor: Buffer<MeshFloor>, rounds)`: each point goes to the middle of its neighbors, `rounds` times, but never lower than `height` above the plane of its `MeshFloor(position, normal, height)`. Points of an open edge follow that edge.
    - `mesh_tube(&mut m, &path: Buffer<TubeStop>, closed)`: adds a tube. `TubeStop(at: MeshPoint, width, thick)` is a ring; `width` lies across the normal of `at`, `thick` along it. An open tube is capped.
    - `mesh_append(&mut m, &other)`: joins two shapes. A table that one side lacks takes defaults.
    - `mesh_rims(&m) -> MeshRims(points, ends)`: the open edges as loops; loop `i` ends before `ends[i]`.
    - `mesh_point(&m, i)` and `mesh_at(&m, &hit) -> MeshPoint(position, normal, color, uv, joints, weights)`: one point, or the place of a hit in its face.
    - `mesh_bake(&m, &pose) -> MeshData`: the shape as `MeshPose` bends it on the GPU, now as the rest shape.
  - `view_ray(window, camera, point: Vec2) -> Ray3d` is the ray under a point of the window, in the units of `window_input`. It reverses `project_to_view`. Outside of the view the direction is zero, which hits nothing.
  - A face that names a missing point, `colors`, `normals` or `uvs` of another length, a coordinate that is not finite or reaches 2^62, a bone before its parent, a joint or move that names a missing bone or point, a negative weight, more than 65,535 bones or sliders, and a `MeshPose` with another number of bones than its shape stop the program with `R030`.
- **Prefabs & Trees**:
  - Single acyclic inheritance; instance overrides inherited entries; `self` refers to instance root (usable in descendants & nested prefabs).
  - Record init is positional OR named (never mixed); omitted fields use defaults or error; a default can name an earlier field, `from: f32 = to`, and takes what the record gives to it, computed once; each component or `(Rel, tgt)` listed at most once per decl.
  - Params: named args in `(...)`; static args must be const; dynamic args bound once in param order. `const` params require compile-time args in both static and dynamic instances (usable in scene `for`/`if`).
  - `expose [optional] Comp[.field] [as alias]`: patches field or replaces component. `optional` materializes `Comp` only when assigned (missing required fields or overlapping assigns = error).
  - `expose child.property [as alias]`: a property or component of a named descendant (`label : Text {}`), declared once outside scene loops. The value written on an instance, `bind` included, replaces the one of the child.
  - Nesting declares direct children via `ChildOf` (auto-supplied `exclusive acyclic`; explicit decl in engine scenes must carry both). Reparent replaces pair; despawn detaches children.
  - Naming: `name : Prefab { ... }`, anonymous `Prefab { ... }` / `_ : Prefab { ... }`, plain `name { ... }`. Sibling names unique; static dotted path `a.b.c` resolves at compile time and tracks original handle after reparenting.
  - Composite `spawn` reserves root + descendants parent-first, returning root handle. Recursive construction or duplicate child names = error.
  - **Prefabs as values**: `prefab<Base>` is the type of a prefab that derives from `Base`, `Base` included: a field, resource, parameter or local can hold one (`struct Plan(makes: prefab<Building> = Building)`), and a prefab name is a value of it. `spawn plan.makes { ... }` or `spawn local { ... }` spawns it. The compiler knows every prefab the program names as a value and writes one ordinary spawn for each: nothing is looked up at run time, and an entry that one of them cannot take is a compile error. A prefab used as a value needs a default for each of its parameters (`E209`). It is stored like an enum, and saved by name.
  - `with Tag, Comp: {...} { ... }`: scoped defaults for direct children (inner `with` & explicit entries win; does not cross entity boundary).
  - Compile-time scene control flow: `if const_bool { ... } else [if ...] { ... }`; `for i in 0..size` (const `u32`, exclusive upper, empty if `>=`), `for x in [a, b]`, `for item in CONST_ARR`. Semantically identical to source-order expansion; compiler may keep regular groups as compact templates (deferring expressions only if proven valid over full range); checks target entity capacity & expansion budget.
- **Bound fields (`bind`)**: `Comp: {bind expr}`, `Comp: {field: bind expr}`, `Comp: bind expr` and `property: bind expr` keep a field equal to an expression, in static scenes, prefabs and `spawn`.
  - The expression reads globals, derives, `self` and components by name. `bind Door.open` reads the `Door` of the entity itself, else of the nearest enclosing entity that declares one. The tree is known at compile time: a missing component is an error (`E209`). A spawned root also looks at the target of its own `(ChildOf, parent)`.
  - A field whose source entity is gone returns to the default of its struct, so a bound field needs one. The expression has the type of the field: `position: bind {0, Lift.height, 0}`.
  - Values settle once per tick, after `Update` and field animations and before the frame. A binding that reads another bound field runs after it. In `Update`, a bound field therefore holds the value of the previous tick.
  - The game cannot write a bound field (`E339`, or `R018` through a dynamic handle). An instance that writes the component in its scene entry replaces the binding.
  - All instances of a prefab share one parallel loop, which runs only when a source changed, appeared or left. Put a value that differs between instances in a component instead of a loop variable in the expression: each distinct expression has its own loop.
  - Not allowed in `with` defaults.
- **Exclusive components**: `exclusive(Idle, Moving);` is a declaration. An entity has at most one of the listed components and tags: `e.add(Moving)` removes the others at the same publication, with ordinary removals. `e` must then be a name or a field, not an expression to evaluate twice. A scene entity, prefab or `spawn` with two of them, and a list with fewer than two or a repeated name, are `E349`. Queries that require two of them match nothing, which the compiler uses to run systems and row ranges together.
- **Relations**:
  - `(Rel, target)` unique per source. `exclusive` limits source to 1 target (add replaces old, validated before removal). `acyclic` rejects cycles/self-loops before apply. Despawn deletes incoming and outgoing pairs without despawning other entities.
  - `unique` limits a target to 1 source: adding `(Rel, t)` to an entity removes the pair of whoever held `t`, in command order, so the last claim wins. Two initial sources for one target are `E316`. `relation Claims() exclusive unique` is a reservation: one job per worker and one worker per job. `unique` is a contextual word.
  - Access/mutate: `src[(Rel, tgt)]` (borrow via `if let`; field edits immediate, notify at pub); `src.add((Rel, tgt)[, {fields}])` and `src.remove((Rel, tgt))` are deferred (src & tgt must exist at apply incl. same-batch `spawn`; remove absent/dead = no-op).

## 5. Queries & Query Locals

```ecs
query Movable(pos: Position, vel: Velocity, !NoIntegrate, opt: ?Health)
query Targets(src: entity, d: (Damages, as victim), hp: Health of ChildOf)
query Bodies(id: entity, body: RigidBody) { local quiet: u32 = 0; }
```

- **Fields as terms**: `for &mut p: Transform3d.position { p.x += 1; }` names one field of a component, in a loop, a search or a system. `where` and the body see the field. The query and its borrow are those of the component. `!`, `?` and `changed` apply to a whole component, and a declared query takes whole components (`E207`). `if let &mut p = e[Transform3d].position { ... }` does the same for one entity.
- **Terms**: `!Comp` excludes, `?Comp` optional. In the names of a loop, `_` skips a term and can be repeated. Access (`&`/`&mut`) specified in `for`/`if let` or inferred from use. Leading ordinal `for i, ... in NamedQuery` binds 0-based `u32` visit index (counts `continue`).
- **Relation terms**: `(Rel, = static_ent)` filters, `(Rel, = expr)` in a loop or a search walks only the pairs of an entity computed once before it (dead entity = no row; the other terms are point lookups, so they cannot be optional, `changed` or another pair to walk: `E314`; a declared query has no caller to give the value, use `where`), `(Rel, as target)` binds target, `(Rel, _)` matches any, `d: (Rel, as target)` binds data + target (loop order: source, data, target; target cannot collide with source name). Exclusions use `=` or `_`. Multiple pair terms yield their cartesian product per source; absent optional pair yields absent data & target.
- **From the target** (`unique` relations): `(Claims, from worker)` binds the one source that holds the row, `(Claims, from _)` only asks whether one does, `!(Claims, from _)` keeps the free rows and `?(Claims, from worker)` takes both. `d: (Claims, from worker)` also binds the data of the pair. The lookup is one step, whatever the number of pairs. Not with `changed`, in projections or in membership handlers (`E314`).
- **Pairs of one source**: `for need: (Needs, as kind), p: Price of Needs from recipe { ... }` walks only the pairs of the entity after `from`, computed once before the loop (dead entity = no row). It takes one relation, with `as` or `_`, and lookups through it (`E314`). `any for ... from e` and `count for ... from e` too. The cost is that of the pairs of `e`.
- **Filter**: `for ... where cond { ... }` skips the rows, elements or indices for which the pure `bool` expression `cond` is false, before the body and without a mutable borrow or a change mark. It sees the loop names. It filters what the loop visits and never picks an index: write `(Rel, = expr)` to visit only the pairs of an entity. A leading ordinal counts the rows before the filter.
- **Searches**: `first`, `any` and `count`, followed by a named query or by `for` and inline terms, then an optional `where`.
  - `if let id, &mut q = first Tills where q.open by distance(at, here) { ... } [else { ... }]`: `by` picks the smallest key (`by -x` the largest). Equal keys, and searches without `by`, take the lowest entity handle. A NaN key never wins. The names are those the query gives to its terms, in any number and order; an optional term cannot be taken. Also `let ... = first ... else { ... }`.
  - `any Q where ...` is a `bool` and stops at the first match. `count Q where ...` is a `u32`.
  - `first` exists only in a condition or `let ... else` (`E315`). `any` and `count` run once, before their statement: in a branch of an `if` or `match` value, or in a `bind`, which has no statement, name the result first or call a function that returns it (`E315`). On the right of `&&` and `||`, in an `if` chain and in a `while` header, they run at their place, only when it is reached. Not in `parallel for`.
- **Lookup term**: `x: Comp of Rel` binds target's `Comp` (skips missing pair/comp; non-exclusive yields 1 row/target; add `(Rel, as t)` to bind target). All the lookups through `Rel`, and the first `(Rel, as t)`, `d: (Rel, as t)` or `(Rel, _)` of the loop, read the same pair: `a: A of T, b: B of T, (T, as t)` gives one row per target. A second `(T, as u)` crosses the pairs. `x: Comp of Second of First` follows `First` from the source, then `Second`. Every relation after the first one taken must be `exclusive`. Loops only (forbidden in projections/per-entity systems).
- **Cardinality & indexing**: `Q.count -> u32`, `Q.nth(i: u32) -> entity` (`i < count`; only `-O0` checks it, with `N105`). Requires named query without `changed`, relation, or projection terms; membership updates only at publication. `Q.rows -> u32`, for a query with locals, is the bound of its rows, free ones included.
- **Query locals** (named single-entity queries):
  - Dense columns initialized from consts: `Q.col[i]`, `Q.nth(i)`, `Q.index(id) -> u32` (`4294967295u32` if absent; offsets are temporary).
  - Dense loop bindings (optional, non-positional): `for id, body, row: index, t: quiet in Bodies`.
  - Membership depends only on required/excluded terms. Not a reactive source. An entity keeps its row as long as it stays a member, whatever enters, leaves or changes components, so a row can be stored to name it. A free row holds the initial values and is taken again by a later member. Loop over `0..Q.rows` and skip the free rows by one of the locals, or over `Q`. `Q.nth(row)` takes such a row.
  - Membership hooks: `on enter Q(id)` / `on exit Q(id)`, where `Q` is a named query, a component or a tag (`[as Name] [in Phase] [before/after ...]`), scheduled like event handlers. Compares pre/post publication membership (remove+restore in one pub = no event). Initial members fire `enter`. `on exit Q(id, row)`, for a query with locals, gives the `u32` row that the entity had: its locals still hold their last values, and the row is free once every exit handler has run. `on exit Comp(id, old)` also gives the value the component had before the publication, also after a `despawn`: only for a component of plain data, without text or buffers (`E304`). World may change before slot -> use checked lookup.

## 6. Structural Changes, Publication, Change Detection & Reactivity

- **Structural commands**: `spawn [Prefab] { ... }` reserves handle immediately (usable in later commands; components visible at pub; types fixed at compile time). `e.add(...)`, `e.remove(...)`, `e.despawn()`, `e.despawn_tree()` (with every descendant) apply in emission order at publication (`add` replaces existing; removing absent / repeating `despawn` = no-op; other mutations on despawned entity = error).
- **Write-then-publish**:
  - Value writes are immediate within the body/batch. Reading an invalidated `bind` recomputes on demand (pure reads may temporarily reborrow `&mut`-held sources in current call chain).
  - **Publication sequence**: `1. structural commands -> 2. transition waves & hooks -> 3. cadence updates -> 4. derivation stabilization -> 5. notifications & events available`.
  - Non-transactional (runtime errors do not roll back prior writes). Multiple writes in one body merge into one notification. Empty publications are elided when proven.
- **Change detection (`changed Comp`)**:
  - One cursor per `(system|handler|hook, query decl)` (functions share caller's cursor); forbidden in `bind`.
  - Change window freezes for the entire invocation/batch; multiple traversals see identical rows. Successful completion advances cursors of traversed queries (incl. empty/`break`); skipped queries keep their cursor; own writes become visible next pass.
  - First traversal matches all rows. Added = changed; removed leaves query; migration keeping `Comp` keeps version.
  - Equality: field-by-field, floats bitwise. Equal-value write produces NO change notification. Rows are visited in storage order.
- **Derivations & Reactions**:
  - A derived value is a field written with `bind`: of a resource, or of a component in a scene or prefab. A bound value is read from its field.
  - Pure, inferred owned comparable type (strings by content, structs by fields, floats bitwise; no borrows/cycles). Stabilizes at pub only if observed; unchanged result suppresses wakeup. Projection aliases (`&` or `e[Proj]`) always read current value (`copy(p)` snapshots).
  - `on changed(x)` / `on changed(a, b) as Name`: runs once initially, then <= 1x per pass. It takes `in`, `every`, `when`, `before` and `after`. Pending flags merge and persist while state guard is inactive. Compile error (`E327`) if the reaction, or any handler/hook it can trigger, may change a source: a write to the same field, adding/removing the same component or relation, despawning a source row, spawning into a scanned query, or a transition of an observed state. Entities the compiler cannot tell apart count as the same one. Never moves producers (`before`/`after` determines old vs new observation).
  - A buffer can be watched like a value: `on changed(Scene.cords)`, `on changed(Design.added)`. Any operation that may change its elements or their number notifies, a write to an element only when the value is different, and a `parallel for` that writes the buffer notifies once whatever it wrote. `on changed(Scene.cords.count)` runs only when the number is different. A `bind` or a `bind` can read the buffer, also through a function, and is computed again when it changes. This holds for the buffers of resources and groups; one in a component is refused (`E327`, `E325`): watch a field beside it.
  - Per-entity system: `system S for (bindings)` runs per eligible row as one batch. A `changed` term, `for (pos: changed Position)`, keeps the rows that are new or changed. `for (bindings) where cond` leaves the rows where `cond` is false.

## 7. States, Time, Events, Phases & Scheduling

- **States**: a field of a resource whose type is an `enum` without fields is a state once the program has a `transition` or a hook for it: `enum Round { Ready, Playing }`, `resource Match(round: Round = Ready)`. The first value is a variant, and it is active at the start. `Match.round` reads as a value of the enum (`==`, `!=`, `match`, interpolation); `when Match.round == Ready` selects systems. `=` cannot write it (`E315`): `transition Match.round -> Playing;` is deferred to publication and never auto-despawns entities. `Match.reset()` asks for the transition to the first value. A field with neither is a plain value.
  - Hooks: `on enter|exit Match.round.V [as Name] [before/after ...]`. Initial entry hooks run at startup (wave 1).
  - **Waves** (no recursion): each wave groups requests from body/batch (or prior wave's hooks). Identical requests merge; active-state request ignored; conflicting destinations for same machine in same wave -> runtime error before exits (even if hooks are ordered).
  - Per wave: `all exits (read old states) -> switch machines -> all entries (read new states)`. Each hook publishes its own structural commands after its body; its `transition` waits for next wave. Unordered hooks in same stage have unspecified order. Derivations stay current in hooks without waking reactions mid-wave.
  - Wave cap per publication: **1,024** default (`--max-transition-waves N`, `N > 0`; counter resets per publication; overflow stops with chain diagnostic).
- **Resources (`resource Match(score: u32 = 0, list: Buffer<u32>)`)**: the only mutable data outside entities. A resource exists once; each field has a first value, a buffer starts empty.
  - `Match.score` is read, written, watched and borrowed like a variable, and has a fixed address. `Match` alone is not a value.
  - `title: string = bind "Score {Match.score}"` is a bound field: it follows what it reads and cannot be written (`E306`). Its type is the one written.
  - `private resource` keeps the name in its file. A resource can be generic: `resource Tally<K>(seen: u32 = 0)`, used as `Tally<K>.seen`.
  - `Match.reset();` gives every field that is not bound its first value, immediately.
  - `Match.score` is read, written, watched and borrowed like a `mut` variable, at the same cost. `Match` alone is not a value.
  - `Match.reset();` gives every field its first value, immediately.
- **Enums of entities (`enum Trip { Home, Waiting(till: entity, ticket: i32) }`)**: a component in one of several variants, each with its own fields (plain data: no string, no buffer). The first variant is the default. An `enum` without fields is a plain value, and becomes such a component when an entity has it: `lamp { Mood: Angry }`, `transition lamp[Mood] -> Calm;`. In a type (`m: Mood` of a function, a field) its name is still the value, and the component converts to it.
  - Values: `Trip.Home`, `Trip.Waiting {till, 3}`; the entry of a scene can leave the enum out: `Trip: Home`.
  - Reading: the fields of a variant exist only where the variant is known. `match trip { Waiting(w) => ..., Waiting(&mut w) => ..., Home => ..., _ => ... }` (every variant or `_`; `Waiting =>` ignores the fields), `if let w = id[Trip.Waiting]`, `let w = id[Trip.Waiting] else { ... }`, `id[Trip.Waiting].ticket ?? 0`, `for id: entity, &mut w: Trip.Waiting` and the same term in a search or a group. A named query takes the whole machine (`E207`). Tests: `trip == Trip.Home`, `id.has(Trip.Home)`, `bind Trip != Trip.Home`. A plain `id[Trip.Waiting]` is `E306`.
  - `trip.age`: simulated time since the entry in the variant.
  - `transition id[Trip] -> Waiting {till, 3};` is deferred to publication. Requests are served in the order they were made; those of the hooks wait for the next wave and count toward the wave cap. Entering the active variant again is a restart: both hooks run and `age` starts again. A dead entity, or one without the machine, ignores the request. `id.add(Trip, value)` on an entity that has the machine is a transition. A machine cannot be saved (`E209`). Until the publication the entity still shows its old variant: do not pick the same entity twice in one system.
  - Hooks: `on enter Trip.Eating(id, e) { ... }`, `on exit Trip.Eating(id, e) { ... }` (`e`: the fields, optional). Order: exit with the old fields, switch, enter with the new ones. The first variant of an entity also enters. `despawn`, `despawn_tree` and `id.remove(Trip)` run the exit hook, so what an entity holds is always released. The row that a bound list removes does not run it.
  - A stage that lasts: `system Leave for (id: entity, trip: Trip) where trip == Trip.Home && trip.age >= 12s { ... }`.
- **Components with an end**: `id.add(Expires<Slowed>, {2200ms});`, of the [standard library](#standard-library-use-std).
- **Time**:
  - `time.delta`: monotonic duration since previous frame start (frame 1 from end of `Startup`; `0ns` pre-frame-1; `Shutdown` sees last frame delta or `0ns`). Sampled once at frame start and published before first work (invalidates dependent derives).
  - `time.elapsed`: simulation timeline (starts at `0`, advances by `time.delta`/frame); inside periodic phase/system = current deadline, else frame-start sim time.
  - `time.scale`: speed of the simulation, an `f32` that starts at 1. `time.scale = 0;` pauses, `0.5` slows down, from the next frame. It applies to `time.delta`, `time.elapsed`, cadences, delays and libraries. Systems without a cadence, input, interface and `when changed` still run. `time.spent` ignores it.
  - `time.spent`: wall time since the current frame started, sampled at each read. Use it to spread long work over frames. Always `0ns` under a virtual clock (`--ticks`), so budgeted work runs whole there.
  - `time.step`: constant cadence period inside periodic system/phase.
  - `time.dt`: `f32` seconds that this run covers: `time.step` with a cadence, else `time.delta`. A function takes it as a parameter (`E305`).
  - `time.since(Target)`: sim time since last deadline (or activation) of periodic system/phase.
- **Cadences (`every D`, positive const `duration`)**:
  - First deadline = activation + `D`. Catches up in deadline order; default max **8 steps** per system or periodic phase per frame (when earliest hits cap, later deadlines in same phase wait and carry over).
  - In a real-time graphics loop each due periodic phase gets its first step. Before each additional due step, the host defers it to the next frame if the elapsed wall time since frame start has reached the configured tick period. The deadline stays armed. Finite virtual ticks and non-graphics loops retain the count limit alone.
  - Pause/resume: evaluated at publications; deactivation clears pending deadlines; reactivation sets next deadline to `frame_start_sim_time + D`; pause+resume within one publication preserves deadline.
  - Ordinary phases have one indivisible cadence group slot (splitting via constraints is a compile error; internal `before`/`after` breaks deadline ties; publishes after each invocation).
  - Rendering interpolates the `Transform3d` poses that a periodic system or phase writes: each frame shows the world one period late, between the two last steps, for meshes, text, cameras, lights, surfaces and every descendant. Choose `D` for the simulation, not for the display. Do not blend poses by hand. ECS reads (`world_pose`, queries, `--state`) always return the last step.
    - Shown at once, without interpolation: poses written outside a cadence, new entities, and an entity that a step moves faster than 1,000 units per second along its own local position (a teleport).
    - Position and scale blend linearly, rotation along the shortest arc. Colors, sizes and other fields change at the step.
  - Combined `on changed(X) every D when Cond`: a due deadline with no pending change skips the body; a pending change persists.
- **Events**:
  - `event E(fields...)`, `emit E {...}` with the values of a record, by position or by name, and `emit E;` without any (buffers 1 batch/event type/publication), `on E[(e)] [as Name] [in Phase] [when Cond] [before/after ...]`.
  - Published after structural commands & transitions. Unordered producers -> unspecified batch order.
  - `when` evaluated at publication for whole batch (captured before guards; guards run in event-decl then handler-decl order; reached guard acknowledges `changed` queries even if false; guard writes immediate, guard commands/transitions/emits publish together after all captured batches route).
  - Within batch: events run sequentially (writes visible to next event; structural/transitions/emits wait for batch end; no interleaving). Handler emits form new batches (no recursion, no event count cap).
  - Omit the event binding with `on E { ... }` or `on E() { ... }` when the handler needs no payload.
  - Consumer queues share ref-counted typed batch; no consumers -> no buffer (arg effects/errors preserved). `E.subscribed` = compile-time `bool` (true if any handler exists, incl. filtered/entity-scoped).
  - **Pair filters** (first 2 fields are `entity`): `on Impact([hit,] a: CompA, b: CompB)`. Checked against published membership at `emit` (dead handles skipped). Distinct matches delivered forward then reverse (equal filters: forward only; identical handles: max once/sub). Filtered batches follow ordinary batches for guards.
  - **Entity-scoped** (event has `target: entity`): `on Hit[(hit)] { ... }` inside entity/prefab (`self` = target; prefab handlers before instance handlers; decl order; static targets compile-time match, shared templates use a private tag or a private record when capturing parameters; prefab handlers can read their own prefab parameters by value as initialized per instance, independent of later component writes; scene loop variables remain out of scope; scheduling clauses top-level only).
  - **Cross-phase**: defaults to `Update`; waits for next compatible pass/slot/tick; reads current world when handled; preserved in publication order; remaining batches freed after `Shutdown`.
- **Phases & Slots**:
  - Standard: `Startup` (once) -> `Update` (per tick) + custom `phase P [every D] [before/after Q]` -> `Shutdown` (once). `Startup`/`Shutdown` cannot be periodic.
  - Repeated phase: `phase Substep 4 times in Physics after Prepare before Keep` runs its whole graph several times in a row at one place of the phase `Physics`. The count is a literal or a `const`. Its systems say `in Substep`, and those of `Physics` can be ordered around it by its name. They share the cadence, `time.dt` and `time.step` of `Physics`. A repeated phase has no cadence and contains no other one.
  - Periodic phase runs entire graph per due deadline (systems inherit cadence; extra `every` rejected; catch-up cap applies to full steps).
  - Clause order: `as` -> `in` -> `for (...)` -> `every D` -> `when` -> `before`/`after` (repeatable).
  - Fixed slots per phase (no backward loops within a pass). Source order and shared access create NO ordering constraint; unordered work may run in any valid serial-equivalent order. Cyclic constraints or split cadence groups -> compile error.
  - Lifecycle: `initial world -> derivations -> initial entry hooks -> Startup -> ticks -> Shutdown`.

## 8. Parallelism, Optimizations, CLI & Diagnostics

- **Auto-parallelism**: results are those of running systems one after another in schedule order. Two mechanisms run them on several cores.
  - **Systems together.** Consecutive systems overlap when their data never meets. Data is a field of a component or resource, a range of a buffer proved by its indices, and the entities a query can reach. A system waits for an earlier one only when one of them writes what the other reads or writes. Queries reach different entities when their filters contradict each other, name two `exclusive` components, or ask for components that no initial entity, `spawn` and `add` of the program can ever put together. A lookup of another entity counts as reaching all of them. Neighbouring phases overlap too. This is decided at compile time.
  - Only a system that reads and writes values takes part. One that spawns, adds, removes, despawns, emits, transitions, prints, observes (`changed`, reactions, derives), has a guard, runs on a cadence or writes renderer data other than `Transform3d` and `Visible` runs alone, and the others wait for it. Writing a component that `changed` queries follow is allowed.
  - A small amount of work stays on one core, as does a machine with one core: no worker is woken.
  - **Row ranges.** The worker pool splits eligible scans into contiguous ranges of published archetypes. Small ranges run locally. A system with one scan is divided when each row writes only its own fields. The scan can follow exclusive relations (`Signal of DrivenBy`) as long as no row writes what another row reads from its target. Its setup must be effect-free and can run once per range; guards run before the split and publication after the join. The grain follows the estimated cost of a row. Inside systems that run together, idle cores take ranges of the large ones.
  - When several rows or systems fail, the error reported may differ from serial order. Render invalidation is combined at the join.
- **Explicit parallel loop (`parallel for i in start..end { ... }`)**: `u32` bounds eval'd once (empty if `start >= end`).
  - Forbidden (`E310`/`E315`): structural commands, `emit`, `transition`, `stop`, `print`/`println`, buffer structural ops (`clear/truncate/reserve`), `break`, `return`, mutating outer locals/non-indexed globals, or calling fns with those effects. A buffer declared in the body belongs to its iteration: every operation is allowed on it.
  - `Res.list.push(v)` on a global buffer is allowed in the body, not in a function it calls. The elements arrive in the order of the iterations, as in a serial loop. The loop cannot read that buffer, nor its `count`, nor have a `partition` (`E315`). The rows of a scan that workers share can push in the same way.
  - Direct `buf[i]` accesses are statically disjoint. A read-only reverse map can also prove exclusivity when every access to the written buffer uses `buf[if owners[base + row] == i { row } else { 4294967295u32 }]` with the same captured base. The sentinel may also be an immutable global with that value. A failed owner check gives an index out of range, so the program must not reach it.
  - A compact reverse map may use `owners[offsets[row] + count_ones(masks[row] & lower)] == i - start` in the same guard. Every access must use the same read-only tables and captured `lower` and `start`. Both lookups must use the returned row. Arithmetic and bounds checks retain their source order. The proof lasts for one dispatch. Reusing the tables across dispatches requires the caller to update them when membership or rows change.
  - Other indirect accesses to written buffers and dense query columns use per-element atomic generation stamps. Cross-iteration write-read or write-write conflicts trap with `N105`. Concurrent reads are allowed.
  - A buffer in a component (`m.points[i] = ...` through a query, `if let` or parameter borrow) is written only at the loop index itself. In that loop the written buffer has no other index, and its component cannot be passed to a function (`E315`). Other buffers of the component can be read anywhere.
  - Parallel loops cannot nest directly (E315).
  - `parallel for i in 0..n partition(rows, ends, dst) { ... }` orders conflicting iterations. Three distinct global buffers declare the partition. `rows: Buffer<[u32; W]>` has one record per iteration, with unused entries set to `4294967295u32`. `ends: Buffer<u32>` contains strictly increasing exclusive group ends ending at n (empty for n=0). Each non-sentinel row must be in bounds for dst and unique in its group. Validation proceeds in group and lane order before dispatch. Invalid ranges, ends or rows trap with N111 and duplicate writers with N105.
  - The tables and destination shape are frozen until join. All destination indexing must use `dst[rows[i][lane]]` directly. Never read a sentinel through dst: it is an index out of range. E315 rejects writes to the tables, unmatched indices and indirect calls accessing dst. Ordinary borrow restrictions prohibit escaping references. The proof covers only this loop, these tables and this destination. A native plan can be reused only for identical membership, group boundaries and destination length. Update the tables before dispatch after any relocation or ownership change. Writes to each destination row follow group order. Other parallel effects and checks retain the explicit parallel loop contract.
- **Reductions**: Auto-parallel reductions require proof of identical results across permutations incl. overflow/effects.
- **Stop & Execution**:
  - `stop;`: normal stop after current body/batch/tick -> `Shutdown` -> free world (`Startup`: skips ticks; `Shutdown`: no-op; `bind`: forbidden; SIGINT/SIGTERM: normal stop; fatal error: skips `Shutdown`).
  - Real clock: default tick period `16ms` headless / `4ms` native window (`--tick-period D` overrides); sleeps to next deadline; overrun starts ASAP with next deadline `+D`.
  - Virtual clock: `recs run file.ecs --ticks N --tick-period D` (exe accepts same flags): `N` frames with `time.delta = D`, 0 virtual compute time (`N=0`: init -> `Startup` -> `Shutdown`; virtual windows, no display/GPU, neutral input).
  - Scripted input: `--input "5:Space 10-40:Right 50:MouseLeft@480,300"` with `--ticks` (engine programs, exe accepts it). Steps are `TICK[-LAST]:ACTION`, ticks from 1, both ends included. A key also types its character in the text field that has the focus. A key or `MouseLeft|MouseMiddle|MouseRight[@X,Y]` is held for the range and released on the next tick; `Move@X,Y`, `Look@DX,DY`, `Wheel@DY` repeat each tick. Steps become events of the primary window, read by gameplay and UI. Windows open on SDL's offscreen driver; no GPU unless a screenshot is requested.
  - Screenshot: `--screenshot PNG` with `--ticks` (engine programs, exe accepts it) draws the primary window offscreen on the GPU once, after the last tick and before `Shutdown`. Needs SDL 3.4 and `VK_EXT_headless_surface`. A run without an open window fails.
  - State: `recs run FILE --state NAMES` compiles a `Shutdown` system that prints each comma-separated component, tag, `state` or global to standard output: up to 20 rows and the total per component. Arrays and opaque values print as `…`. Storage may differ from a build without it; behavior does not.
  - Inspector: `recs run FILE --inspect` adds a panel over the first `Window` of the scene, and `recs build FILE --inspect` keeps it in the executable. Drag its title bar to move it, its lower right corner to resize it and the lines between its panes to share the room; F1 or its close button hides it. It lists the components and tags that entities of the program can have, then its public resources, with a filter, and the entities of the chosen component, named by the program or else by their prefab. The names over the selected entity are its ancestors and open them. The title of a component folds it. Lists have no limit: only the lines in sight are written.
  - Scenarios: `recs play FILE SCENARIO... [--json] [--state NAMES] [--images DIR]` runs text files on one compilation of the program at `-O0`, each from its own start, and `--json` prints one line per file when it ends. A scenario that does not compile is reported and the others still run. One statement per line: `scenario "NAME"`, `requirement "TEXT"`, `step 16ms`, `given STATEMENT` (RECS, at the end of `Startup`), `input SCRIPT` (syntax of `--input`), `at N expect CONDITION` (RECS, once tick `N` is published), `at N image "SENTENCE"` (a PNG in `DIR`, `SCENARIO-IMAGE.png` numbered from 0; the report also tells the texts of the interface that are over each other, cut, out of their panel or too small at that tick, and how many words are shown), `end N`. The compiler checks statements and conditions. A scenario with `input` runs again without it, and at least one expectation must then fail. The status is 1 when an expectation fails.
  - Surfaces: `recs surfaces FILE [--json] [--ticks N] [--gap METRES] [--near X,Z] [--radius METRES] [--limit N]` lists the faces that share a plane, face the same way and overlap, which flicker on the screen.
  - Scene editor: `recs edit FILE` opens the scene full screen (`F11` leaves it), with the scene in the middle, the inspector on the right and four tabs on the left, each with a search: the entities as a tree, the prefabs and the components with their entities, and the resources. A button next to the search closes every open line. The handles between the panes resize them. Bodies of systems and handlers do not run, `bind` does, and the interface of the program is hidden.
    - The camera moves as with `FirstPerson`, whatever the scene: hold the left button and drag to look around, `W A S D` by their place on the keyboard, `Space` up, `Ctrl` down, `Shift` three times faster, the wheel forward. `F` brings the camera to the selection.
    - A click selects the whole object: the outermost prefab placed several times, else the nearest name or prefab. A double click goes one step inside it, and the next clicks stay at that depth. `Escape` goes back to what holds the selection, then selects nothing. The `Part` mode selects the exact piece. A box surrounds the selection, and the inspector tells how many copies a change reaches.
    - The arrows start from the middle of what the entity draws. Each one moves it along an axis of its parent, in steps of 0.01, or of 1 with `Ctrl`.
    - Every change of a component is written in the source file when the button is released or the value is applied, comments and layout kept: its value where the entity gives it, else a new line in the braces of the entity. A component added or removed is a line added or removed. One that comes from a prefab is overridden, never removed. Every entity made by the same line changes. A change of a resource writes the first value of its field, in its declaration.
    - Read only: a value that code computes (a loop variable, a parameter, a constant, `bind`), buffers, and what has no braces of its own in the source.
    - `Ctrl+Z` undoes, `Ctrl+Y` or `Ctrl+Shift+Z` redoes, in the scene and in the file, by the letters of the keyboard layout. Where that letter is also a key that moves the camera, a short press right after `Ctrl` is the command and a longer one moves.
  - Control: `recs run FILE --control FD` obeys lines read from the inherited descriptor `FD`: `pause`, `resume`, `step`, `pick`, `unpick`, `click X,Y`, `capture PNG`, `quit`. It answers on standard output with lines that start with `@control`. After `pick`, the next click names the entity under the pointer, the declaration that created it and its components. `--given SCENARIO` runs the `given` lines of a scenario first. A build without these options contains none of this.
    - The `state` of an `enum` component, and of a resource, changes by `transition`; the fields of the current variant follow it.
    - Text fields apply on Enter or on a click elsewhere, Escape cancels, and a refused value turns red. Dragging the handle or the letter of a number changes it at once within the bounds of its type, ten times faster with Shift and slower with Ctrl. Vectors share a row, and rotations show pitch, yaw and roll in degrees. An entity field opens the entity it names.
    - The crosshair of the title bar selects the object drawn under the next click in the game: the nearest ancestor that has a name, a prefab of the program or a listed component. A parent with more than 64 children is a scene, not an object. A second click on the object selects the part under the pointer. An entity without a listed component is scenery that the compiler fixed in place, and is read-only. The crosshair of an entity field sets the field to that entity, or to one of the list. The game does not get that click, and Escape cancels. Avatars answer with the box of their rest pose, dynamic meshes with their rest shape.
    - A buffer, or an array over 16 items, opens on its own. Items of a buffer can be added and removed.
    - Removing a component takes two clicks. "Add component" lists the others with what they hold: type to filter, then Enter or a click adds one with its default values and shows it. A component with a field that needs a value the panel cannot write is not offered. `Transform3d`, `Color`, `Visible`, cameras and lights of the listed entities can be edited, not added or removed. Fields set by `bind`, of an entity or a resource, and long arrays indexed by an enum or inside an item, are read-only.
    - Edits are ordinary writes and commands. While the panel is open a captured pointer is released, and the game gets no button or key while the pointer is over the panel and no key while a field has the focus. Storage may differ from a build without it.
  - Meshes: `recs mesh FILE ['Name(arg: value)'] [-o PNG]` prints size, triangles, vertices and bytes per level and the most expensive parts. The PNG shows four angles, then each level at its switching size, without a window. `recs check FILE --emit=meshes` prints the triangles as JSON. `--state` accepts mesh names, and `--explain` lists meshes with bytes and constant steps.
  - Warnings (codes in `W`) go to standard error and do not change the exit status.
  - Optimization & target: `recs run` and `recs build` default to `-O3`; both compile the program from its sources every time, through the same pipeline and without a cache. `-O0/-O1/-O3` behave identically except float accumulation rounding and indices, which only `-O0` checks (`N111`). Linux `x86-64-v3` (AVX2, FMA, BMI1/2, POPCNT): native exe default, `--emit=obj` (`.o` ELF + runtime), `--emit=llvm-ir` (`.ll`).
- **Diagnostics** (dest paths must differ from sources & build artifact):
  - `recs run FILE -O3 --profile PATH`: versioned JSON after `Shutdown`; host monotonic ns clock; buckets for Startup, first 64 frames, later frames, Shutdown; per catch-up step, handler batch, non-`inline` direct call site of a program function (library functions count in their caller); the measured cost of the probes is subtracted; inclusive/exclusive ns, exact buckets `<=7ns` then 4/power-of-2 capped at max, saturating `u64`, 64-level stack discard count; counters for commands, migrations, versioned updates, event rows, deliveries, scan candidates/rows, point probes, LLVM storage growth sites/bytes copied (excludes allocator realloc moves & peak live). Profiling runtime linked only when profiling.
  - Stages running partition loops also report `partition` with plan builds, validation and rebuild time (`maintenance_ns`), aggregate worker time waiting for a group to finish (`idle_ns`), largest group count (`max_chain`), and non-sentinel writers versus total row slots.
  - `recs build FILE -O3 --explain PATH`: versioned JSON of query/parallel/storage decisions, the reason each serial system has no row kernel or cannot run beside others, each run of systems with what every one waits for and because of which data (`systems`), pre-LLVM buffer checks/proven subscripts/indexed stores, partition count, ELF `machine` metrics (surviving symbols, addrs, sizes, calls/jumps to `inline` fns, `recs_fail` transfers, packed SSE FP ops, `decoded` flag; null if non-exe), LLVM vectorization remarks YAML (`unknown` if unavailable).

## 9. Native Engine (`use engine;`)

- **Math (`inline const`)**:
  - `Vec2(x, y)`, `Vec3(x, y, z)` (default 0): `+ -`, unary `-`, `*k`, `/k`, `dot`, `length`, `normalize` (0 -> NaN), `distance`; `Vec3` adds `cross`; plane helpers `from_xz(p, y)`, `to_xz(v)`, `heading(d)` (`atan2(d.x, d.y)`, yaw +Z->d), `rotation_y(a)`.
  - `Quat(x, y, z, w)` (default identity): `axis_angle(axis, rad)`, `q * r` (`r` then `q`), `q * v`, `conj(q)`, `look_along(fwd, up)` (-Z along fwd), `look_at(eye, tgt, up)` (identity if degenerate), `rotation_euler(pitch, yaw, roll)` (roll -> pitch -> yaw).
  - `sin_cos(a)` -> `SinCos(s,c)` (`f32`) / `SinCos64` (`f64`); `lerp(a, b, t)` (`f32/f64/i32/u32/duration/Vec2/Vec3/Quat/Color`, with `use ui;` also `UiPaint` and `UiLength`; `t` can leave 0..1, and `u32` and `duration` then stop at 0); `smoothstep(a, b, x)` (`t*t*(3-2*t)`, `t = clamp((x-a)/(b-a), 0, 1)`); `time_fraction(period: f64) -> f32`; `wrap_angle(a: f32) -> f32` (`[-π, π)`).
- **Scene & Primitives**:
  - Right-handed, +Y up, cameras/lights look down `-Z`. `Transform3d(position: Vec3, rotation: Quat, scale: Vec3 = {1,1,1})`: local-to-parent TRS without shear (component scale, `parent_q * local_q`, scale->rotate->translate offset; transformless node passes parent pose; detach keeps local).
  - Shorthands: `deg` suffix -> `f32` radians; `#RRGGBB` -> `Color(r,g,b)` (opaque sRGB bytes, default 255); scalar `scale`; 3-tuple `rotation` (`rotation_euler`); `look_at` (+Y up).
  - Prefabs: `Spatial` (exposes `Transform3d`), `Mesh3d : Spatial` (+ `Color` as `color`), component-base prefabs (`Window`, `Camera3d`, `DirectionalLight`, `PointLight`, `SpotLight`, `Water`, `ParticleEmitter`, `Trail`; direct `Camera3d` child of `Window` creates full-window `View`; cameras/lights/water/trails have spatial props).
  - Primitives (extend `Mesh3d`; query by prefab name selects mesh tag; absent `Color` = white; smooth curved shading, sub-0.5px cull, 5 levels of 64/32/16/8/6 sides switching at projected radii of 104/26/6.56/3.73 px, a ~0.5px silhouette):
    `Cube`/`BoxMesh` (1³), `Cylinder`/`CylinderMesh` (r=0.5, h=1 Y, flat caps), `Sphere`/`SphereMesh` (r=0.5), `Torus`/`TorusMesh` (R=0.375, r=0.125, Y-axis), `Cone`/`ConeMesh` (base r=0.5 Y=-0.5, tip Y=0.5), `TriangularPrism`/`TriangularPrismMesh` (XZ `(-0.5,-0.5),(0.5,-0.5),(0,0.5)`, Y `-0.5..0.5`).
  - `Visible(shown=true)`: hides its entity and every descendant (meshes, text, lights, FX; no shadow) while `shown` is false. Poses keep updating; absent = shown. Toggle the field instead of scaling to zero.
  - `Text3d(value, size=1, depth=0.1, color=white, align=Text3dAlign.Center, spacing=0)`: solid lettering facing local +Z, with spatial props. `size` is the em in local units (capitals are 0.729 high), `depth` the extrusion, `spacing` extra advance; `align` is `Left|Center|Right` on X. The capitals of the first line are centred on the origin; `\n` starts a line 1.2 em lower. All fields are editable. One instance per visible glyph over shared embedded glyph meshes.
  - `Billboard(upright=true, facing=Quat {})`: after `Update`, turns local +Z toward the camera of the first view, through its parents. `upright` turns about world Y only; `facing` is applied first. The engine owns `Transform3d.rotation`.
- **Lighting, Shadows & FX**:
  - `RenderLayers(mask: u64 = 1)`: filters view/mesh/light/shadow matches.
  - `DirectionalLight(color=white, intensity=1, priority=0, shadows=false, ambient=0.25, shadow_distance=64, ambient_sky=white, ambient_ground=white)`: shines `-Z`; view picks max priority (tie: asc handle); linear ambient in `[0,1]`, times a color that goes from `ambient_ground` on surfaces that face down to `ambient_sky` on those that face up (empty selection -> base color); 2 cascades at `0.25*d` and `d` (camera-distance based, clipped to far, fades last 10%).
  - `PointLight(color=white, intensity=1, range=6, priority=0)` & `SpotLight(+ outer_angle_degrees=60, shadows=false, volumetric=0)`: ignore scale; falloff `(1 - d²/range²)²`; spot inner angle = 80% outer; `volumetric` in `[0,1]` draws <=4 beams/view (midpoint scattering to opaque depth, no shadow sampling).
  - Local light budget: <=256/view; ranked by desc priority -> `max_linear_rgb * min(1, range²/cam_dist²)` -> stored entities (asc handle) before compact copies (template leaf, loop index). Shadows: 1 directional + <=2 spots/view; `NoShadowCast` excludes caster.
  - `Bloom(color=white, intensity=1)` (`[0,16]`): on mesh entity; post-depth view halo (0 disables).
  - `Water`: XZ rect (abs world X/Z scale), world Y disp; `shallow_color=#48dad2`, `deep_color=#1588b3`, `foam_color=#d8fffa`, `wave_height=0.04` (>=0), `wave_length=2` (>0), `wave_speed=1` (rad/s), `foam_width=0.08` (>=0, 0 disables); flat tones and a net of light on the crests from one repeating tile, shallows and foam from the opaque depth behind the surface (walls and hulls included); shared world wave field; disp fades 4–8 wavelengths horizontally. Overlapping sheets are each shaded in full: use one large sheet.
  - `Fog(color=white, density=0.01, height=0)`: fades the scene, its bloom, water, particles, trails, beams and the clear color into `color`, by distance. `density` is per world unit at the Y of the entity. With `height > 0` it is divided by e every `height` units above (and grows below), which gives the sky a gradient; `0` keeps it even. Only position matters. A view uses the visible fog of its layers with the lowest handle. `Water` then reflects `color` at grazing angles. Costs one full-screen pass, nothing in programs that cannot hold a `Fog`.
  - `ContactShadow(radius=0.6, strength=1)`: darkens corners and the foot of solids that touch, from the depth of each view of its layers. `radius` (>0) is how far a solid hides the light, in world units; what is under 1.5 pixels is skipped. On any entity, for example the sun. Lowest handle wins. Costs small passes on a grid of 2 to 4 pixels per cell, by the height of the view, and one full-screen pass, nothing in programs that cannot hold one.
  - `ParticleVolume(count=1000, velocity=0, turbulence=0, size=0.05, stretch=0, color=white, opacity=1, glow=0, follow_view=false)`: fills the box of the entity (world scale) with up to 1,048,576 soft particles that drift and wrap around. The GPU computes each one from the simulation clock: no particle is an entity and the CPU cost does not depend on `count`.
    - The volume sums its drift, so a new `velocity` changes the motion without a jump. `turbulence` is the size of the sway in world units. `stretch` draws a streak over that many seconds of motion. `glow` goes from lit by the scene (0: ambient, sun and local lights, no shadow) to `color` itself (1).
    - By default particles and `velocity` follow the pose of the entity. `follow_view: true` centers the box on each camera, `position` becomes an offset, rotation is ignored and particles keep their place in the world.
    - `ParticleShelter` is a `Spatial` box (tag `ShelterBox`) without particles. A volume uses the 16 nearest to the camera among those that touch it and share a layer.
    - No collision, no state per particle. Use `ParticleEmitter` for smoke and `SpawnParticleBurst` for impacts.
  - `ParticleEmitter`: camera-facing soft plume; abs world Y scale, ignores rot; `color=white`, `lifetime=4s` (>0), `drift_x=0`, `rise=0.6`, `drift_z=0`, `spread=0.25`, `size=0.16`, `end_size=1` (all >=0), `opacity=0.45` (`[0,1]`), `duty=1` (`[0,1]`); deterministic age from sim time + entity.
  - `emit SpawnParticleBurst {ParticleBurst {position: p}};` starts a world-space burst at publication. Defaults in seconds and world units are `count=12, velocity=0, spread=1` (per-axis speed), `acceleration=0, lifetime=0.4, color=white, size=0.1, end_size=0, opacity=1, layers=1`. The 65,536 active particle budget rejects whole bursts in publication order and reports drops at shutdown.
  - `Trail`: `color=white`, `lifetime=2s` (>0), `spacing=0.12` (>0), `width=0.1`, `end_width=0.7` (>=0), `foam=false` (horizontal froth + nearby `Water` wave disp); <=32 distance-spaced points; jump `>=32*spacing` resets.
  - `Avatar(model: AvatarModel)`: draws a character exported by mz2 at the entity's `Transform3d`, standing on its origin and facing +Z. Scale must be nonnegative. `Animator(clip: AnimationClip, speed: f32 = 1, offset: f32 = 0, fade: f32 = 0.2, loop: bool = true)` plays a motion on it; every clip fits every model. A different `clip`, `offset` or `loop` starts at `offset` seconds and blends from the previous motion over `fade` seconds. A change of `speed` keeps the phase. A clip that does not loop holds its last frame. Without an `Animator` the character keeps its rest pose. Motion follows the simulation clock.
  - `AvatarModel` (`.rchar` v6, including the ink contours and hair tones of the studio, fitted arm contact volumes and per-LOD pose and normal corrections) and `AnimationClip` (`.ranim` v1) are opaque, copyable values written as path literals under the `AudioClip` rules: relative to the source file, no interpolation, validated by the checker, deduplicated and embedded in the executable. Avatars honor `Visible`, `RenderLayers` and `NoShadowCast`. They ignore `Color` and `Bloom`. A program with avatars needs a GPU with BC texture compression.
  - Transparency: no opaque depth write/shadows; `Water` sheets sorted by asc world center Y (no per-pixel sheet sort), then `Trail`s.
- **Windows, Views & Input**:
  - `Window(title="RECS", width=960, height=540, clear={18,22,32}, close_on_request=true, relative_mouse=false, fullscreen=false)`: w/h > 0 & fits `i32`, no NUL in title.
  - `Camera3d(fov_y_degrees=60, near=0.1, far=1000)`: `0 < fov < 180`, `0 < near < far`; uses view physical px, ignores scale.
  - `View(x=0, y=0, width=1, height=1, order=0, layers=1, enabled=true, overlay=false)`: relation Window->Camera; normalized `[0,1]` top-left rect, rounded down to px (empty skipped); draws asc `order` then asc camera handle; independent depth + window clear. With `overlay`, what earlier views drew stays behind, without glow: a tool or a held object in front of everything. Missing required comp makes view dormant.
  - `world_pose(id)` composes live ancestor transforms. `project_to_view(window,camera,point)` returns logical top-left coordinates, signed depth and `ProjectionState` (Visible, Outside, Behind, Unavailable). Pass the camera twice for canvas coordinates. Visibility covers the frustum only.
  - `CameraCanvas(width=960, height=540, layers=1, refresh=0ns, clear=#121620, resolution_scale=1)` on Camera3d sets the logical aspect and shared texture. Zero layers gives UI alone. Refresh limits scene updates. Each `Cube` can display a camera via `(CameraDisplay, cam): {face: CubeFace.PositiveZ, interactive: true}` (defaults, ±X/Y/Z local faces). Content fits centered. Recursive faces show the base material.
  - Validation errors: non-finite render/light/FX floats, zero/non-finite quat, negative intensity, `shadow_distance <= 0`, `range <= 0`, spot angle outside `(0,180)`, bloom outside `[0,16]`. Zero scale axis draws nothing.
  - Read-only snapshots: `WindowInput(focused, x, y, dx, dy)` (logical px), `WindowSize(width, height, pixel_width, pixel_height)`; `window_input(w)` / `window_size(w)` zeroed if absent.
  - Set `Window.fullscreen` to request desktop fullscreen, or clear it to restore windowed mode. Changes can be asynchronous. Use `window_size` for the actual dimensions. Games can bind `Key.F11` to toggle this property.
  - Set `Window.relative_mouse` to capture the pointer while focused. SDL hides the cursor and provides unrestricted motion through `dx` and `dy`. Mouse events remain available to game input and bypass UI hit testing until capture ends.
  - `Key` names every physical key by its position on a US keyboard: `A`–`Z`, `Digit0`–`Digit9`, `F1`–`F12`, `Enter Escape Backspace Tab Space`, punctuation (`Minus Equals LeftBracket RightBracket Backslash Semicolon Apostrophe Grave Comma Period Slash IntlBackslash`), `CapsLock Insert Home PageUp Delete End PageDown Right Left Down Up`, `Numpad0`–`Numpad9`, `NumpadDivide/Multiply/Minus/Plus/Enter/Period`, and `Left`/`Right` + `Ctrl Shift Alt Super`. `recs run --input` accepts the same names.
  - `key_down/pressed/released([win,] Key.X)` (1-arg uses primary = earliest open window, ties by query order); `mouse_down/pressed/released(win, MouseButton.X)`. `scene_down/pressed/released(win, MouseButton.X)` and `scene_wheel(win) -> f32` answer only for what no UI control took: a press that begins in the scene stays there until its release. Absent window -> false; press+release same tick both true; key repeat != press; focus loss releases held keys/buttons.
  - Host polls/publishes input pre-tick (shared across periodic steps), syncs native windows post-`Startup` and post-tick (<=1 swapchain submit/window/tick; minimized skips). `WindowCloseRequested(win)` emitted pre-tick (deduped); end-of-tick removes `Window` if `close_on_request` holds; closing last window stops app unless a live entity has `KeepAlive` (after first window opens). Linux requires SDL3 >= 3.2 + Vulkan.
- **Audio** (`use engine;`):
  - `AudioClip` is an opaque, copyable native value backed by a 32-bit ID. A path literal in an `AudioClip` context resolves relative to the file containing the literal, including imported modules. Literals cannot interpolate. The checker validates mono or stereo 16-bit PCM WAV files at the literal. Builds deduplicate resolved paths, resample to 48 kHz, and embed read-only PCM in the executable.
  - `event PlaySound(clip: AudioClip)`: each published event triggers an independent one-shot in publication order, including during `Startup`. Mono plays on both channels and stereo retains its channels. The native consumer makes `PlaySound.subscribed` true. Playback needs neither a window nor a listener.
  - `struct SpatialSound(clip: AudioClip, loop: bool = false, gain_db: f32 = 0)` plays while its entity has `Transform3d`. The source follows its world pose through parent motion and reparenting. Removing either component or despawning fades playback out over 5 ms. A gain change preserves phase. A different clip or loop flag restarts playback. A finished one-shot stays finished until restarted.
  - `tag AudioListener()` selects listening entities that also have `Transform3d`. The lowest live handle wins. Spatial clips advance silently without a listener. Spatial stereo is averaged to mono. Gain is full through 1 world unit and falls linearly to zero at 30; the listener's right axis controls equal-power stereo pan. Gain changes ramp over 5 ms. Out-of-range and budget-evicted sources continue virtually on the audio sample clock.
  - The host publishes the first spatial scene after `Startup` and applies subsequent ECS changes before drawing. The mixer uses 64 one-shot slots and 64 spatial slots. It counts rejected new one-shots when full and selects spatial voices by attenuated gain, breaking ties by ascending entity handle.
  - SDL3 opens a stereo float 48 kHz stream on the first request. The callback mixes blocks of up to 256 frames while the host maintains ECS poses. Device failures are logged once and the program continues. Audio-only executables link SDL3 independently of graphics. An executable without either playback path omits the audio runtime and clip data. Buses, streaming, effects, and adaptive music are outside this API.
  - See [one-shot playback](../examples/audio/play-sound.ecs) and [a moving source](../examples/audio/spatial-sound.ecs).

- **Field animation**: `Tween` and `Play` of the [standard library](#standard-library-use-std).

### Standard library (`use std;`)

The files of [`std/`](../std/std.ecs) are RECS code inside the compiler. They follow the rules of a library: the names of the game go first, and `std.Tween` always reaches the one of the library. What a program does not use costs nothing. `std` imports `engine`.

- **`Tween<F>(to, over, ease = Ease.Linear, delay = 0ns, repeat = 1, back = false)`** moves the field `F` of its entity from its value to `to`, then leaves: `id.add(Tween<Transform3d.position>, {to: {4, 0, 0}, over: 300ms, ease: Ease.Out});`. `F` can be a whole component, `Tween<Color>`.
  - The start is read after `delay`. `over: 0ns` sets the value at the next `Animation`. `repeat: 0` never ends. With `back`, each time also returns to the start, in the same duration.
  - `F` has any type with a `lerp(a, b, t: f32)`, also one that the program declares.
- **`Play<F, K>(delay = 0ns, repeat = 1)`** gives the field `F` the values of the track `K`, then leaves: `id.add(Play<Transform3d.scale, Pulse>);`.
- **`Settled<F>(target)`** is sent when a motion of `F` ends by itself.
- `Ease` is `Linear`, `In`, `Out`, `InOut` (quadratic), `Smooth`, `Elastic`, `Bounce` or `Step`.
- A motion is a component: `remove` stops it where it is, a query finds it, and it leaves with its entity. Adding it again starts again. When a motion begins, the older ones of the same `F` leave. A field and a part of it (`Transform3d.position` and `Transform3d.position.x`) do not know each other, and two motions of one field that begin in the same tick both run.
- Fields move in the phase `Animation`, after `Update` and before the interface and the picture.
- **`Expires<C>(left)`** removes the component or tag `C` from its entity when the time has passed, and leaves with it: `id.add(Slowed, {0.5}); id.add(Expires<Slowed>, {2200ms});`. An entity can be written with both. The time is any `duration`, so each entity can have its own.
  - Adding `Expires<C>` again gives another end, and removing it keeps `C`. Adding `C` again keeps the end. When `C` was removed by hand, `Expires<C>` leaves at the next tick.
  - `id[Expires<Slowed>].left ?? 0ns` is the time that remains. **`Expired<C>(target)`** is sent when the end comes by itself.
  - Ends come in the phase `Ends`, before `Update`: a system of `Update` never sees a component whose time has passed.
- **`Paused`** is a tag: the motions and the ends of its entity wait until it leaves. It does not reach the children. `time.scale = 0` stops everything.
- **Order of a buffer**, by a field of its elements, `sort<Item.cost>(&mut list)`, or by the elements, `sort<u32>(&mut list)`. The field is of a type with `<`.
  - `sort<F>(&mut list)` goes from the smallest and `sort_down<F>(&mut list)` from the largest. Equal elements keep their order.
  - `push_min<F>(&mut heap, item)` and `pop_min<F>(&mut heap) -> F.Owner` keep a binary heap in a buffer: `heap[0]` is the smallest, and `pop_min` takes it out. The buffer must not be empty. Use the same `F` for every operation on a heap.

## 10. Retained Window UI (`use ui;`)

Native deps: SDL3 (windows, input), Vulkan 1.3 with push descriptors, `multiDrawIndirect` and `shaderDrawParameters` (rendering, loaded when the first window opens), PangoCairo (text), Cairo (icons), GdkPixbuf (images), Linux `atk`/`atk-bridge-2.0` (AT-SPI). Omitted if only `use engine;`. Layout rules: [rfc-ui.md#5-values-and-box-model](../rfc-ui.md#5-values-and-box-model).

- **Camera UI** — A transparent `CameraRoot` under a camera with `CameraCanvas` draws after that view, before the next view and window UI. `UiWorldAnchor(camera, target?, point, offset)` places an absolute child at a projected world point or target position plus point, then applies a pixel offset. Out-of-view anchors collapse. Window controls precede camera controls and visible interactive cube faces. Mouse capture and drops stay within the source canvas.
- **Nodes & Tree**: `Root` (direct `Window` child, fills viewport w/ theme canvas; `#00000000` for 3D overlay; missing window link = inactive). Containers: `Node`, `Column`, `Row`, `Stack`, `Panel` (decorated column + `actions` slot). Leaves: `Text`, `Heading` (`Title`/`Section`), `Image` (`source` relative to entry file; `fit`: `Contain`/`Cover`/`Fill`/`Native`; missing = 0 size), `Icon` (Lucide `name: IconName`, `size` default 20, inherits foreground, `IconName.None` empty; tree-shaken unless int cast), `Badge` (`Neutral`/`Success`/`Warning`/`Danger`), `Progress`, `Separator`.
  - Ops: `reorder(child, idx)` (0-based, clamped), `root.despawn_tree()` (queues published descendants before parent).
- **Values & Layout**: `UiLength` (px, `50%`, `percent(p)`, `Auto`, `None`); `UiPaint` (`#RRGGBB` alpha 255, `#RRGGBBAA`); unqualified UI enum variants. Border-box sizing; margins outside; 1/2/4-edge shorthand (all / V,H / T,R,B,L); radii TL,TR,BR,BL; gap uniform or `{row, col}`; border `{widths, paint}`; shadow `{x, y, blur, paint}`. Min beats max; negative margins/offsets allowed; nonnegative clamped; opacity `[0,1]`. `UiFont` (16px, normal, word-wrap, `family`/`language`/`text_direction`) & `UiForeground` inherit. Hidden keeps layout; collapsed = 0 size/gap; `shown: cond` (`bool`, `bind` too) is `visibility` that collapses when false; overflow clips rounded inner border.
  - Read-only outputs: `UiLayout` (border/content rects, baseline, content extent), `UiClip.chain` (0 = none). Draws after 3D views by asc `z_index` then sibling order; subtree group compositing; DPI & edge snapping at paint.
- **Slots, Bindings & Themes**:
  - `slot children` / `slot actions` (populated by `actions { ... }`, no entity created; inherited, unique names; caller-scope args, physical parent paths; default appends).
  - `bind expr` on a UI prop follows the rules of bound fields in section 4 (pure like `bind`; runs pre-layout; local init overrides inherited bind; writing owned bound dest = error; no cycles; cannot read `UiLayout`/`UiClip`).
  - **Frame order**: `host input -> Update -> Animation -> bound 3D fields -> UiCollectionInputs -> UiCollections -> UiBindings -> state/layout -> present`.
  - Themes: `UiDark` (default), `UiLight`, custom `UiTheme` via `ui_theme(palette, typography, metrics)`. Nearest scope wins; explicit props override recipes; explicit text props survive theme scopes. State precedence per paint field: `checked/selected -> invalid -> hover -> focus_visible -> pressed -> disabled` (local state block overrides `background/color/opacity/outline/shadow`; focus outline takes 0 space).
- **Controls, Routing & A11y**:
  - `hit`: `Auto/SelfOnly/Children/None/Both` (decorative passes through). Uses prev layout/stacking/clips; capture keeps drags (Esc/removal/disable/focus-loss cancels).
  - Cursor: the mouse shows a resize cursor over the divider of a `SplitPane` and a text cursor over a `TextInput`.
  - Sync hook: `fn route_ui(record: &UiDispatch) -> UiResponse` (`Capture -> Target -> Bubble`; return `stop_propagation` / `prevent_default`).
  - Controls & events: `HoverEnter`/`HoverLeave`, `Click(target, pos, button)`; `Button` (`Secondary/Primary/Quiet/Danger`, `density`: `Regular/Compact`, `icon` before the label, optional children) -> `Activate(target)`; `Checkbox` (`UiCheckStyle.Box`) / `Switch` (`UiCheckStyle.Switch`, >=48px right pad, `accent`) -> `ToggleRequested(target, checked)`; `Slider` (`min/max/step`, Left/Right) -> `SliderRequested(target, value)`; `SliderField` (a `Slider` with `label`, its value with `unit`, or as `text`, and − / + buttons; `min..max` is the usual range, not a limit: the buttons go past it by `step` and the track then opens one more range, so a program clamps only what it must; the request targets the field); `Button.selected` shows the choice of a group in the accent of the theme; `Swatch` (a `Button` whose `background` is the color to choose, ringed when `selected`); `Field` (1 control, `label/description/error`, nonempty error = invalid); `TextInput` (1-line, controlled `value`, `EditRequested(target, value)`, Pango cursors, IME, Shift-select, Ctrl/Cmd A/X/C/V/Z/Y); `Select` (controlled `selected: u32`, unique `Option` keys, static dup compile error / dynamic check, flips above/scrolls, `OptionRequested(target, key)`); `Menu`/`MenuItem` (`Activate`); `Dial` (a round `Progress`, clockwise from the top, `color` over `background`, children in the middle, the border width sets the band); `Tooltip` (500ms hover/focus, ignores hits); `Modal` (`open`, `title`, `content`/`actions` slots, scopes input/focus, restores focus, Esc -> `DismissRequested(target)`); `Tabs` (`selected: u32`, none beyond the last; `variant`: `Line` underlines the chosen tab, `Segmented` raises it in a track; `fitted` shares the whole width; tabs that do not fit go to the next line; `TabRequested(target, index)`; `Tab` (`label`, `icon`, optional children) collapses inactive; themes style them with `UiStyles.tabs`); `SplitPane` (`first`/`second` slots, minima, axis, initial fraction; a 1px line, 3px under the pointer, in an 8px divider; drag/8px arrows, double click gives the initial fraction back, proportional fallback); `TreeView`/`TreeItem` (`TreeSelectionRequested(target, item)`, arrows nav/toggle); drag-drop -> `Dropped(target, destination)` on origin.
  - `Control(bind: place) { ... }` shows a place and writes it on each request, for `Switch`, `Checkbox`, `TextInput`, `Select`, `Tabs`, `Slider`, `SliderField` and the prefabs based on them: `SliderField(bind: Design.front) { label: "Front width" unit: "mm" }`.
    - A place is a mutable global or a persistent field, then fields and elements: `Design.figure[n]`. Loop variables and prefab parameters can be indices (at most three). The type is declared: `bool` for a switch, `string` for a text, an enum for a `Select`, which gets its options when it has none, an enum or a `u32` for `Tabs`, in the order of the tabs, and any number for a slider, rounded for an integer.
    - `picked[Cord].size` goes through a component of an entity, which can change. While the entity has no such component, the control is `disabled` and shows nothing. The component can hold buffers: a `bind` or `bind` may ask whether it is there and read its other fields, not the contents of a buffer.
    - A handler of the program for the same request runs after the write.
  - Focus: Tab/Shift+Tab, Arrow/D-pad via `focus_left/right/up/down` then nearest center; Space/Enter/South activates on release; `accessible_name` overrides label; F12 logs inspector diagnostics.
- **Scrolling & Virtual Query Children**:
  - `Scroll` (1 child; `vertical=true`, `horizontal=false`, `offset_x`, `offset_y`; unused wheel bubbles; focus reveals).
  - Static UI query loop: `for id, item[, tgt] in Q [key (id, tgt)] [order by field] { ... }` (1 root/iter, source first, reads via `bind`/handler, attaches read-only `UiRowSource(source, target)`). Key includes generation; default order = index then gen; `order by` string UTF-8 / numeric `f64` + key tie-break; live key preserves row across moves. Errors: multi-dim targets, ambiguous/dup live keys, self-populating queries.
  - `VirtualList` (1 query group, definite height, positive literal `row_height`, `overscan=2`, case-sensitive substring `filter` on string sort key, `descending`): realizes `[floor(y/r)-k, ceil((y+h)/r)+k)` clamped; pins focused/captured; preserves scroll anchor on above-viewport insert; Arrow/PgUp/PgDn/Home/End nav.
  - `Table`: fixed header + virtual viewport (`overscan=3`, default `row_height` = theme control height, unique source per `TableRow`, controlled `selected` handle, `SelectionRequested(target, source)`).

### Local persistence (`use persist;`)

```ecs
use persist;

settings Audio {
    master: f32 = 0.8 range(0.0, 1.0) step(0.05) label("Volume"),
    muted: bool = false,
}
profile Player { wins: u32 = 0 }
struct Stack(item: u32, quantity: u32)
struct Chest(opened: bool = false)
save Adventure {
    bag: Buffer<Stack> = [],
    coins: u64 = 0 renamed("gold"),
    persist Chest.opened;
}
dock { Persistent: {id: "dock"} Chest: {} }

system Start in Startup {
    if save.exists("main") { save.load("main"); }
    else { save.create("main"); }
}
on SaveCreated {
    Adventure.bag.push(Stack {1, 3});
    save.commit();
}
```

Group names are program-wide. Each `Group.field` is a mutable global with an explicit type and constant initializer. Ordinary assignments, borrows and buffer operations apply. Settings accept booleans, integers, floats, durations, enums and strings. Profile and save fields also accept plain records, fixed arrays and buffers of plain elements. A record of a `save` field can hold strings and such buffers, at any depth of records. Entity handles, and strings or buffers inside the elements of a buffer or array, cannot be persisted.

A numeric `range(min, max)` requires a default in range and clamps assignments. The optional UI metadata comprises positive `step(n)`, `label("…")` and `description("…")`. A final `renamed("old")` keeps the original field key within the group. With `use ui;`, declare the group before a `SettingsPanel(Audio) {}`. `Switch(bind: Audio.muted) {}` is one control, see section 10. The panel generates controls for bool, string, enum and numeric fields. Sliders use f32 values.

Settings are shared by all profiles. The selected profile (initially `default`) and settings load before Startup. Each profile has an independent slot catalog. One slot can be active. A save group participates in every slot. `persist Component;` selects all supported fields and `persist Component.field;` selects one. They apply to static entities carrying that component and a unique nonempty `Persistent.id`. These entities may be changed, moved between tables or despawned by commands. A despawned entity is saved with its initial values and is not recreated by a load. Loading replaces selected fields, uses defaults for missing fields and leaves unselected data intact. Closing resets selected data to initial values.

`persist Resource;` saves the fields of a resource and `persist Resource.field;` saves one, without `Persistent`: `save Career { persist Calendar; persist Weather.wind; }`. A load, an undo and a redo write them, and a new slot has their first values. The fields take the types of persisted group fields: text and buffers of plain elements are allowed, entities are not. `persist Resource;` skips bound fields. A state cannot be selected (`E209`).

`persist Relation;` saves the pairs of a relation, with their data. An end of a saved pair is a top-level named entity of the scene, which needs no component or `Persistent`, or a spawned instance of a saved prefab. A pair with any other end is neither saved nor removed by a load. A static entity is saved under its name, so renaming it breaks its saved pairs. A load, an undo and a redo replace all the saveable pairs of the relation. A new slot has the pairs declared by the scene. The data can hold numbers, booleans, enums, structs and saveable entities, but no text or buffers. The pairs are gathered again only in a tick that changed the relation.

`persist Prefab;` saves the spawned instances of a prefab:

```rust
struct Hire(face: i32 = 0, xp: i32 = 0)
prefab Cook : Spatial { Hire }
save Career { persist Hire; persist Cook; }
on SaveCreated { spawn Cook { Hire: {face: 3} }; }
```

An instance keeps its components that a group selects whole, own or inherited from a base prefab. Such a component can hold `string` fields and buffers of plain elements, and name an `entity`, also in a nested record. A name follows a saved instance across a load or a step. Any other entity comes back as one that does not exist, so test it with `if let`. Text inside a nested struct, array or buffer, and entities inside arrays and buffers, are refused (`E209`).

`create`, `load` and `close` despawn the living instances with their descendants, then spawn those of the slot with the default parameters of the prefab, before `SaveCreated`, `SaveLoaded` or `SaveClosed` is delivered. `undo` and `redo` keep the instances that remain: they write the components that differ, so handles stay valid, and only spawn or despawn the others before `SaveRestored`. Other components and relations take the values of the prefab, so attach the instances from their saved fields. A scene cannot declare an instance of such a prefab. Changes are read once per tick after `Update`, from the instances that changed.

| API | Effect |
| --- | --- |
| `settings.begin()`, `apply()`, `cancel()` | Preview edits, commit them or restore all pre-preview values. A second begin leaves the original preview intact. Shutdown cancels an open preview. |
| `settings.reset(Group)`, `reset_all()`, `flush()` | Restore defaults for one or all groups, or request an early write. |
| `profile.create(id)`, `select(id)`, `delete(id)`, `flush()` | Create and select a profile, switch profiles, remove an inactive profile from the catalog, or flush the current profile. |
| `save.create(id)`, `load(id)`, `commit()` | Start a dirty slot at defaults, restore a checkpoint, or request a snapshot at publication. |
| `save.close()`, `discard()`, `delete(id)` | Close a clean slot, close even with unsaved edits, or delete an inactive slot. |
| `save.copy(id)` | Continue the active slot under a new id. The new slot is dirty until its first commit; the old one keeps its last checkpoint, without the unsaved edits. `SaveCopied` follows. An existing id fails. |
| `save.mark()`, `undo()`, `redo()`, `forget()` | End a step, go back one, go forward one, or drop all steps. A mark without a change since the last one adds nothing. Edits without a mark belong to the step that `undo` leaves. `SaveRestored` follows `undo` and `redo`. |
| `save.autosave(interval)` | Schedule dirty checkpoints using monotonic elapsed time. The default `0s` disables autosave. |
| `profile.count`, `save.count`, `profile.at(i)`, `save.at(i)`, `save.exists(id)` | Sorted catalogs include the active slot before its first commit. A zero-based u32 index outside the catalog returns an empty string. |

Read-only status includes `settings.editing`, `settings.dirty`, `profile.ready`, `profile.current`, `profile.dirty`, `save.active`, `save.current`, `save.dirty`, `save.saving`, `save.progress` (capture fraction), `save.undo_count` and `save.redo_count`. Steps cover the fields of `save` groups and the instances of saved prefabs, not the components of static entities. They hold only what changed, and drop the oldest beyond 16 MiB. Use events to sequence operations. At publication, the last profile command runs before the last slot command. Update dispatches `ProfileChanged`, `ProfileFailed(message)`, `SaveCreated`, `SaveLoaded`, `SaveCompleted`, `SaveClosed` and `SaveFailed(message)` for the recorded results. A dirty active slot blocks replacement and profile switching. A commit during another write can fail with `Busy`. Shutdown drains accepted writes and flushes settings and profile edits. Uncommitted slot changes are discarded.

Set `id = "studio.game"` under `[game]` in the closest `recs.toml` for stable storage across builds and moves. Without an ID, development storage follows the canonical entry path. Game, profile and slot identifiers accept 1–128 ASCII letters, digits, underscores, dots or hyphens and cannot start with a dot. See [storage and schema tools](persistence.md).

## 11. Compilation & Guarantees

- **Closed-world AOT**: Component/tag/relation layouts, offsets, cleanup/migration plans and hook lists are compiled ahead of time (no runtime type registry). Unused services are omitted (preserving arg effects/errors). Archetype tables bind columns & table-invariant filters outside hot loops for contiguous slice scans; dynamic handles use table column maps; field splitting and shared typed kernels allowed; compact mutable groups derive handles/internal targets from slot range + template offsets, allocating only sparse mutation pages and location/generation exception tables.
- **Guarantees**:
  - Static checks where provable, deterministic runtime checks otherwise (valid borrows, no implicit string copies, no stale entity access, no cyclic schedules/derivations, no impossible queries). Reactive feedback is only checked statically.
  - Unconstrained work order and entity/pair traversal order are unspecified (including on virtual clock). Between ordered producers, events follow publication order; within a batch, emission order.
  - Any runtime error halts immediately with diagnostic; prior writes and published effects are NOT undone.
  - Only transition waves are capped per publication (default 1,024); no cap on events, reactive rows, derivations, or hooks.

## 12. AI Authoring Rules (DOD & Idiomatic RECS)

Always design for archetype locality, auto-parallelism, and zero wasted per-frame work.

### Mandatory Patterns vs. Anti-Patterns

| Rule | Do (Idiomatic DOD / RECS) | Don't (Anti-Pattern) |
| --- | --- | --- |
| **Hot/Cold Split** | Keep hot structs tiny & numeric (`Position`, `Velocity`); put `string`/UI/metadata in separate cold components. | Monolithic "God" structs mixing floats, flags, and strings. |
| **Tags over Booleans** | Model states/filters as `tag Frozen()` + `!Frozen` in queries (zero branch, archetype-level skip). | `struct Unit(frozen: bool, active: bool)` checked inside `for` loops. |
| **Dense Scans over Pointer Chasing** | Split logic into focused systems with `&` / `&mut` queries (enables row-range parallelism, SIMD). | Nested `e[Comp]` random lookups inside hot `for` loops when a query or `Comp of Rel` works. |
| **Zero-Overhead Lookups** | Use `[T; Enum]` and `query` `local` dense columns. | External entity-to-index lookup tables. |
| **Declarative Scenes** | Build static worlds/grids with `prefab`, `const` params, `with`, and scene `for` loops (enables compact templates). | Spawning static grids in `Startup` loops. |
| **Meshes** | Write what does not move alone as parts of one `mesh` per object. | Trees of 30 primitive entities per prop, or one mesh for a whole building. |
| **Reactivity & Strings** | Put formatting/derived state in a bound field / `on changed` / `changed Comp`; explicit `copy()` only when storing strings. | Formatting strings, rebuilding UI, or polling unchanged data every tick. |
| **Scheduling & Events** | Use `phase ... every D` + `time.step` for sim, poses interpolated by the renderer, `state` + `when`, filtered pair `event`s, and `Event.subscribed` guards. | Manual accumulator timers, boolean phase flags, or giant `match` event routers. |
| **Parallel Compute** | Use `Buffer<f32x4>`/`f32x8` + `fma` + `parallel for i in 0..end` (index by `i` for zero-overhead disjoint writes). | Scalar sequential loops over large uniform arrays when iterations are independent. |

### Reference Pattern (Canonical RECS)

```ecs
// 1. Hot/cold split, tags (not bools), enum-indexed LUT
enum Kind { Scout, Tank }
const SPEED: [f32; Kind] = [6.0, 2.5];

struct Pos(x: f32 = 0, y: f32 = 0)
struct Vel(x: f32 = 0, y: f32 = 0)
struct Hp(value: u32 = 100)
struct UnitMeta(kind: Kind, label: string = "") // Cold: never touched in physics
tag Frozen()
tag Projectile()

// 2. Named queries + dense query locals (no external side-tables)
query Movable(pos: Pos, vel: Vel, !Frozen)
query Living(id: entity, hp: Hp) { local hit_cd: u32 = 0; }

// 3. Declarative prefab + const scene loop -> compact template storage
prefab Wave(const count: u32 = 8) {
    with Hp: {100} {
        for i in 0..count {
            _ { Pos: {i as f32 * 2.0, 0} Vel: {SPEED[Kind.Scout], 0} UnitMeta: {Kind.Scout} }
        }
    }
}
wave_a : Wave(count: 16) {}

// 4. Fixed-step phase + minimal field borrows -> auto-parallelized
phase Physics every 16ms after Update

system DecayVel in Physics before Integrate {
    for &mut vel: Vel, !Frozen { vel.x *= 0.99; }
}
system Integrate in Physics {
    let dt = time.dt;
    for &mut pos, &vel in Movable { pos.x += vel.x * dt; pos.y += vel.y * dt; }
}
system TickCooldown in Physics {
    for id, &hp, cd: hit_cd in Living {
        if cd > 0 { cd -= 1; }
    }
}

// 5. Filtered pair events + compile-time subscription guard
event Impact(a: entity, b: entity, dmg: u32)

system DetectHits in Physics {
    if !Impact.subscribed { return; } // Compiled out if no listener exists
    // emit Impact {proj, target, 10};
}
on Impact(hit, proj: Projectile, target: Hp) in Physics after DetectHits {
    if let &mut hp = target[Hp] { hp.value -= min(hp.value, hit.dmg); }
    proj.despawn();
}

// 6. Changed rows: the string is formatted only when `Hp` changed
system SyncUi for (hp: changed Hp, &mut meta: UnitMeta) {
    meta.label = "HP:{hp.value}";
}

// 7. Data-parallel SIMD batch on Buffer<T>
resource Simd(pos: Buffer<f32x8>, vel: Buffer<f32x8>)

system StepParticles in Physics {
    let n = min(Simd.pos.count, Simd.vel.count);
    let dt = f32x8(time.dt);
    parallel for i in 0u32..n {
        Simd.pos[i] = fma(Simd.vel[i], dt, Simd.pos[i]);
    }
}
```
