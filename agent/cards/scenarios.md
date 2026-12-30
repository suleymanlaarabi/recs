words: scenario, given, expect, test, tick
# Scenarios

```text
scenario "Catching a coin gives a point"
requirement "Coins increase the score"
step 16ms
given spawn CoinPiece(at: Vec3 {REACH * 2, 0, 0}) {};
input 5-40:Right 50:Space 60:MouseLeft@480,360
at 60 expect score >= 1
at 60 expect any for t: Transform3d, Player where t.position.x > 1
end 80
```

- A click on a button of the HUD is `TICK:MouseLeft@X,Y` too.
- A scenario proves a rule, not a layout: take places and numbers from the names of the game, `COST`, `world_pose(gate).position`, never a copy, and compare with a margin: `lives < LIVES`.
- `given` is a statement that runs once at the end of `Startup`, after the first `on enter`: never call `restart()` in it.
- `expect` is a condition on globals, states (`Game.Over`), and queries: `any for ... where ...`, `(count for f: Foe where f.hp > 2) == 3u32`, `Foes.count == 2u32`.
- Input: `TICK:KEY`, `FIRST-LAST:KEY`, `TICK:MouseLeft@X,Y`, `Look@DX,DY`. Ticks start at 1. One tick is `step` long: 60 ticks of 16 ms are 0.96 s.
- A scenario with `input` also runs without it, and one expectation must then fail.
- Private names cannot be read.
