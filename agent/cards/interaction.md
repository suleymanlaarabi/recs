words: interaction, Interactable, Interact, focus, door, lever, use, open, carry, take, talk
# Acting on objects: "press E"

```ecs
use std;
use ui;
use interaction;
struct Door(open: bool = false)
screen : Window {
    relative_mouse: true
    eye : Camera3d { FirstPerson position: {0, 1.6, 4} }
    hud : Root { background: #00000000 hit: Children justify: End align: Center padding: 60
        Text { value: bind Interaction.prompt size: 24 color: #ffffff }
    }
}
gate : Spatial {
    Door
    panel : Cube { Interactable: {range: 2.5, label: "Open"} position: {0, 1, 0} scale: {1.2, 2, 0.1} color: #8a5a3c }
}
on Interact(e) as TurnDoor {
    if e.target == gate.panel {
        if let &mut d = gate[Door] {
            d.open = !d.open;
            gate.panel.add(Tween<Transform3d.position.x>, {to: if d.open { 1.3 } else { 0 }, over: 300ms});
        }
    }
}
```

- The camera needs `FirstPerson`. `Interaction.focus` is the aimed object or `nobody`, `Interaction.prompt` its label.
- `enabled: bind Oven.ready` keeps the rule next to the object. `keys: [Key.E, Key.F, 0, 0]` gives `e.action` 0 or 1.
- `UsePin(height: 1) {}` as a child floats an arrow above an object that can be used.
