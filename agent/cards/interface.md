words: interface, use ui, hud, HudLayer, HudStat, Gauge, Card, Dial, Pin, Tooltip, News, label, cooldown, recharge, message, tooltip
# An interface of signs: rings, pins, news

```ecs
use arcade;
use ui;
struct Heat(part: f32 = 0)
event Vent()
screen : Window { size: {1280, 720}
    camera : Camera3d { Rig: {show: {6, 4}} }
    hud : HudLayer {
        HudTop { Gauge(icon: IconName.Flame) { value: bind (oven[Heat].part ?? 0) max: 1 } }
        HudBottom { Card(icon: IconName.Zap) { title: "Vent" key: "E" ready: bind 1 - (oven[Heat].part ?? 0) on Activate { emit Vent(); } Tooltip { value: "Cools it at once" } } }
        Pin(up: 1.4) { (Over, oven) Dial { max: 1 value: bind (oven[Heat].part ?? 0) color: #ff8a4c background: #00000080 Icon { name: IconName.Flame width: 18 height: 18 color: #ffffff } } }
        News {}
    }
}
oven : Cube { Heat }
system Warm { if let &mut h = oven[Heat] { h.part = min(h.part + time.dt * 0.1, 1); } }
on Vent as Cool { if let &mut h = oven[Heat] { h.part = 0; } say(IconName.Check, "Cooled"); }
```

- `Pin(up) { (Over, thing) ... }`, a direct child of the `HudLayer`, stays over a thing of the scene, inside the window, and goes with it. At run time: `spawn Pin(up: 1) { (ChildOf, hud) (Over, id) ... };`. For many things, a `LifeBar` in the scene.
- `Dial { value max color background }` is a ring from the top, 40 wide, its children in the middle. `border: {4, #00000000}` sets its width.
- `Card`: its icon, `ready` from 0 to 1 is the ring round it. Words go in its `Tooltip`.
- `say(icon, text)` is a line that leaves by itself, `announce(text)` a title for a great moment. Both need `News {}`. Nothing else holds a sentence.
