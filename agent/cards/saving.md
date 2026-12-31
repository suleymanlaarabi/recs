words: save, persist, settings, profile, best score, record, progress, load, keep, storage
# Saving

`settings` holds the choices of the player and is written alone. `save` holds a game in slots.

```ecs
use engine;
use persist;
resource Run(score: u32 = 0)
save Career { best: u32 = 0, games: u32 = 0 }
const SLOT = "main";
system OpenCareer in Startup { if save.exists(SLOT) { save.load(SLOT); } else { save.create(SLOT); } }
fn finish_game() {
    if save.active {
        Career.games += 1;
        if Run.score > Career.best { Career.best = Run.score; }
        save.commit();
    }
}
system End { if key_pressed(Key.Enter) { finish_game(); Run.score = 0; } }
```

- The game needs `id = "studio.name"` under `[game]` in `recs.toml`. Forge writes it.
- Loading ends later: `on SaveLoaded as Ready { ... }`, `on SaveFailed(e) as Warn { ... }`.
- Tests start with an empty storage: a scenario cannot rely on an old save.
