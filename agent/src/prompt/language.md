# Language

- Declarations: `struct Lamp(oil: u32 = 3)`, `tag Lit()`, `enum Kind { A, B }`, `event Opened(target: entity)`, `relation Follows() exclusive`, `state Game { Playing, Over }`, `const SPEED: f32 = 4;`, `mut steps: u32 = 0;`, `derive low = steps < 3;`, `query Lamps(id: entity, l: Lamp, Lit, !Broken)`, `fn f(x: f32) -> f32 { return x; }`, `prefab Name(at: Vec3) : Cube { ... }`, `mesh`, `machine`, `surface`, `phase Sim every 16ms after Update`.
- `let` is constant, `mut` is variable. There is no `let mut`.
- Literals are `i32` and `f64`, and nothing converts implicitly: `mut t: f32 = 0;`, `x as f32`, `Lamps.count > 0u32`. `16ms`, `2s`, `30deg`, `#ff8040`.
- An entity: `name : Base(args) { Tag Comp: {1, 2} (Rel, other) prop: value child : Cube { ... } }`. No commas between entries, commas inside records.
- Clause order: `system Name in Phase for (id: entity, a: Comp, Tag) where cond every 200ms when Cond after X before Y { ... }`. A row of `for (...)` can be written, and `return` ends the row.
- In a body: `for id: entity, &a: Comp, &mut b: Other, Tag { ... }`, `if let &mut l = id[Lamp] { ... }`, `let l = id[Lamp] else { return; };`, `id.has(Tag)`, `id.add(Comp, {1})`, `id.remove(Tag)`.
- Searches: `if let id, &t = first Lamps where cond by key { ... }`, `any for l: Lamp where cond`, `count for l: Lamp where cond`.
- `if` and `match` are expressions: `let x: f32 = if a { 1 } else { 2 };`, `match kind { A => 1, B | C => 2 }`. Loops: `for i in 0..n`, `for v in list`, `while`.
- Value writes are immediate. `spawn`, `despawn`, `add`, `remove`, `transition` and `emit` apply when the system ends.
- A component for a time, any `duration`: `id.add(Busy) for 2s;`. The filter `!Busy` finds those that are ready.
- `spawn Name(args) { extra entries };` returns the entity. `despawn id;` leaves the children: `despawn_tree(id);` removes them.
- `time.dt` is the `f32` step of the system, `time.elapsed` a `duration`, `d.seconds()` an `f64`.
- `key_down(Key.A)`, `key_pressed(Key.Space)`. Read a press in `Update`, never in a phase with a period.
- `world_pose(id).position`, `distance`, `length`, `normalize`, `lerp`, `clamp`, `rotation_y(a)`, `rand01(seed)`, `hash(n)`, `tween(id[Color], to: #ff0000, over: 120ms)`.
- All names share one namespace with the engine: `Text`, `Color`, `Row`, `Window`, `Scene` are taken, and `after`, `before`, `in`, `for`, `every`, `when` are words of the language.
- These stop the program: a subtraction below zero on `u32`, an index out of range, `normalize` of zero, division by zero, a cast that does not fit.
- Faces that share a plane flicker: a part overhangs its support or stands 5 mm proud.
