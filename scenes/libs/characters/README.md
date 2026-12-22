# Characters

```ecs
use characters;

Figure(look: PEOPLE[3]) {
    Stride: {swing: 0.5}
    position: {2, 0, 0}
}
```

`Figure` is a jointed low-poly person built from a `Look` (colors and outfit).
`PEOPLE` holds twenty of them. `Stride` animates the walk: advance `beat` with
the distance covered, or set `sitting`. For other animations leave `Stride`
out and drive the `Bone` entities through `BoneOf`.
