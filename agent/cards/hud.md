words: use ui, hud, HUD, Root, Row, Column, Text, Heading, Icon, Progress, score, display, timer, counter
# HUD

A HUD reads the game and never changes it: its controls emit events. Start with the panels of `arcade`. This page is for what they do not give.

```ecs
use ui;
mut score: u32 = 0;
mut energy: f32 = 80;
state Match { Playing, Over }
mut seconds: u32 = 90;
derive clock = "{seconds / 60}:{seconds % 60}";
prefab Hud : Root {
    background: #00000000 padding: 20 hit: Children justify: SpaceBetween
    Row { justify: SpaceBetween
        Row { gap: 8 align: Center Icon { name: IconName.Coins width: 28 height: 28 color: #ffd166 } Heading { value: bind "{score}" color: #ffffff } }
        Text { value: bind clock color: #ffffff size: 22 }
    }
    Progress { value: bind energy max: 100 width: 220 }
    Row { justify: Center shown: bind Match.Over Heading { value: "Space" color: #ffffff } }
}
screen : Window { cam : Camera3d { position: {0, 2, 8} } hud : Hud {} }
```

- A `derive` cannot read `time`: a system counts the seconds.
- `shown: bind cond` hides an element and frees its place.
- Icons: `Coins Clock Flame Package Pizza Hand Check X MapPin Zap Sun Moon CirclePause CirclePlay RotateCcw UserRound Lightbulb Crosshair ArrowUp`.
- Layout: `Row Column Root` with `gap padding justify align width height position: Absolute top right bottom left`.
- `hit: Children` lets the mouse through a layer and keeps its buttons. `hit: None` also turns off everything inside.
