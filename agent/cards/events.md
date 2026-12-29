words: event, emit, on, damage, hit, killed, signal, notify
# Events between modules

An event is how a module tells the others what happened. The module that owns the event declares it, anybody handles it. A handler has a name.

```ecs
event Damage(target: entity, amount: u32)
event Died(target: entity)
struct Health(value: u32 = 3)
mut score: u32 = 0;
prefab Crate : Cube { Health: {2} }
box : Crate { position: {0, 1, 0} }
on Damage(d) as TakeDamage {
    if let &mut h = d.target[Health] {
        if h.value > 0 {
            h.value -= min(h.value, d.amount);
            if h.value == 0 { emit Died(d.target); }
        }
    }
}
on Died(d) as CountKill { score += 10; despawn d.target; }
system Strike { if key_pressed(Key.Space) { emit Damage(box, 1); } }
```

- An event without fields: `on Lost as Mourn { ... }`, no parentheses.
- `emit` applies when the system ends. Handlers of one event have no order unless you write `on Died(d) as B after A`.
- `on Impact(hit, c: Charge, w: Wall)` runs only when the two entities of the event have these components.
- In a prefab, `on Damage(d) { ... }` handles only events whose `target` is that instance.
