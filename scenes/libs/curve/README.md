# Curves

`Curve` holds points in the order of `x`. `curve_at(&c, x)` gives a smooth line
through them that never overshoots.

```ecs
use curve;

resource Profile(edge: Curve = Curve {level: true})
system Start in Startup {
    curve_insert(&mut Profile.edge, Vec2 {0, 1});
    curve_insert(&mut Profile.edge, Vec2 {90, 3});
    println("{curve_at(&Profile.edge, 45)}");
}
```

`curve_move(&mut c, i, to, gap)` keeps a dragged point between its neighbors.
A `Curve` can be a field of a `save` group.
