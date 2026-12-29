words: arcade, model, look, world, theme, sound, music, shake, feedback, score, decor, enemy, hero
# `arcade`: models, worlds, camera, effects, sounds, HUD

Ready pieces, one line each. Use them before drawing anything with cubes.

```ecs
use arcade;
state Game { Playing, Over }
mut score: u32 = 0;
screen : Window { title: "Game" size: {1280, 720} clear: #a8dcf0
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicAction {} }
    hud : HudLayer {
        HudTop { Stat(icon: IconName.Coins) { value: bind "{score}" } Stat(icon: IconName.Heart) { value: "3" tint: #ff5d73 } }
        HudCenter { Banner { title: "Game over" result: bind "{score}" hint: "Space" shown: bind Game.Over } }
    }
}
place : World(theme: Theme.Meadow, half: Vec2 {9, 7}) {}
hero : RobotModel { Followed color: #ff7a45 }
prefab Gem(at: Vec3) : Spatial { position: at body : CrystalModel { Spinning Bobbing color: #55eaff Bloom: {color: #55eaff, intensity: 0.4} } }
system Take { if key_pressed(Key.Space) {
    let at = Vec3 {2, 0.5, 0};
    sfx(Sfx.Coin); burst(at, #ffd166); pop(hero); shake(0.2);
    spawn FloatingText(at: at, text: "+10", color: #ffd166) {};
    if let t = hero[Transform3d] { t.rotation = turned(t.rotation, Vec3 {1, 0, 0}, 10 * time.dt); }
} }
```

- Models stand on y = 0, face +Z, about 1 m wide, `color` tints them. `scale` resizes.
  Actors: `RobotModel KnightModel SlimeModel GhostModel SpikyModel DroneModel`. Vehicles: `CarModel ShipModel TankModel`.
  Items: `CrystalModel CoinModel HeartModel StarModel KeyModel PotionModel BombModel ChestModel`. Weapons and traps: `BulletModel RocketModel SpikesModel SawModel TurretModel TowerModel`.
  Decor: `TreeModel PineModel BushModel RockModel CactusModel MushroomModel LollipopModel CrateModel BarrelModel LanternModel PillarModel HouseModel`.
- `World(theme, half)`: ground from -half to +half at y = 0, border, decor, sun, sky, weather. Themes: `Meadow Desert Snow Night Space Lava Dungeon Candy`. Set `clear` close to its sky.
- `Track(theme, lanes, lane)` replaces `World` for a runner or a race: an endless road towards -Z, with `Rig: {offset: {0, 4.5, 7}}`. Call `roll(speed * time.dt)` each tick, and move obstacles by the same distance.
- A level seen from inside is made of `WallModel(theme: Theme.Dungeon, size: Vec3 {3, 2.6, 3})` with `Solid`, from a map in a constant.
- The camera: `Rig: {show: {9, 7}}` frames a field of this half size, for an arena. For a larger place, `Rig: {offset: {0, 9, 7}}` follows the `Followed` entity. `shake(0.2)` for a hit, `shake(0.8)` for an explosion.
- Mouse, from any module: `mouse_ground(0)` is the `Vec3` under the pointer at that height, `mouse_held()` and `mouse_clicked()` the left button.
- `burst(at, color)` sparks, `blast(at, color)` explosion, `pop(id)` squash of an entity whose scale is 1. `Fading: {0.5}` shrinks then removes.
- A field needs things to go around or use: crates, rocks, pillars, traps. Actors live: `Bobbing` on the model, `turned` towards their way.
- `Spinning: {speed}` and `Bobbing: {height, speed}` go on a child, so that they never fight gameplay.
- `sfx(Sfx.X)`: `Coin Pickup Power Shoot Hit Hurt Explosion Jump Bounce Place Click Alarm Win Lose`. Music: `MusicAction {}` or `MusicCalm {}` in the camera.
- A seconds counter shows whole numbers: `value: bind "{whole(time_left)}"`.
- Icons: `Coins Heart Star Gem Key Trophy Shield Skull Swords Bomb Target Clock Flame Zap Crosshair MapPin`.
