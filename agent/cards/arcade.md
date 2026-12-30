words: arcade, model, look, sound, music, shake, feedback, camera, panel
# `arcade`: camera, places, effects, sounds, panels

```ecs
use arcade;
state Game { Title, Playing, Over }
enum Way { Left, Right }
event Begin()
event Choose(way: Way)
mut steps: u32 = 0;
mut way: Way = Way.Left;
screen : Window { title: "Game" size: {1280, 720} clear: #2b2438
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicCalm {} }
    hud : HudLayer {
        HudTop { Stat(icon: IconName.Clock) { value: bind "{steps}" } }
        HudCenter { Note { value: "Short message" shown: bind steps == 2 } }
        HudBottom {
            Card(icon: IconName.ArrowUp) { title: "Left" key: "1" detail: "What it changes" selected: bind way == Way.Left on Activate { emit Choose(Way.Left); } }
            Card(icon: IconName.ArrowUp) { title: "Right" key: "2" selected: bind way == Way.Right on Activate { emit Choose(Way.Right); } }
        }
    }
    start : Screen { title: "Title" detail: "One line" shown: bind Game.Title Button { label: "Begin" variant: Primary on Activate { emit Begin(); } } }
    end : Screen { title: "The end" shown: bind Game.Over Fact { label: "Steps" value: bind "{steps}" } }
}
system Dress in Startup { skin = Skin {panel: #f3e9d8f5, ink: #2b2438, soft: #7a6b80, accent: #d9573f, veil: #2b2438cc, radius: 3}; }
air : Sky(haze: #2b2438, light: #ffb27a, height: 25deg) {}
floor : LandMass(half: Vec2 {9, 7}, top: #6d5a72, side: #3d3047, seed: 3) {}
stone : RockModel { position: {2, 0, -3} color: #d9573f }
on Begin as Start { transition Game.Playing; }
on Choose(c) as Turn { way = c.way; steps += 1; }
system Ring { if key_pressed(Key.Space) { sfx(Sfx.Place); burst(Vec3 {2, 1, -3}, #ffd166); pop(stone); } }
system Close { if steps > 20 { transition Game.Over; } }
```

- Panels, all optional: `Card(icon) { title detail price key tint selected disabled }` a choice; `Sheet { title }` one object, with `Fact { label value }` and `Button`s; `Chip(icon) { value tint }` and `Stat(icon) { value }` a count; `Note` a message; `Screen { title detail }` over the whole window. The mouse goes through a `HudLayer` except on its controls. Beside the scene: `position: Absolute right: 20 top: 100`.
- `skin` is the style of every panel and button: `panel ink soft accent veil radius`. Choose yours, dark text on a light panel or the contrary. Another layout or a text with its own look: `Column`, `Row`, `Text { size: color: }` of `ui`.
- Camera, `Rig` on the camera: `{show: {9, 7}}` frames a field of this half size. `{offset: {0, 9, 7}}` follows the `Followed` entity from above, `{offset: {0, 2.5, 11}, ahead: {0, 1, 0}}` from the side, `{offset: {0, 2.6, 6}, ahead: {0, 1, -4}, behind: true}` from its back. Or a plain `Camera3d` with `position` and `look_at`.
- Places: `Sky(haze, light, power, ambient, density, height, side)`, one per game, `clear` is its haze; `Weather(kind: Climate.X)` `Snow Rain Dust Embers Fireflies Stars Petals`; `LandMass(half, top, side, depth, seed, rough)`, flat at y = 0; `FlatGround(color)`; `SeaWater(shallow, deep, waves)`; `FarHills(color, reach, height)`; `RoomShell(half, height, floor, wall, trim)`, open to the camera.
- What the player looks at is a `mesh` drawn for this game (page `meshes`). For the rest of the decor, ready models are on the page `models`.
- Mouse: `mouse_ground(0)` is the `Vec3` under the pointer at that height, `mouse_held()`, `mouse_clicked()`. They need a `Rig` on the camera.
- `burst(at, color)` sparks, `blast(at, color)` explosion, `pop(id)` squash of an entity whose scale is 1, `shake(0.2)`, `spawn FloatingText(at: p, text: "+1", color: c) {};`. `Fading: {0.5}` shrinks then removes. `Spinning: {speed}` and `Bobbing: {height, speed}` go on a child. `turned(rotation, way, 10 * time.dt)` faces a way.
- `sfx(Sfx.X)`: `Coin Pickup Power Shoot Hit Hurt Explosion Jump Bounce Place Click Alarm Win Lose`. Music in the camera: `MusicAction {}` or `MusicCalm {}`.
- `whole(time_left)` shows seconds. Icons: `Coins Heart Star Gem Key Trophy Shield Target Clock Flame Zap Sun Moon Hand Check X MapPin ArrowUp Package Lightbulb`.
