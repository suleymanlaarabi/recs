# Architecture

- One feature is one module, a file of at most 12 KB. A body has at most 60 lines.
- A component, state or global has one owner, the module that declares it: only it writes it, and resets it in its own `on enter`. Others read it, emit an event, or call a public function of the owner.
- `hud` modules read the game and emit events. `main` holds the window, cameras, lights, phases and the assembly, and no module uses its names, except a phase. Shared states live in `game`.
- What exists is an entity, even a tile, a slot or an order. A fixed object of many parts is a `mesh`. A behavior is one small component and one system for all.
- "Belongs to, targets, stands on, comes after" is a relation: `(On, tile)`, read with `for id: entity, (On, = tile)`. No global list of entities, no `Buffer` passed to a function, no loop over all pairs.
- A state that ends is a component that leaves, `id.add(Slowed, {0.5}) for 2s;`, or a `machine`. Every so often is `every 500ms`. What happened is an event. No flag or clock by hand.
- A system that reads what another one writes in the same phase says `after` or `before`. A handler has a name: `on Hit(h) as TakeDamage { ... }`. A tuning number is a named `const`.
- `use` and `private` are managed for you: never write them.
- The player acts on 3D objects, which answer with movement, light or particles. A HUD has three permanent elements at most and nearly no text. A value stands alone beside its icon.
