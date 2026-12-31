# Game design: real choices, in a real place

Design the loop first: what the player does, decides and sees change. Then the content that varies it, then the interface that makes the decisions readable. The genre says how much interface: a game of reflexes or exploration shows little, a game of decisions (management, strategy, cards) shows all that a decision needs.

## A complete game

- A choice that returns every few seconds, where each answer is sometimes right. The player who repeats one option must lose to the one who adapts.
- Growth: after five minutes the player has something new, not only bigger numbers.
- Content as data: a table with named fields, one row per element, one system that reads it. An element earns its place when it changes what the player does.
- Something new every 30 to 60 seconds, a peak, an end that shows what the player did.
- A start with one button, a pause, an end. `Screen` of `arcade` does the three.

## Gameplay first

1. Write the core loop in one line of verbs before coding: "grab the dough, bake it, deliver it". If the verbs are "open, select, confirm", redesign.
2. Every action has a place: buy at the counter, upgrade at the workbench, start a mission at the vehicle, change the volume on the radio. The trip and its risks are part of the game.
3. An action on the world has an object with a recognizable shape: lever, door, crate, oven, phone. A choice among several options with prices and effects is a row of `Card`s.
4. Carry, place, throw, push and drive real entities. A crate in the hands or on a shelf beats an inventory list.
5. Playable within seconds: one button, no tutorial wall. The first room teaches by its layout, one mechanic at a time.
6. Offer choices with a cost: distance, time, danger, limited hands. Waiting for a bar to fill is not gameplay.

## Show state in the world

| Instead of | Do |
| --- | --- |
| "Oven ready" message | Glow, smoke, a bell |
| Stock counter | Crates that fill or leave the shelf |
| Health bar on an enemy | Damage color, limp, missing parts |
| Objective paragraph | Light, open door, path, one `MapPin` icon |
| "Not enough money" popup | Object shakes, dull sound, price tag turns red |
| Shop or upgrade window | Items on display with a price on a `Text3d` tag |
| "You win" page | The place changes, then a short word |

Every action gets an immediate answer from the object itself: `tween` on scale or color, a sound, a particle burst. Target under 100 ms.

## Interface

- Everything the next decision needs is visible, grouped by corner: resources, what comes next, the choices with their price and effect. Nothing else.
- The center stays free during play. Nothing covers the player, the target or the path.
- Use the panels of `arcade` first: `Card`, `Sheet` with `Fact`, `Chip`, `Screen`, `Stat`, `Gauge`. A `Pin` with a `Dial` follows a thing of the scene, `say` and `announce` give news that leaves, a `Tooltip` holds the words.
- Information is in the interface, never a pile of unexplained objects in the scene.
- `hit: Children` on a layer lets the mouse through and keeps its buttons. `hit: None` also disables everything inside.
- Icon + number. One icon keeps one meaning in the whole game. `IconName` is listed in `src/syntax/ui.ecs`.
- One contextual prompt at a time, on the object in focus, gone when out of reach.

## Text budget

- Prompt: an icon, plus a key or one verb if needed. Objective: 5 words at most. Dialogue: one short sentence at a time.
- Never explain on screen what the scene shows. No lore paragraphs, no descriptions of mechanics, no subtitles under titles.
- Cut each string by half, then try to replace it with an icon, a sound or a movement.
- Icon-only controls still set `accessible_name`.

## Example: one icon prompt, an object that answers

`focus` and `Interact` come from `use interaction;`. The anchor hides itself when `focus` is `nobody`.

```ecs
use ui;
use interaction;

tag Oven()
tag Prompt()

screen : Window {
    title: "Oven" size: {960, 540}
    eye : Camera3d {
        FirstPerson
        CameraCanvas: {width: 960, height: 540}
        position: {0, 1.6, 3}
        CameraRoot {
            Icon {
                Prompt UiWorldAnchor: {camera: screen.eye, point: {0, 0.8, 0}, offset: {-16, -16}}
                name: IconName.Hand position: Absolute width: 32 height: 32 color: #ffffff
                visibility: Collapsed
            }
        }
    }
}
sun : Spatial { DirectionalLight: {ambient: 0.5} rotation: {-50deg, 30deg, 0} }
oven : Cube { Oven Interactable: {range: 2.5} position: {0, 1, 1} color: #40302c }

// One prompt for the whole game, on the object in focus.
system PlacePrompt for (a: UiWorldAnchor, Prompt) after FocusInteraction {
    a.target = focus;
}
// The object answers: no message, no gauge.
on Interact(e) {
    if let o = e.target[Oven] {
        e.target.add(Tween<Color>, {to: #ff6a20, over: 300ms});
        e.target.add(Tween<Transform3d.scale>, {to: {1.1, 0.9, 1.1}, over: 120ms});
    }
}
```

With a free mouse cursor, use `Pickable` and `on PointerClick(e)` from `use picking;` on the object instead of a UI button.

## Check before delivering

Take a screenshot during play and answer:

1. Can a new player say what to do next, what each choice costs and what it changes?
2. Is the center free, and is each text readable, whole and not covered?
3. Does a player who does nothing lose, and does one who repeats a single option do worse than one who adapts?
4. Does each main action happen at a place, on a 3D object, with a visible answer? Test it with `--input`.
