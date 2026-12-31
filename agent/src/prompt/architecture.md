# Architecture

- One feature is one module, a file of at most 12 KB. A body has at most 60 lines.
- A component, state or global has one owner, the module that declares it: only it writes it. What starts again with a game says so where it is declared, `mut steps: u32 = 0 in Round;`, never in a reset by hand. Others read it, emit an event, or call a public function of the owner.
- `hud` modules read the game and emit events. `main` holds the window, cameras, lights, phases and the assembly, and no module uses its names, except a phase. Shared states live in `game`.
- What exists is an entity, even a tile, a slot or an order. A fixed object of many parts is a `mesh`. A behavior is one small component and one system for all.
- "Belongs to, targets, stands on, comes after" is a relation: `(On, tile)`, read with `for id: entity, (On, = tile)`. No global list of entities, no `Buffer` passed to a function, no loop over all pairs.
- A state that ends is a component that leaves, `id.add(Slowed, {0.5}); id.add(Expires<Slowed>, {2s});`, or a `machine`. Every so often is `every 500ms`. What happened is an event. No flag or clock by hand.
- A system that reads what another one writes in the same phase says `after` or `before`. A handler has a name: `on Opened(o) as RingBell { ... }`. 
- `use` and `private` are managed for you: never write them. Write `score`, never `game.score`.
- The user tunes every `const` without you. One that changes how the game feels has a comment just above it: its name for the user, two to five words in the language of the request, nothing else. In the `struct` of a table and the `enum` of its rows, one name per line with the same kind of comment after it. Full words, `Swift` and never `R`. A number that others give is computed, never written.
- A table names its fields, and adding a row is enough to add an element:
```ecs
struct Spec(
    size: f32 = 1, // Size
    pace: f32 = 4, // Pace
)
enum Kind {
    First, // Name shown to the user
    Second, // Name shown to the user
}
// What this table holds
const SPECS: [Spec; Kind] = [Spec {size: 1, pace: 3.8}, Spec {size: 2, pace: 2.6}];
```
- An object of the scene answers with movement, light or particles, and shows its own state. The HUD holds only what the player needs to decide, grouped by corner, as signs more than words. Its controls emit events.
