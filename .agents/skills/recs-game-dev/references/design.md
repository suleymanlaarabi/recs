# Game design: play in the world, not in menus

The player goes somewhere, sees a real 3D object, acts on it, and the object answers. Design that loop first and the HUD last.

## Gameplay first

1. Write the core loop in one line of verbs before coding: "grab the dough, bake it, deliver it". If the verbs are "open, select, confirm", redesign.
2. Every action has a place: buy at the counter, upgrade at the workbench, start a mission at the vehicle, change the volume on the radio. The trip and its risks are part of the game.
3. Every action has an object with a recognizable shape: lever, door, crate, oven, phone. No floating buttons and no menu that replaces an object.
4. Carry, place, throw, push and drive real entities. A crate in the hands or on a shelf beats an inventory list.
5. Playable within seconds: no title page to read, no tutorial wall. The first room teaches by its layout, one mechanic at a time.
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

## HUD budget

- The center of the screen stays free. Nothing covers the player, the target or the path. Use corners, with a transparent `Root { hit: None }`.
- At most 3 permanent elements, and only what the player needs at every moment. Show the rest on change, then hide it.
- Icon + number, not label + number: `Icon { name: IconName.Coins }` then `Text { value: bind coins }`. One icon keeps one meaning in the whole game. `IconName` is listed in `src/syntax/ui.ecs`. For a missing icon use `Image`, never a word in its place.
- One contextual prompt at a time, on the object in focus, gone when out of reach.
- No panels stacked over the scene, no permanent list of controls. `Modal` is for pause and settings.

## Text budget

- Prompt: an icon, plus a key or one verb if needed. Objective: 5 words at most. Dialogue: one short sentence at a time.
- Never explain on screen what the scene shows. No lore paragraphs, no descriptions of mechanics, no subtitles under titles.
- Cut each string by half, then try to replace it with an icon, a sound or a movement.
- Icon-only controls still set `accessible_name`.

An explicit user request for a management or text-heavy game takes precedence over these budgets.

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
        tween(e.target[Color], to: #ff6a20, over: 300ms);
        tween(e.target[Transform3d].scale, to: {1.1, 0.9, 1.1}, over: 120ms);
    }
}
```

With a free mouse cursor, use `Pickable` and `on PointerClick(e)` from `use picking;` on the object instead of a UI button.

## Check before delivering

Take a screenshot during play and answer:

1. With the HUD hidden, is the goal still understandable and the game still playable?
2. Is the center free, with 3 permanent HUD elements at most?
3. Is any string longer than 5 words outside dialogue? Shorten or remove it.
4. Does each main action happen at a place, on a 3D object, with a visible answer? Test it with `--input`.
