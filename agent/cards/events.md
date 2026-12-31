words: event, emit, on, signal, notify
# Events between modules

An event is how a module tells the others what happened. The module that owns the event declares it, anybody handles it. A handler has a name.

```ecs
event Knock(target: entity, force: u32)
event Opened(target: entity)
struct Lock(strength: u32 = 3)
resource Loot(opened: u32 = 0)
prefab Chest : Cube { Lock: {2} }
box : Chest { position: {0, 1, 0} }
on Knock(k) as Weaken {
    if let &mut lock = k.target[Lock] {
        if lock.strength > 0 {
            lock.strength -= min(lock.strength, k.force);
            if lock.strength == 0 { emit Opened {k.target}; }
        }
    }
}
on Opened(o) as Count { Loot.opened += 1; o.target.despawn(); }
system Strike { if key_pressed(Key.Space) { emit Knock {box, 1}; } }
```

- An event without fields: `on Lost as Mourn { ... }`.
- `emit` applies when the system ends. Handlers of one event have no order unless you write `on Opened(o) as B after A`.
- `on Met(m, a: Wheel, b: Wall)` runs only when the two entities of the event have these components.
- In a prefab, `on Knock(k) { ... }` handles only events whose `target` is that instance.
