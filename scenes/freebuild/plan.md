# Freebuild

A flat field to train building and editing as in Fortnite, without a network. Rules and numbers are copied, not the look.

Run: `target/debug/recs run scenes/freebuild/main.ecs -O3`

| File | Subject |
| --- | --- |
| `feel.ecs` | Every number of the feel. `~` marks an estimate |
| `lattice.ecs` | The grid in half steps, and who stands where |
| `shapes.ecs` | One `MeshData` for each form, for drawing, collision and aim |
| `rays.ecs`, `body.ecs`, `room.ecs` | Rays, movement at 240 Hz, room around the body |
| `controls.ecs`, `camera.ecs` | Keys, settings, eye |
| `build.ecs`, `pieces.ecs`, `support.ecs` | Aim and turbo, life of a piece, collapse |
| `edit.ecs`, `board.ecs` | What a drawing means, and the tiles on the screen |
| `tools.ecs` | Pickaxe and pump |
| `training.ecs`, `hud.ecs`, `menu.ecs` | Reset, race, numbers, options |

## State

- **Done**: movement, four pieces, turbo, edits, pickaxe, pump, health, collapse, reset, race to 10 storeys, menu with keys and sensitivities.
- **Measured on recordings of the game** (YouTube tutorials in 60 fps, a cell of 5.12 m gives the scale; `=` in `feel.ecs`): the eye 1.38 m high and 3.45 m back; a stair goes to the next cell from 3.6 m, a floor from 2.95 m; jump and gravity; a jump through a fresh stair rises to 2.0-2.3 m instead of 1.4 m (`Propel` in `room.ecs`); a wall near the top of a stair stands above it; looking down from there builds the next stair one storey lower (double ramp); fast 90s take 0.67 s for each storey.
- **Verified**, without a window: 90s with the rhythm of the recording climb 5 storeys at 0.67 s each in 5 of 8 timings, the 3 others jump too late; double ramp in the order of the recording; slide, climb; random play of 24 s with double jumps and sprints, 12 runs without a body in a piece. CPU: 0.33 ms at most for a frame.
- **Editing** follows recordings: a stair and a roof lie their tiles flat near their foot, under a sketch of the shape to come, so the far tiles can be aimed at; picked roof corners rise; a stair keeps its path and greys the rest. From the middle of a side the stair turns, from a corner it makes a half, an L or a U.
- **Boost**: a stair built during a jump, or 150 ms before, throws the body up and forward, when it crosses the body or when the feet first touch it. Sweep of 52 timings (flat, sprint, ramp, tool changed in the air): 46 throw. The 6 others: 3 clicks just around a jump made far from the next cell, 3 jumps asked after the end of the ramp.
- **Estimated**: the forward push (`THRUST`), the boost at the landing, the height of the board; in the rise of a jump, a stair that passes under the head goes through the body (`mean`); jump fatigue (`TIRED`), slide, climb, sprint speed, air control.
- **Not verified**: the feel in the hands, the frame rate in a real window.
- **Next**: the 3 late timings of the 90s that fail, arrows on the tiles of a stair, what the player still feels wrong, then the `~` numbers: sprint speed, air control, jump fatigue, slide, climb, pace of the turbo.
- **Left out**: doors that close, sprint energy, stone and metal.
