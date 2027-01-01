words: use ui, hud, HUD, Root, Row, Column, Text, Heading, Icon, Progress, display, timer, counter
# HUD

A HUD reads the game and never changes it: its controls emit events. This page is for a layout of your own, beside `interface`.

```ecs
use ui;
resource Camp(
    warmth: f32 = 80,
    seconds: u32 = 90,
    clock: string = bind "{Camp.seconds / 60}:{Camp.seconds % 60}",
)
enum MatchState { Playing, Over }
resource Match(state: MatchState = Playing)
prefab Hud : Root {
    background: #00000000 padding: 20 hit: Children justify: SpaceBetween
    Row { justify: SpaceBetween
        Text { value: bind Camp.clock color: #f3e9d8 size: 22 weight: 700 }
        Row { gap: 8 align: Center Icon { name: IconName.Flame width: 24 height: 24 color: #e76f51 } Progress { value: bind Camp.warmth max: 100 width: 220 } }
    }
    Column { align: Center shown: bind Match.state == Over Text { value: "One long sentence that says what happened." color: #f3e9d8 size: 26 width: 640 } }
}
screen : Window { cam : Camera3d { position: {0, 2, 8} } hud : Hud {} }
```

- A `bind` cannot read `time`: a system counts the seconds.
- `shown: bind cond` hides an element and frees its place.
- Icons: `Clock Flame Package Hand Check X MapPin Zap Sun Moon CirclePause CirclePlay RotateCcw UserRound Lightbulb Crosshair ArrowUp`.
- Layout: `Row Column Root` with `gap padding justify align width height position: Absolute top right bottom left`. A `Text` with a `width` wraps.
- `hit: Children` lets the mouse through a layer and keeps its buttons. `hit: None` also turns off everything inside.
