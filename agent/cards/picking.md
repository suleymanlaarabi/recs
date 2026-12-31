words: picking, Pickable, PointerClick, raycast, cursor, select, place, drag, click, grid
# Clicking the scene

```ecs
use picking;
screen : Window { cam : Camera3d { position: {0, 9, 7} look_at: {0, 0, 0} } }
struct Placed(tile: Vec2)
resource Shop(stock: u32 = 6)
ground : Cube { Pickable position: {0, -0.1, 0} scale: {12, 0.2, 12} color: #6a994e }
on PointerClick(e) as Put {
    let tile = Vec2 {floor(e.position.x) + 0.5, floor(e.position.z) + 0.5};
    if e.target == ground && Shop.stock > 0 && !(any for p: Placed where p.tile == tile) {
        Shop.stock -= 1;
        spawn Cylinder { Placed: {tile} position: {tile.x, 0.5, tile.y} scale: {0.6, 1, 0.6} color: #bc4749 };
    }
}
```

- `Pickable` works on root entities: the pose of a parent is not composed.
- Events: `PointerEnter PointerLeave PointerClick PointerDown PointerUp PointerDrag`, with `target position normal distance screen button`.
- `raycast(origin, direction, limit)` gives `hit.target`, or `noPick`.
