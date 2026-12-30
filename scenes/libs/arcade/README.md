# Arcade

Models, places, camera, effects, sounds and HUD for small games.

```ecs
use arcade;

screen : Window { title: "Game" size: {1280, 720} clear: #a8dcf0
    camera : Camera3d { Rig: {show: {9, 7}} AudioListener MusicCalm {} }
}
sky : Sky {}
ground : FlatGround(color: #7cc86a) {}
body : RobotModel { Followed color: #ff7a45 }
```

| File | Contents |
| --- | --- |
| `models.ecs` | Low-poly meshes named `*Model`. They stand on y = 0, face +Z, and `color` tints them |
| `places.ecs` | Parts of a place of your own: `Sky`, `Weather`, `LandMass`, `FlatGround`, `SeaWater`, `FarHills`, `RoomShell` |
| `feel.ecs` | `Rig` and `Followed`, `shake`, `burst`, `blast`, `pop`, `FloatingText`, `Fading`, `Spinning`, `Bobbing`, `turned`, `whole`, and the mouse without naming the window |
| `sounds.ecs` | `sfx(Sfx.Coin)`, `MusicAction`, `MusicCalm`. The files come from `tools/build-arcade-sounds.py` |
| `display.ecs` | `HudLayer` with `HudTop`, `HudCenter`, `HudBottom`, `HudStat` and `Gauge` |
| `signs.ecs` | `Pin` over a thing of the scene, `News` with `say` and `announce` |
| `panels.ecs` | `Card` for a choice, `Sheet` and `Fact` for an object, `Chip`, and `Screen` for the start, the pause and the end |

`Rig: {show: half}` frames a whole field. `Rig: {offset: {0, 9, 7}}` follows the `Followed` entity, `ahead` moves where it looks, and `behind: true` turns with its front.
`Sky` holds the sun: add no `DirectionalLight`. `skin` gives every panel the look of the game.
