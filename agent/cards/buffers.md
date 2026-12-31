words: Buffer, list, array, push, sort, grid, inventory, cells, map, path, stack, queue
# Lists, arrays and grids

```ecs
const W: u32 = 8;
const LEVEL: [u32; 8] = [0, 1, 1, 0, 0, 1, 0, 0];
mut cells: Buffer<u32> = [];
mut open: u32 = 0;
fn cell(x: u32, y: u32) -> u32 { return cells[y * W + x]; }
system Fill in Startup {
    cells.clear();
    for i in 0..W * W { cells.push(LEVEL[i % W]); }
}
system Watch when changed cells.count {
    open = 0;
    for v in cells { if v == 0 { open += 1; } }
}
system Toggle {
    if key_pressed(Key.Space) && cells.count > 0u32 { cells[3] = 1 - cell(3, 0); }
}
```

- An index is `u32` and under `.count`, or the program stops. A constant array has no `.count`: keep its length in a `const`.
- `push(v)`, `insert(i, v)`, `remove(i)`, `swap_remove(i)`, `clear()`, `append(&other)`. With `use std;`: `sort<Item.cost>(&mut list)`, `sort_down<Item.score>(&mut list)`, and a heap whose smallest is `heap[0]`: `push_min<Item.cost>(&mut heap, v)`, `let v = pop_min<Item.cost>(&mut heap);`.
- An enum indexes an array: `const PRICE: [u32; Kind] = [10, 25];` then `PRICE[kind]`.
- Things are entities, not rows: a bag is `(In, bag)`, a tile of a board is a `Tile` of `kit`. A list holds plain values that one module works on. Never a `Buffer<entity>`, never a `Buffer` passed to a function.
