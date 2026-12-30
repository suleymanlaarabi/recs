# This step: the interface

The game can be played and has its look. Redo its interface so that it could be sold. Change no rule.

- First list for yourself what the player needs at each moment, then give each piece the first of these places that works: 1. on the thing itself, by its color, its shape, its movement; 2. over the thing, a `Pin` with a `Dial` or an icon; 3. in a corner, a `HudStat` or a `Gauge`; 4. under the pointer, a `Tooltip`; 5. as news that leaves by itself, `say` or `announce`. What finds no place is not needed: remove it.
- No sentence stays on the screen while one plays, except in a game whose matter is text. Aim under fifteen words at once: the result of `look` counts them. An icon and a number are enough, a unit or a name is not repeated beside its icon.
- What speaks of a thing of the scene follows it with a `Pin`, and never sits at guessed pixels.
- Corners and edges hold the rest, grouped by meaning, aligned on the same margins. The middle belongs to the game.
- What belongs to this game alone, its resources, powers, choices, goals, has a painted icon: list them all, then call `draw` once, before the first edit. Common signs, pause, sound, arrows, stay `IconName`. Never draw a picture with code or with small nodes.
- Three sizes of text and no more: 34 or more for what is watched, 18 for names, 14 for the rest and nothing smaller.
- One style that belongs to this world, chosen in `skin` and in the shape of the panels: color, line, corners, density. Draw a frame of your own with `Row`, `Column` and `Stack` when the usual panel looks like any other.
- Every control has its states: at rest, under the pointer, chosen, not available, recharging.
- The start, the pause and the end are part of the look: the place stays visible behind, one title, one action, no page of rules.
- Correct every fault that `look` reports about the interface.
