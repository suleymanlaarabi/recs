# Architecture

- One feature is one module, a file of at most 12 KB. A body has at most 60 lines.
- A component, state or global has one owner: the module that declares it. Only the owner writes it. Others read it, emit an event, or call a public function of the owner.
- The owner resets its own data in its own `on enter` handler.
- `hud` modules read the game and emit events. They write only their own data.
- `main` holds the window, cameras, lights, phases and the assembly. Modules never use a name of `main`, except a phase. Shared states live in `game`.
- A tuning number is a named `const` in the module that owns it.
- A system that reads what another one writes in the same phase says `after` or `before`.
- A handler has a name: `on Hit(h) as TakeDamage { ... }`.
- `use` and `private` are managed for you: never write them.
- What moves alone is an entity, a fixed object of many parts is a `mesh`. One behavior is one component and one system, never one system per object.
- The player acts on 3D objects in the scene, and objects answer with movement, light or particles. A HUD has three permanent elements at most and nearly no text.
