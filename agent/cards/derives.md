words: derive, bind, changed, label, text, computed, visible
# Computed values: `derive`, `bind`, `changed`

```ecs
use ui;
struct Lamp(lit: bool = false)
mut coins: u32 = 0;
derive rich = coins >= 10;
derive label = "Coins {coins}";
screen : Window { cam : Camera3d { position: {0, 2, 6} } hud : Root { background: #00000000 Text { value: bind label } } }
post : Spatial {
    Lamp
    bulb : Sphere { Visible: {bind Lamp.lit} position: {0, 2, 0} color: #ffe08a }
}
system Earn { if key_pressed(Key.Space) { coins += 1; } }
system Light when changed rich { if let l = post[Lamp] { l.lit = rich; } }
```

- `bind Lamp.lit` reads the entity or its closest ancestor. Nothing else may write a bound field.
- A bound field settles after `Update`: rules read the source, not the bound field.
- `when changed x` runs only when `x` changes, and once at the start. A system cannot write what it watches.
