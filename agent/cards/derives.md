words: derive, bind, changed, label, text, computed, visible
# Computed values: `bind` fields, `on changed`

```ecs
use ui;
struct Lamp(lit: bool = false)
resource Sky(
    stars: u32 = 0,
    bright: bool = bind Sky.stars >= 10,
    label: string = bind "Stars {Sky.stars}",
)
screen : Window { cam : Camera3d { position: {0, 2, 6} } hud : Root { background: #00000000 Text { value: bind Sky.label } } }
post : Spatial {
    Lamp
    bulb : Sphere { Visible: {bind Lamp.lit} position: {0, 2, 0} color: #ffe08a }
}
system Count { if key_pressed(Key.Space) { Sky.stars += 1; } }
on changed(Sky.bright) as Light { if let l = post[Lamp] { l.lit = Sky.bright; } }
```

- A value computed from others is a field: `resource Sky(bright: bool = bind Sky.stars >= 10)`.
- `bind Lamp.lit` reads the entity or its closest ancestor. Nothing else may write a bound field.
- A bound field settles after `Update`: rules read the source, not the bound field.
- `on changed(x, y)` runs only when one changes, and once at the start. A handler cannot write what it watches. A query takes changed rows with `changed T`.
