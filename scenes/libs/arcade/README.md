# Arcade

Models, places, camera, effects, sounds and HUD for small games.

```ecs
use arcade;

screen : Window { title: "Game" size: {1280, 720} clear: #a8dcf0
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicCalm {} }
}
place : World(theme: Theme.Meadow, half: Vec2 {9, 7}) {}
hero : RobotModel { Followed color: #ff7a45 }
```

| File | Contents |
| --- | --- |
| `models.ecs` | Low-poly meshes named `*Model`. They stand on y = 0, face +Z, and `color` tints them |
| `places.ecs` | Parts of a place of your own: `Sky`, `Weather`, `LandMass`, `FlatGround`, `SeaWater`, `FarHills`, `RoomShell` |
| `worlds.ecs` | `World` for an arena, `Track` and `roll` for an endless road, `WallModel` for a level seen from inside, `Air` for the sky of a theme. Eight themes |
| `feel.ecs` | `Rig` and `Followed`, `shake`, `burst`, `blast`, `pop`, `FloatingText`, `Fading`, `Spinning`, `Bobbing`, `turned`, `whole`, and the mouse without naming the window |
| `sounds.ecs` | `sfx(Sfx.Coin)`, `MusicAction`, `MusicCalm`. The files come from `tools/build-arcade-sounds.py` |
| `display.ecs` | `HudLayer` with `HudTop`, `HudCenter`, `HudBottom`, and `Stat` |
| `panels.ecs` | `Card` for a choice, `Sheet` and `Fact` for an object, `Chip`, `Note`, and `Screen` for the start, the pause and the end |

`Rig: {show: half}` frames a whole field. `Rig: {offset: {0, 9, 7}}` follows the `Followed` entity, `ahead` moves where it looks, and `behind: true` turns with its front.
`World` and `Track` hold their own sun: add no `DirectionalLight`.
