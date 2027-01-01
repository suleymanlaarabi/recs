# Ground

```ecs
use ground;

valley : Ground { size: {128, 128} }
system Shape in Startup {
    if let &mut f = valley[HeightField] {
        ground_ready(&mut f);
        mut j: u32 = 0;
        while j < ground_rows(&f) {
            mut i: u32 = 0;
            while i < ground_columns(&f) {
                let p = ground_corner(&f, i, j);
                f.heights[j*ground_columns(&f) + i] = fbm(Vec3 {p.x, 0, p.y}, 30)*4;
                i += 1;
            }
            j += 1;
        }
    }
    emit GroundEdited {valley};
}
```

| Type | Use |
| --- | --- |
| `Ground` | A relief, drawn: `size`, `spacing` between heights, `color`, `cliff` color where the slope passes `steep`, `tile`. |
| `HeightField` | The heights, row by row along +Z, each row along +X. `ground_ready` sizes them. |
| `GroundEdited(target, low, high)` | Emit it after writing heights. `low` and `high` are local `{x, z}` bounds, the whole ground by default: only the tiles, slopes and paths they cover are rebuilt. |
| `SolidGround` | Write it on the ground, `Ground { SolidGround }`, for bodies and characters of `physique` to stand on it. |
| `height_at(ground, x, z)` | World height under a world point. `ground_height`, `ground_normal` and `ground_ray` work in local space on a `HeightField`. |

The ground is a root entity, placed by its position: it does not rotate or
scale. `Ground` is cut in tiles of 64 squares. Give `tile` a prefab derived from
`GroundTile` to change how it looks, for instance with a surface:
`prefab SnowTile : GroundTile { Snowy: {} }`.

`use navigation;` and `NavGround: {}` let walkers cross it. `use picking;` rays
hit it. Without drawing, put `HeightField` and `SolidGround` on any entity.
