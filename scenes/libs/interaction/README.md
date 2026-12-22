# Interaction

```ecs
use interaction;

lever : Cube { Interactable: {range: 2} }
on Interact(e) { if e.target == lever { println("pulled"); } }
```

The camera needs `FirstPerson`. `focus` holds the best aligned item in `range`
and `cone` on the ground plane, or `nobody`. Use it for prompts. E emits
`Interact`. `in_reach` runs the same test on a point. The cost is linear in the
number of `Interactable` entities.
