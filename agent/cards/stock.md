words: item, inventory, bag, stock, recipe, craft, price, shop, buy, sell, coin, resource, stat, upgrade, bonus, effect, boost, slow, storage, factory
# Values, effects, items and recipes of `kit`

```ecs
use kit;
tag Reach()
tag Glow()
lamp : Cube { Stat<Reach>: {4} Bag: {20} (Holds, oil): {6} }
lens { Changes<Reach>: {add: 2} }
prefab Haze : Effect { Lasts: {3s} Changes<Reach>: {times: 0.5} }
prefab Warmth : Effect { Lasts: {5s} Stacks<Glow>: {2} Every: {1s} Heals: {1} }
oil { Item } glass { Item: {2} }
melt { (Needs, oil): {3} (Makes, glass): {1} }
fn fit() { lens.add((Affects, lamp)); }
system Act {
    if key_pressed(Key.H) { spawn Haze { (Affects, lamp) }; }
    if key_pressed(Key.M) && craftable(lamp, melt) { emit Craft {lamp, melt}; }
    if key_pressed(Key.O) { emit Give {lamp, oil, 2}; }
}
system Show for (s: Stat<Reach>) when changed s.now { println("{s.now} {held(lamp, glass)}"); }
on Refused(r) as Lacking { println("{r.lack}"); }
```

- What changes a value is an entity with `Changes<K>` and `(Affects, target)`: a tool, a place, an effect. Take the pair or the entity away and the value comes back by itself. Never write `now`.
- One prefab per effect, with only the components it needs, and yours beside them: `on Pulse(p)` reads them with `p.effect[Mine]`.
- `Give`, `Take`, `Pass`, `Craft` do all or nothing. A purse is a `Bag` that holds coins. A price, an upgrade and a unit to build are recipes: `on Crafted(c)` gives what is not an item.
- List what a recipe needs: `for n: (Needs, as kind) from melt { ... }`. What a bag holds: `for h: (Holds, as kind) from lamp { ... }`.
