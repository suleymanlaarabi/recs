words: list, table, order by, ranking, leaderboard, inventory, UiRowSource, rows
# Live lists in the UI

```ecs
use ui;
struct Guest(name: string, level: u32 = 1)
query Guests(id: entity, h: Guest)
event Raise(guest: entity)
ana { Guest: {"Ana"} }
bo { Guest: {"Bo", 3} }
screen : Window {
    cam : Camera3d { position: {0, 2, 8} }
    hud : Root { background: #00000000 padding: 20
        Column { gap: 6 width: 260
            for id, h in Guests order by h.name {
                Row { gap: 8 align: Center
                    Text { value: bind h.name grow: 1 color: #ffffff }
                    Text { value: bind "{h.level}" color: #ffffff }
                    Button { label: "Up" density: Compact on Activate { if let r = self[UiRowSource] { emit Raise {r.source}; } } }
                }
            }
        }
    }
}
on Raise(e) as LevelUp { if let h = e.guest[Guest] { h.level += 1; } }
```

- One root per row. The list follows spawns, despawns and changes of the ordered field.
- `self[UiRowSource].source` is the entity of the row.
