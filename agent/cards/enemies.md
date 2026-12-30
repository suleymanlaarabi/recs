words: enemy, ai, chase, flee, attack, monster, brain, patrol, sight, shooter
# Enemies that think

`kit` moves them, a `machine` holds the stage, a relation the target.

```ecs
use kit;
struct Sight(range: f32 = 7)
machine Mood { Idle, Hunting }
tag Prey()
hero : Sphere { Prey Health: health(5) Grace }
prefab Wolf : Cube { Sight Mood Walk: {2} Health: health(3) color: #8899aa }
wolf : Wolf { position: {5, 0.5, 5} }
system Think for (id: entity, m: Mood, s: Sight, t: Transform3d) every 200ms {
    if m != Mood.Idle { return; }
    if let prey, &at = first for prey: entity, &at: Transform3d, Prey where distance(at.position, t.position) < s.range by distance(at.position, t.position) {
        id.add((Chases, prey), {0.9});
        transition id -> Mood.Hunting {};
    }
}
on Caught(c) as Bite { emit Harm(c.target, 1); }
after 1500ms in Mood.Hunting(id) { transition id -> Mood.Idle {}; }
on enter Mood.Hunting(id) { tween(id[Color], to: #e04040, over: 120ms); }
```

- Show the mood on the body: color, posture, sound. No text above heads.
- To flee, give a `Goal` away from the danger. To patrol, `(Heads, mark)` on a loop of `Stop`s.
