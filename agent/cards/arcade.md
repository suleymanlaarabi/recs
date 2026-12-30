words: arcade, model, look, world, theme, sound, music, shake, feedback, score, decor
# `arcade`: look, places, camera, effects, sounds, HUD

```ecs
use arcade;
state Game { Title, Playing, Over }
enum Tool { Needle, Mortar }
event Play()
event Choose(tool: Tool)
mut score: u32 = 0;
mut tool: Tool = Tool.Needle;
screen : Window { title: "Game" size: {1280, 720} clear: #f7c59f
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicCalm {} }
    hud : HudLayer {
        HudTop { Stat(icon: IconName.Coins) { value: bind "{score}" tint: #ffd166 } }
        HudCenter { Note { value: "Wave 2" shown: bind score == 2 } }
        HudBottom {
            Card(icon: IconName.Zap) { title: "Needle" key: "1" detail: "Fast, one target" price: "5" selected: bind tool == Tool.Needle disabled: bind score < 5 on Activate { emit Choose(Tool.Needle); } }
        }
    }
    start : Screen { title: "Lagoon" detail: "Hold the lighthouse" shown: bind Game.Title Button { label: "Play" variant: Primary on Activate { emit Play(); } } }
    end : Screen { title: "Game over" shown: bind Game.Over Fact { label: "Score" value: bind "{score}" } }
}
sky : Sky(haze: #f7c59f, light: #ffb27a, height: 25deg) {}
sea : SeaWater { position: {0, -0.6, 0} }
isle : LandMass(half: Vec2 {9, 7}, top: #e8d29a, side: #b08a5a, seed: 3) {}
hut : HouseModel { position: {2, 0, -3} }
on Play as Begin { transition Game.Playing; }
on Choose(c) as Take { tool = c.tool; }
system Ring { if key_pressed(Key.Space) {
    sfx(Sfx.Coin); burst(Vec3 {2, 1, -3}, #ffd166); pop(hut);
    spawn FloatingText(at: Vec3 {2, 1, -3}, text: "+10", color: #ffd166) {};
} }
```

- Panels: `Card(icon, tint)` a choice; `Sheet { title }` the selected object, with `Fact { label value }` and `Button`s; `Chip(icon, tint) { value }` a count; `Note` a short message; `Screen { title detail }` the start, the pause, the end. The mouse goes through a `HudLayer` except on its controls. A sheet beside the scene: `position: Absolute right: 20 top: 100`.
- Compose the place from: `Sky(haze, light, power, ambient, density, height, side)`, one per game; `Weather(kind: Climate.X)` `Snow Rain Dust Embers Fireflies Stars Petals`; `LandMass(half, top, side, depth, seed, rough)`, flat at y = 0, several of them make islands; `FlatGround(color)`; `SeaWater(shallow, deep, waves)`; `FarHills(color, reach, height)`; `RoomShell(half, height, floor, wall, trim)`, open to the camera. `clear` is the haze.
- Ready arenas, roads and mazes: page `arenas`.
- Camera, `Rig` on the camera: `{show: {9, 7}}` frames a field of this half size. `{offset: {0, 9, 7}}` follows the `Followed` entity from above, `{offset: {0, 2.5, 11}, ahead: {0, 1, 0}}` from the side, `{offset: {0, 2.6, 6}, ahead: {0, 1, -4}, behind: true}` from its back.
- What makes this game itself is a `mesh` that you draw (page `meshes`). Ready models stand on y = 0, face +Z, are 1 m wide, `color` tints them:
  `RobotModel KnightModel SlimeModel GhostModel SpikyModel DroneModel CarModel ShipModel TankModel CrystalModel CoinModel HeartModel StarModel KeyModel PotionModel BombModel ChestModel BulletModel RocketModel SpikesModel SawModel TurretModel TowerModel TreeModel PineModel BushModel RockModel CactusModel MushroomModel LollipopModel CrateModel BarrelModel LanternModel PillarModel HouseModel`.
- Mouse: `mouse_ground(0)` is the `Vec3` under the pointer at that height, `mouse_held()`, `mouse_clicked()`.
- `burst(at, color)` sparks, `blast(at, color)` explosion, `pop(id)` squash of an entity whose scale is 1, `shake(0.2)`. `Fading: {0.5}` shrinks then removes. `Spinning: {speed}` and `Bobbing: {height, speed}` go on a child. `turned(rotation, way, 10 * time.dt)` faces a way.
- `sfx(Sfx.X)`: `Coin Pickup Power Shoot Hit Hurt Explosion Jump Bounce Place Click Alarm Win Lose`. Music in the camera: `MusicAction {}` or `MusicCalm {}`.
- `whole(time_left)` shows seconds. Icons: `Coins Heart Star Gem Key Trophy Shield Skull Swords Bomb Target Clock Flame Zap Crosshair MapPin`.
