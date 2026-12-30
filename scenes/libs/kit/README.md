# Kit

Bricks that any game can combine. A brick is a component or a relation, its system and its events. Each file stands alone.

| File | Contents |
| --- | --- |
| `move.ecs` | `Velocity`, `Gravity`, `Drag`. `Walk` with a `Goal`, `Chases` or `Follows`. `Projectile` |
| `route.ecs` | `Stop`s linked by `After`, walkers with `Heads`, `Walked`, `Paved`, `Closed` |
| `touch.ecs` | `Touch`, the relation `Touching`, `Touched`, `Parted`, `Crowded` |
| `life.ecs` | `Health`, `Regen`, `Grace`, `Invulnerable`, `LifeBar` |
| `board.ecs` | `Board` of `Tile` entities, `On`, `Beside`, `Steps` and `Leads` to an `Exit`, `Cluster` of one `Suit` |
| `chance.ecs` | `Dice` of an entity |
| `place.ecs` | `on_ring`, `on_grid`, `on_field`, `along`, and decor with `Loose` that leaves the `Room` of others |
| `stream.ecs` | `Stream` of arrivals with `Held` and `Arrival`: waves, customers, traffic |
| `stats.ecs` | `Stat<K>`, a value that `Changes<K>` with `Affects` modify |
| `effects.ecs` | `Effect` with `Lasts`, `Every`, `Harms`, `Heals`, `Stacks<K>`, and `Pulse` |
| `stock.ecs` | `Item`, `Bag`, `Holds`, `Give`, `Take`, `Pass`, recipes with `Needs` and `Makes`, `Craft`, `Refused` |

`recs guide <file> kit` prints all that it offers. The cards `agent/cards/kit.md` and `agent/cards/stock.md` have compiled examples. `agent/tests/kit.rs` plays every file.

Measured on 2026-12-30 without a window, `-O3`, mean CPU time per tick:

| Case | Time |
| --- | --- |
| `Touch`, 1,000 moving balls | 0.20 ms |
| `Touch`, 10,000 moving balls | 2.3 ms |
| `Heads`, 10,000 walkers on a route | 0.30 ms |
| `Steps` of 10,000 tiles, all found again | 0.50 ms |
| `Stream`, 1,000 at once (P95) | 0.001 ms |
| `Stream`, 10,000 at once (P95) | 0.007 ms |
| `Stat`, 10,000 values and 20,000 effects at rest | 0.03 ms |
| `Craft`, 1,000 recipes per tick | 0.25 ms |
| `Craft`, 10,000 recipes per tick | 2.2 ms |
