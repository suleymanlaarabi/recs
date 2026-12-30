words: arena, field, runner, race, road, lane, maze, dungeon, corridor, Track, World, WallModel
# Ready arenas, roads and walls

```ecs
use arcade;
screen : Window { title: "Run" size: {1280, 720} clear: #a8dcf0 camera : Camera3d { Rig: {offset: {0, 4.5, 7}} } }
road : Track(theme: Theme.Desert, lanes: 3, lane: 2) {}
hero : RobotModel { Followed }
const SPEED: f32 = 8;
system Run { roll(SPEED * time.dt); }
```

- `World(theme, half)`: a fenced rectangle with checked ground, decor around it, sun, sky, weather. Themes: `Meadow Desert Snow Night Space Lava Dungeon Candy`. It fits an arena or a sports field, and makes every other game look the same.
- `Track(theme, lanes, lane)`: an endless road towards -Z. Call `roll(distance)` each tick, and move obstacles by the same distance.
- `WallModel(theme: Theme.Dungeon, size: Vec3 {3, 2.6, 3})` with `Solid` from `physique`: a level seen from inside, from a map in a constant.
- `World` and `Track` hold their own `Sky`: add none.
