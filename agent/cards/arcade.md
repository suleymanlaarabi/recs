words: arcade, model, look, sound, music, shake, feedback, camera, panel
# `arcade`: camera, places, effects, sounds, panels

```ecs
use arcade;
enum GameState { Title, Playing, Over }
resource Game(state: GameState = Title)
enum Way { Left, Right }
event Begin()
event Choose(way: Way)
resource Walk(steps: u32 = 0, way: Way = Way.Left)
screen : Window { title: "Game" size: {1280, 720} clear: #2b2438
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicCalm {} }
    hud : HudLayer {
        HudTop { HudStat(icon: IconName.Clock) { value: bind "{Walk.steps}" } }
        News {}
        HudBottom {
            Card(icon: IconName.ArrowUp) { title: "Left" key: "1" selected: bind Walk.way == Way.Left on Activate { emit Choose {Way.Left}; } }
            Card(icon: IconName.ArrowUp) { title: "Right" key: "2" selected: bind Walk.way == Way.Right on Activate { emit Choose {Way.Right}; } }
        }
    }
    start : Screen { title: "Title" detail: "One line" shown: bind Game.state == Title Button { label: "Begin" variant: Primary on Activate { emit Begin; } } }
    end : Screen { title: "The end" shown: bind Game.state == Over Fact { label: "Steps" value: bind "{Walk.steps}" } }
}
system Dress in Startup { Panels.skin = Skin {panel: #f3e9d8f5, ink: #2b2438, soft: #7a6b80, accent: #d9573f, veil: #2b2438cc, radius: 3}; }
air : Sky(haze: #2b2438, light: #ffb27a, height: 25deg) {}
floor : LandMass(half: Vec2 {9, 7}, top: #6d5a72, side: #3d3047, seed: 3) {}
stone : RockModel { position: {2, 0, -3} color: #d9573f }
on Begin as Start { transition Game.state -> Playing; }
on Choose(c) as Turn { Walk.way = c.way; Walk.steps += 1; }
system Ring { if key_pressed(Key.Space) { sfx(Sfx.Place); burst(Vec3 {2, 1, -3}, #ffd166); pop(stone); } }
system Close { if Walk.steps > 20 { transition Game.state -> Over; } }
```

- Interface, all optional: `HudStat` a number, `Gauge` a level, `Card(icon) { title price key ready selected disabled }` a choice, `Sheet { title }` with `Fact { label value }` one object, `Screen { title detail }` over the window, `say(IconName.X, "Found")` news. Page `interface` for the rest.
- `Panels.skin` is the style of every panel and button. Choose yours, dark text on a light panel or the contrary.
- Camera, `Rig` on the camera: `{show: {9, 7}}` frames a field of this half size. `{offset: {0, 9, 7}}` follows the `Followed` entity from above, `{offset: {0, 2.5, 11}, ahead: {0, 1, 0}}` from the side, `{offset: {0, 2.6, 6}, ahead: {0, 1, -4}, behind: true}` from its back. Or a plain `Camera3d` with `position` and `look_at`.
- What the player looks at is a `mesh` drawn for this game (page `meshes`). For the rest of the decor, ready models are on the page `models`.
- `mouse_ground(0)`, `mouse_held()` and `mouse_clicked()` need a `Rig` on the camera. `spawn FloatingText(at: p, text: "+1", color: c) {};`.
- Icons: `Coins Heart Star Gem Key Trophy Shield Target Clock Flame Zap Sun Moon Hand Check X MapPin ArrowUp Package Lightbulb`.
