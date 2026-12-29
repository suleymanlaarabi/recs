words: Button, IconButton, Slider, Switch, Checkbox, Select, TextInput, Modal, Tabs, menu, settings, panel, dialog, pause
# Buttons, settings and menus

A button emits an event of the game. The owner of the data handles it.

```ecs
use ui;
event StartAsked()
struct Setup(volume: f32 = 70, music: bool = true)
mut setup: Setup = Setup {};
mut playing = false;
mut started: u32 = 0;
screen : Window {
    cam : Camera3d { position: {0, 2, 8} }
    hud : Root { background: #00000000 align: Center justify: Center
        Column { gap: 12 padding: 24 background: #14213dee radius: 12 shown: bind !playing
            Button { label: "Play" variant: Primary on Activate { emit StartAsked(); } }
            Slider(bind: setup.volume) { min: 0 max: 100 }
            Switch(bind: setup.music) { label: "Music" }
        }
    }
}
on StartAsked as Begin { started += 1; playing = true; }
```

- `Slider(bind: place)`, `Switch(bind: place)`, `Select(bind: place)` show and write any place.
- `IconButton { icon: IconName.X accessible_name: "Close" on Activate { ... } }`: the name is required.
- A focused button also reacts to Space: gate gameplay keys with `when Game.Playing`.
- A menu is for pause and settings. It never replaces an object that could stand in the scene.
