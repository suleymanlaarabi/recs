# Hivernage — plan of the first version

Working title. A first-person Viking colony game, solo, Linux, on one machine.

## 1. The game

**Promise.** You are one of the clan, not a cursor above it. You build with your own hands, you know every face, and winter judges what you did in summer.

**Pillars.** Every feature serves at least one, or it is cut.

1. **Winter is an exam you can read.** Food, firewood and warmth are seen in the world: stacks, drying racks, smoke, frost on walls.
2. **People, not workers.** Each colonist has skills, needs, bonds, grudges and memories that change what they do.
3. **Leaving is a gamble.** The longship brings what the valley lacks, but takes hands away and may not bring them back.
4. **The land changes.** The fjord freezes into a road, snow buries paths, the thaw floods the low ground.

**Year.** About 60 minutes: spring 10 (repair, plan), summer 20 (gather, build, sail), autumn 10 (store, slaughter, prepare), winter 20 (hold, decide, survive). Six winters make a campaign, then endless.

**Moments.**
- Seconds: chop, carry, place, hit. Each gesture has a sound, debris and a visible result.
- Minutes: assign the clan, finish a roof before the storm.
- A season: who sails and who stays.
- A run: the saga, a written chronicle built from what happened.

**Choices that make tension.** Burn the fine wood or keep it for the ship. Take the strongest on the raid or leave them against the wolves. Feed the wounded stranger. Cross the ice to shorten the way, and risk it breaking.

**Failure.** The clan can die. The run ends with its saga and unlocks starting traits, never raw power.

**Interface.** Almost none. A compass, what you hold, and the winter stock on a carved board in the longhouse.

## 2. Content of version 1

| Content | Count |
| --- | --- |
| Home valley, 512 × 512 m, with fjord, forest, slopes | 1, seeded |
| Colonists alive at once | 12 |
| Traits / skills / needs | 24 / 6 / 5 |
| Building pieces | 40 |
| Items / recipes | 40 / 35 |
| Expedition islands (generated from biomes) | 5 biomes |
| Creatures / bosses | 6 / 3 |
| Events with a choice | 30 |
| Seasons and weathers | 4 / 5 |

Out of scope: multiplayer, controller, Windows, caves, mounts, free terrain digging.

**Look.** Low poly, flat colors, strong light: warm inside, blue outside. All shapes are `mesh` recipes or `.glb` files.

**Budget.** 240 fps at 2880 × 1800, with 12 colonists, 4,000 trees and 600 building pieces.

## 3. ECS model

| Need | Entity and components | Relations |
| --- | --- | --- |
| Colonist | `Person`, `Hunger`, `Warmth`, `Rest`, `Mood`, `enum Doing` | `Bond(strength)`, `Grudge`, `Sleeps` |
| Trait | One entity for each trait, with its `Affects` (`kit/stats`) | `Has` |
| Memory | An entity with `Memory`, and `Expires` | `About`, `Of` |
| Work | An entity with `Task`, one small component for its kind: `Fell`, `Haul`, `Build`, `Cook` | `On`, `Claims`, `After` |
| Resource in the world | `Tree`, `Rock`, `Bush`, with `Health` | `Yields(count)` |
| Item kind, stock | `kit/stock`: `Item`, `Bag`, `Holds`, recipes with `Needs`, `Makes` | |
| Building piece | Kind entity `Piece`; placed entity with `Site` then `Built` | `Of`, `Socket`, `RestsOn` |
| Shelter and heat | `Fire`, `Room` found again only when a piece changes | `Inside`, `Heats` |
| Season, weather | `resource Year`, transitions | |
| Danger | `Creature`, `Health`, one component for each behavior | `Hunts`, `Flees` |
| Expedition | `Voyage`, island spawned under one root | `Aboard` |
| Saga | An entity for each deed, written from events | `About` |

Rules of the code:
- A behavior is a component and a system. No `kind` field with a `match` that grows.
- Content is data: a new tree, dish, trait or piece is a new entity, with no new system.
- Needs run `every 500ms`, decisions when a task ends or a need crosses a line, never each tick for everyone.
- One folder for each subject: `land/`, `people/`, `work/`, `build/`, `stock/`, `season/`, `danger/`, `voyage/`, `saga/`, `ui/`.

## 4. What RECS lacks

Each one is fixed in RECS before the milestone that needs it. Work stops there until the design is agreed. Checked on 2027-01-01 by reading the RFC, `engine.ecs` and `scenes/libs`.

### R1. Prefabs as values (language) — before M2

A catalog cannot say what it builds: `spawn` takes a prefab written in the source, so each new piece needs a new `match` branch.

```ecs
struct Piece(makes: prefab<Spatial>)
wall { Piece: {WallPrefab} }
spawn piece.makes { position: at };
```

### R2. One holder per target (language) — before M3

`exclusive` limits the source only. "One colonist per task, one task per colonist" is checked by hand.

```ecs
relation Claims() exclusive unique   // one target per source, one source per target
```

A second claim replaces the first, as `exclusive` does.

### R3. World values in surfaces (compiler and renderer) — before M4

A surface cannot read the world. Snow on 5,000 entities means 5,000 writes at each change.

```ecs
resource Weather(snow: f32 = 0, wet: f32 = 0)
surface Bark(tint: Color) { return Material {color: lerp(tint, #ffffff, Weather.snow * p.normal.y)}; }
```

### E1. Heightfield ground (engine and physique) — before M1

`DynamicMesh` can draw terrain, but `physique` only has boxes, spheres, capsules and cylinders. The player and bodies need a ground shape, and a fast `height_at`.

```ecs
Ground(size: Vec2, heights: Buffer<f32>)   // drawn, collided with, queried
```

### E2. Navigation on open ground (library) — before M3

`navigation` links rectangles and walkways, ignores slopes and obstacles, and reads the whole map again after a change. It needs ground cells from `Ground`, blockers added by pieces, updates limited to the touched cells, and shared routes.

### To measure before deciding — M1

- 4,000 trees: draw and shadow cost, distant detail.
- Wind in trees and grass: surfaces color points but do not move them. This may become R4.
- `first ... by distance` over thousands of rows: `spatial` may already answer it.

## 5. Milestones

Each ends with a playable build, a headless screenshot, and a measure at 2880 × 1800.

| M | Content | Needs | Done when |
| --- | --- | --- | --- |
| 1 | Valley, fjord, forest, first-person walk, sky and light | E1 | Walk from shore to summit at 240 fps |
| 2 | Fell, carry, stack; place a longhouse piece by piece | R1 | A closed house built from wood felled by hand |
| 3 | Five colonists: tasks, hauling, building, eating, sleeping | R2, E2 | The clan builds a second house alone |
| 4 | First winter: cold, fire, food, snow, frozen fjord | R3 | A careless clan dies, a prepared one lives |
| 5 | People: traits, bonds, grudges, memories, events, saga | | Two runs tell two different stories |
| 6 | Longship, islands, creatures, combat | | A voyage can be won or lost |
| 7 | Six years: progression, three bosses, balance | | A campaign can be finished |
| 8 | Menus, saves, settings, sound, music | | A stranger could play it without help |

**M4 is the verdict.** It holds the whole loop in small. If it is not fun there, change the design before adding content.

## 6. Risks

- **First person and management.** Giving orders while walking can be slow. Answer in M3: orders given by pointing, and a carved map in the longhouse.
- **Faces.** Caring for people needs recognizable colonists: silhouettes, colors, voices. Prototype in M3 with `characters`.
- **Content volume.** Forty pieces and thirty events are work of their own. The data model must make each one cheap.
- **Sound.** There is no source of music or recordings yet.
