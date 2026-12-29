words: relation, ChildOf, exclusive, owner, target, parent, link, attach, carry, follow
# Relations: an entity linked to another

```ecs
relation Follows() exclusive
struct Pace(value: f32 = 2)
query Hunters(id: entity, t: Transform3d, p: Pace, goal: Transform3d of Follows)
hero : Sphere { position: {3, 0.5, 0} }
wolf : Cube { (Follows, hero) Pace position: {-3, 0.5, 0} }
system Chase {
    for &mut t: Transform3d, p: Pace, goal: Transform3d of Follows {
        let to = goal.position - t.position;
        if length(to) > 1 { t.position += normalize(to) * (p.value * time.dt); }
    }
}
system Release { if key_pressed(Key.R) { wolf.remove((Follows, hero)); } }
```

- `exclusive`: one target at most, and adding another replaces it: `id.add((Follows, other));`.
- `x: Comp of Rel` reads the component of the target, in loops only.
- Children: `for id: entity, l: Lamp, (ChildOf, = house) { ... }` visits only the children of `house`.
- `(Rel, as target)` binds the target: `for id: entity, (Follows, as prey) { ... }`.
- `normalize` of a zero vector stops the program: test the length first.
