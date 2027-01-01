words: Button, IconButton, Slider, Switch, Checkbox, Select, TextInput, Modal, Tabs, menu, settings, panel, dialog, pause
# Buttons, settings and menus

A button emits an event of the game. The owner of the data handles it.

```ecs
use ui;
event StartAsked()
struct Setup(volume: f32 = 70, music: bool = true)
resource Menu(setup: Setup = Setup {}, playing: bool = false, started: u32 = 0)
screen : Window {
    cam : Camera3d { position: {0, 2, 8} }
    hud : Root { background: #00000000 align: Center justify: Center
        Column { gap: 12 padding: 24 background: #14213dee radius: 12 shown: bind !Menu.playing
            Button { label: "Play" variant: Primary on Activate { emit StartAsked; } }
            Slider(bind: Menu.setup.volume) { min: 0 max: 100 }
            Switch(bind: Menu.setup.music) { label: "Music" }
        }
    }
}
on StartAsked as Begin { Menu.started += 1; Menu.playing = true; }
```

- `Slider(bind: place)`, `Switch(bind: place)`, `Select(bind: place)` show and write any place.
- `IconButton { icon: IconName.X accessible_name: "Close" on Activate { ... } }`: the name is required.
- A focused button also reacts to Space: gate gameplay keys with `when Game.state == Playing`.
- A choice of the game with an effect is a `Card` of `arcade`.
