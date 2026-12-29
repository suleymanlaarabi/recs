words: enemy, ai, chase, flee, attack, health, monster, brain, patrol, sight, shooter
# Enemies that think

Think slowly, move every frame. The stage is a `machine`, the target a relation.

```ecs
struct Sight(range: f32 = 7)
struct Pace(value: f32 = 2)
machine Mood { Idle, Chase, Flee }
struct Health(value: u32 = 20)
tag Prey()
hero : Sphere { Prey }
prefab Wolf : Cube { Sight Pace Health Mood: Mood.Idle {} color: #8899aa }
wolf : Wolf { position: {5, 0.5, 5} }
system Think for (id: entity, m: Mood, s: Sight, h: Health, t: Transform3d) every 200ms {
    let far = distance(world_pose(hero).position, t.position);
    match m {
        Idle => { if far < s.range { transition id -> Mood.Chase {}; } },
        Chase => {
            if h.value < 6 { transition id -> Mood.Flee {}; } else if far > s.range { transition id -> Mood.Idle {}; }
        },
        Flee => {},
    }
}
system Act for (m: Mood, p: Pace, t: Transform3d) after Think {
    let to = world_pose(hero).position - t.position;
    if length(to) < 0.5 { return; }
    let way: f32 = match m { Idle => 0, Chase => 1, Flee => -1 };
    t.position += normalize(to) * (way * p.value * time.dt);
}
on enter Mood.Chase(id) { tween(id[Color], to: #e04040, over: 120ms); }
```

- Show the mood on the body: color, posture, sound. No text above heads.
- `h.value -= min(h.value, damage)`: an unsigned value below zero stops the program.
