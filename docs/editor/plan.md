# Visual scene editor: plan

Status: step 1 in progress. Update the steps and the results here as the work advances.

## 1. Goal

`recs edit scene.ecs` opens a visual editor on a RECS scene:

- the hierarchy of the entities on the left, the rendered scene in the middle, the inspector of the selected entity on the right;
- entities, components and relations can be added, changed and removed;
- every change shows on the next frame, at 120 fps or more, without a compilation;
- the `.ecs` file is always the scene. There is no other scene format.

**Not in the first version:** writing systems visually, a material or animation editor, several people on one scene.

## 2. Targets

Measured on `scenes/port-soleil`, at 2133x1200 and 2880x1800, while dragging an entity and turning the camera.

| Measure | Target |
| --- | --- |
| Frame time, 99th percentile | under 8.3 ms (120 fps) |
| From the input event to the submitted frame that shows it | one frame |
| Selection of an entity | one frame |
| From the end of a gesture to the written file | under 100 ms, never on the frame thread |
| Compilation caused by a scene edit | none |

## 3. Decisions

1. **The source is the only truth.** The editor changes the text of the `.ecs` file where the value is written, and keeps comments and layout. Code and editor can be used in turn, and a diff stays readable.
2. **An edit goes two ways at once.** The running world changes now, the text follows. A drag changes the world at each frame and the text once, when the button is released.
3. **The world is compiled once, in an edit build.** Every component, relation and prefab of the program can be written, spawned and removed there. Ordinary builds contain none of this.
4. **The editor runs in the process of the scene**, like the panel of `--inspect`. Nothing is copied between processes to show a frame. The interface is written in RECS.
5. **`recs edit` stays beside it.** It owns the source, its syntax tree, the undo history, the watch on the files and the compilations. Both sides talk over a pipe, as `--control` does.
6. **The systems of the game do not run while editing.** `bind` fields do, or prefabs would not look right. What `Startup` creates is not in the file, so it appears only in Play.
7. **`--inspect` stays** the tool to look into a running game. Both share the same inspector code.

```text
recs edit (Rust)                          scene process (edit build)
  source text, AST, origins                 world, renderer
  undo history            <-- gesture --    hierarchy, viewport, inspector
  file watch, compiler    --- change -->    applies it to the world
        |
     scene.ecs
```

## 4. What exists, what is missing

| Need | Exists | Missing |
| --- | --- | --- |
| Scene in the middle | `View` draws a camera in a part of the window | Keep that part aligned with the pane of the interface |
| Panes, tree, long lists | `SplitPane`, `TreeView`, `VirtualList` | Lazy tree: Port-Soleil has more than 100,000 entity handles |
| Inspector | `src/inspect/editor.ecs`, `editor.rs` | Relations, components that no entity has yet, scenery |
| Selection in the scene | Ray in `engine/aim.c` | Outline of the selection, selection by rectangle |
| Move, turn, scale | Nothing | Handles drawn over the scene, snapping, local and world axes |
| Live edits of scenery | The compiler folds what nothing observes into templates (`src/native/instances.rs`) | Section 5.1 |
| Spawn any prefab | `spawn` in code | Generated table of spawners, one per prefab |
| From an entity to its text | Spans in the AST, until the scene is expanded | Section 5.2 |
| Text edits | Nothing reusable: `Program::rewrite` only changes the text in memory before a compilation | Edits by syntax node, written to the file |
| Undo | Nothing | Section 5.3 |
| Commands to a running game | `engine/control.c`, text lines | Edit commands, answers with identity |

## 5. Hard parts

### 5.1 Everything editable, still 120 fps

The compiler folds scenery into templates when no query reaches it and no command can move it. An edit build breaks both conditions. Two ways:

- **A. Fold nothing.** The renderer already keeps rows that do not move in clusters, apart from those that move (`engine/cache.c`). Simple, and every entity is an ordinary one. The cost in memory, load time and GPU time is unknown.
- **B. Unfold on demand.** Keep the templates, and take one copy out of its template when it is edited. Faster at rest, but it needs a runtime path for templates that are fixed today.

**Chosen: A**, by the user, without measuring first. Go back to B only if the prototype misses the targets. One hint in favor of A: a query over every `Transform3d` in `--inspect` did not slow the CPU side of Port-Soleil. That run drew nothing and still folded writes out, so it proves nothing for the GPU or for a fully writable world.

### 5.2 From an entity to the line that made it

**Built:** the parser notes the brace of each entity of the source (`Ast::sites`), and `src/inspect/scene.rs` writes a `__Site` component with a number after it. The expansion carries it through prefabs and loops like any component, and a query reads it, so nothing that has one is folded. An edit applies to every entity with the same number, which is what the line does. The chain of prefabs and the turn of a loop are not known yet: step 3 needs them.

What an edit does depends on the origin:

| The entity comes from | Editing it |
| --- | --- |
| A line of the scene | Changes that line |
| A child of a prefab instance | The user chooses: override this instance, or change the prefab for all. Where the language cannot express the override, only the second is offered |
| A turn of a loop | Shows the loop. The user changes the loop, or detaches the entity: it becomes a line of its own and the loop skips that turn |
| A value computed by an expression | Shows the expression. Replacing it by a number is asked first |
| `Startup` or a system | Read only, seen in Play |

The editor never replaces an expression or unrolls a loop silently.

### 5.3 Undo, and edits from outside

- One gesture is one undo step. A step holds the change of the text and the change of the world, both with their inverse.
- When another program saves the file, `recs edit` parses it again and compares. Different scene values are applied to the live world. Anything else compiles in the background.
- A file that does not parse keeps the last good scene on screen and shows the diagnostic.
- After a compilation a new process starts, restores the camera, the selection and the panes, then replaces the old one.

### 5.4 Play and Stop

Play starts the same edit build in a second process, with the edits made since the compilation applied first. Stop ends it. The edited scene is never touched, so there is nothing to restore. The first version plays in its own window. Playing in the middle pane comes later, if it is worth its complexity.

## 6. Steps

Each step ends with something that works and its measurements written in section 7.

### Step 0. Choose how scenery becomes editable

- [x] Way A: an edit build folds nothing (section 5.1).

### Step 1. Prototype: move one object

- [x] `recs edit FILE`, edit build, game systems stopped, free camera.
- [x] Viewport in the middle pane with selection.
- [x] Box around the selection.
- [x] A click selects the object, a double click goes inside, `Part` mode selects the exact piece.
- [x] Move handle on three axes.
- [x] Origins for entities written on a line of a scene, of a prefab or of a loop.
- [x] `position` written back to the file, comments and layout kept.
- [x] Undo and redo.
- [x] Full screen, camera of `FirstPerson`, arrows drawn in the scene from the middle of the object (`View.overlay`).
- [ ] Check the targets of section 2 in a window.

**Done when** an object of Port-Soleil follows the mouse within the targets, and the diff of the file is that one value. If this fails, review section 3 before going on.

### Step 2. Hierarchy and entities

- [x] Lazy tree with names, prefabs, search, and selection shared with the viewport.
- [ ] Add, delete, duplicate, rename, change the parent.
- [ ] Turn and scale handles, snapping, local and world axes, multiple selection.

### Step 3. Components, relations, prefabs

- [x] Every component that an entity has can be changed, added and removed, and the source follows.
- [ ] Every component can be added, even if no entity has it. Structs used only as data stay apart.
- [ ] Relations: list, add, remove, pick the target in the scene or in the tree.
- [ ] Prefabs: list, drop into the scene, arguments, override or change for all.
- [ ] Loops and expressions as in section 5.2.

### Step 4. Code and Play

- [ ] Files changed from outside, background compilation, process replaced without losing the view.
- [ ] Play and Stop.
- [ ] Diagnostics in the editor, with a jump to the line.

### Step 5. Finish

- [ ] Shortcuts, copy and paste, empty project, multiple files with `use`.
- [ ] Try it on a 3D scene, a 2D one and an interface.
- [ ] RFC, architecture and development guide.

## 7. Results

Code: `src/inspect/scene.rs` (edit build, changes of the text), `scene/text.rs` (values as text), `scene.ecs` (window, camera, arrows, panes, selection), `scene/tree.ecs` (tabs and tree on the left), `editor/saved.rs` (functions that keep, restore and print each field), `floating.ecs` (the place of the panel of `--inspect`), `editor.ecs` (the inspector of both).

The process prints the values of a component before and after a gesture (`@edit was`, `@edit set SITE KIND FIELD`). Only the values that differ are written.

2027-01-02, headless, debug compiler:

- A small scene with text, enum, bool, duration, vector, number, entity, tag, a state with fields, a prefab and a loop: each change wrote one value or one line, the file still passed `recs check`, and undoing all of it gave the same file back.
- Port-Soleil: 140,270 entities can be edited, none folded. It opens in 70 s at `-O0`. A drag of an arrow and of a scale on a wind turbine changed one line of `main.ecs`, which still passed `recs check`.
- Not checked: a real window, redo, typed text, and the frame time.

Known limits: resources, buffers and relations are read only. A value computed by code is locked as a whole field: `{i * 1.5, 2, 0}` locks the three axes. A component that no entity of the scene has is not offered. A file changed by another program stops the writing until the editor starts again.

## 8. Open questions

- Can the edit build start with less optimization and keep 120 fps? Builds of the scenes of the repository take from 2 to 53 s, which decides how step 4 feels.
- Does a prefab child need new syntax to be overridden from an instance?
- Does a detached entity of a loop need a syntax of its own, or is a condition in the loop enough?
- Should the values changed during Play be kept on request?
