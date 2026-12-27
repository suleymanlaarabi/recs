# Interaction

```ecs
use interaction;

struct Door(open: bool = false, power: bool = false)
vault : Spatial {
    Door
    lever : Cube { Interactable: {range: 2, label: "Power"} UsePin(height: 1) {} }
    safe : Cube { Interactable: {range: 2, enabled: bind Door.power, label: "Open", keys: [Key.E, Key.F, 0, 0]} }
}
on Interact(e) { if e.target == vault.lever { if let &mut d = vault[Door] { d.power = !d.power; } } }
```

The camera needs `FirstPerson`. `focus` holds the best aligned item in `range`
and `cone` on the ground plane, or `nobody`. `prompt` holds its `label`, for one
line of HUD. Each entry of `keys` emits `Interact(target, action)` with its
index. A zero is an empty entry, and four zeros only track the focus.

`bind` on `enabled` keeps the rule next to the object. `UsePin` floats an arrow
above an `Interactable` parent while it is enabled, so the player sees where to
go without a HUD marker. `in_reach` runs the focus test on a point. The cost is
linear in the number of enabled `Interactable` entities.
