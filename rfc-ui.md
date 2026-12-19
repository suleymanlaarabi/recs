# RFC 0002 — Retained user interfaces in RECS

**Status — Draft proposal.** This document specifies a target for the compiler, the standard library and the native renderer. The examples use proposed syntax. See the [implemented contract](docs/rfc.md#scrolling-and-query-children), [runnable editor](examples/ui/03-editor/example.ecs) and [validation record](roadmap.md#phase-3-evidence) for current support.

The [language RFC](docs/rfc.md) defines entity identity, publication, queries, derived values, events and scheduling. Those rules continue to apply. This draft proposes additions to that contract. Accepted language changes must be incorporated into the language RFC when implemented.

## 1. Design goals

A developer should be able to build a HUD, a resizable inventory or a multi-pane editor with the same entities, prefabs and systems used for the rest of the application.

- Give every visual element an ordinary entity handle. Allow systems to query layout results, change properties and compose behaviors.
- Declare the initial tree once. Preserve identity, focus, selection and scroll state across unrelated updates.
- Express a live dependency at the property that consumes it. Keep actions in systems and event handlers.
- Resolve property names, defaults, component access, static topology and fixed dependencies ahead of time.
- Make the cost of a change depend on the affected data. A static screen should require no recurring tree traversal on the CPU.
- Keep text editing, keyboard navigation, accessibility and localization possible from the first layout design.

The initial target is a window-space overlay. World-space panels, browser compatibility, a CSS parser, arbitrary script evaluation and a visual editor are outside the initial contract.

## 2. A complete screen

```ecs
use engine;
use ui;

mut coins: u32 = 1250;
mut compact = false;

prefab Card : Column {
    background: #191b20
    border: {1, #30333b}
    radius: 16
    padding: 20
    gap: 12
}

prefab Heading : Text {
    size: 22
    weight: Bold
    color: #ffffff
}

app : Window {
    size: {1280, 720}

    screen : Root {
        background: #101114
        padding: 24
        gap: 20

        Row {
            align: Center
            justify: SpaceBetween

            Heading { value: "Inventory" }
            Text { value: bind "{coins} gold" color: #ffcc55 }
        }

        Row {
            grow: 1
            min_height: 0
            gap: 16

            sidebar : Card {
                width: bind if compact { 160 } else { 240 }

                Heading { value: "Filters" }
                toggle : Button { label: "Toggle width" }
            }

            Card {
                grow: 1
                min_width: 0

                Heading { value: "Items" }
                Scroll {
                    grow: 1
                    min_height: 0
                    Column {
                        gap: 8
                        Text { value: "Apples" }
                        Text { value: "Pears" }
                    }
                }
            }
        }
    }
}

on Activate(action) {
    if action.target == app.screen.sidebar.toggle {
        compact = !compact;
    }
}
```

The button emits the same action for pointer, keyboard, controller and accessibility activation. The handler changes application state. The sidebar observes that state. Its sibling receives the remaining width through layout. The coin label has no dependency on the sidebar.

## 3. Language and library boundary

| Facility | Existing foundation | Proposed addition |
| --- | --- | --- |
| Visual trees | Nested entities, named paths, `ChildOf` | Stable sibling order and window roots |
| Properties | Prefab inheritance, parameters, `expose` | Optional component materialization and typed shorthand |
| Composition | Prefab children and scene expansion | Named child slots |
| Reactivity | `derive`, row projections, `when changed` | `bind` on an initializer field |
| Collections | Queries, spawn, despawn, publication | Persistent query-driven children |
| Interaction | Typed events and window input | Ordered input records, targeting, focus and visual states |
| Rendering | Native window and frame submission | Layout, text measurement, clipping and overlay batches |

`use ui;` imports the UI declarations. Applications using only the engine pay no UI initialization cost. A UI-only window needs no camera. The compiler diagnoses conflicting imports at the use site and identifies both declarations.

The library owns prefabs, property aliases, themes, control behavior and semantic roles. Native code supplies reusable operations such as text shaping, flex resolution, spatial lookup and GPU submission. The compiler must not recognize application widget names such as `InventoryCard` or `Button` to implement their behavior.

### 3.1 Primitives

| Prefab | Default behavior |
| --- | --- |
| `Root` | Fills its window, column flow, clips to the viewport |
| `Node` | Transparent box, column flow |
| `Row`, `Column` | Node with the corresponding main axis |
| `Stack` | Overlapping children in one content rectangle |
| `Text` | Intrinsically measured text leaf |
| `Image` | Intrinsically measured image leaf |
| `Icon` | Square leaf for a named, monochrome catalog symbol |
| `Scroll` | Clipped viewport with one content child, vertical by default |
| `VirtualList` | Scroll viewport that materializes a range of query rows |

`Panel`, `Button`, `Checkbox`, `Slider`, `TextInput`, `Tooltip`, `Modal`, `Tabs`, `SplitPane`, `TreeView` and `Table` are library compositions. A user prefab has access to the same primitives and interaction APIs.

`Button` and `Checkbox` lay out composed children as visible content. The
label is the fallback accessible name for either form. An `Icon` takes an
`IconName`, inherits the foreground color and defaults to 24 logical pixels.
Its mask is cached at the physical drawing size and painted through the
shared UI atlas.

### 3.2 Components and ownership

The following names describe the public data model. Physical storage may be specialized when observable ECS behavior is preserved.

| Component | Data | Writer |
| --- | --- | --- |
| `UiNode` | Membership | Tree construction |
| `UiSize` | Preferred and limiting sizes, aspect ratio | Author |
| `UiSpacing` | Margin and padding | Author |
| `UiFlex` | Direction, wrapping, gaps, alignment | Author |
| `UiFlexItem` | Basis, grow, shrink, self alignment | Author |
| `UiPosition` | Flow mode, offsets, stacking level | Author |
| `UiBackground`, `UiBorder`, `UiRadius`, `UiShadow` | Independent decoration records | Author |
| `UiAppearance` | Visibility, opacity, overflow | Author |
| `UiText`, `UiFont` | Owned string and typography | Author |
| `UiImage` | Asset, fit, tint | Author |
| `UiScroll` | Requested offset and enabled axes | Control or application |
| `UiInput` | Hit policy, focus policy, disabled state | Author |
| `UiInteraction` | Hovered, pressed, focused, focus visible | Input systems |
| `UiSemantics` | Role, accessible name, value, actions | Control or application |
| `UiLayout` | Local border box, content box, baseline, content extent | Layout systems |
| `UiClip` | Effective clip chain reference | Presentation systems |

Each row marked author may be initialized by a prefab, driven by a binding or written through ordinary ECS access. Computed outputs are read-only to application code. A query observes actual component membership. Omitted decorations, interaction and scrolling require no corresponding component. A plain container emits no geometry of its own.

An optional exposed property such as `background` introduces its component when supplied by the prefab, instance, binding or state. The compiler resolves the union of required fields before constructing the entity. Switching visual states never adds or removes components. An explicitly added transparent background still matches a background query.

The proposed optional exposure syntax keeps the component definition in the library.

```ecs
prefab Surface : Node {
    expose optional UiShadow as drop_shadow
}

Surface {}
Surface { drop_shadow: {0, 4, 16, #00000040} }
```

Only the second instance requires a shadow record. An optional field exposure uses the component defaults for all remaining fields. Missing required fields are diagnosed when the component is materialized. Two aliases for the same record share one component and obey the same overlap checks.

### 3.3 Identity, order and lifetime

A root is a direct child of a window. Multiple roots are allowed. Each root has independent layout constraints and participates in the window's stacking order. A UI child belongs to its nearest direct UI parent through `ChildOf`. A broken chain to a window makes the subtree inactive. Attaching it again refreshes inherited values, measurements and input eligibility.

Static siblings follow expanded declaration order, including loops and slots. A dynamic child appends at publication. Reparenting appends to the new parent. A same-parent reorder changes the ordered child index without changing handles. Storage row movement never determines visual order. Concurrent insertions requiring a specific order need explicit producer ordering.

Ordinary parent despawn still detaches children. The library provides `despawn_tree(root)` for explicit recursive removal. It snapshots the published descendants at the call and queues child-first despawns. Managed repeated rows own their generated entities and release them when their source leaves. Removing a window releases presentation resources, focus and capture for that window.

## 4. Authoring reusable controls

### Slots

```ecs
prefab Section(title: string) : Column {
    gap: 12
    Heading { value: title }
    Card { slot children }
    Row {
        justify: End
        slot actions
    }
}

Section(title: "Audio") {
    Text { value: "Output device" }
    actions {
        Button { label: "Reset" }
        Button { label: "Apply" }
    }
}
```

A slot is a compile-time insertion point. Unqualified children fill `children`. Named groups fill other slots in source order. Empty slots contribute no entities. The group itself adds no wrapper. Arguments and child expressions resolve in the caller's lexical scope. The inserted entities become children of the physical insertion parent. Static paths follow the expanded tree.

A prefab without slots retains normal child appending. Duplicate slots, ambiguous group names, unknown groups, unplaced children and duplicate names after expansion are errors. Slots inherit with the prefab. An instance cannot replace a slot declaration.

### Themes and state

```ecs
struct Palette(surface: Color, accent: Color, ink: Color)
const theme = Palette { surface: #191b20, accent: #5865f2, ink: #ffffff };

prefab PrimaryButton : Button {
    background: theme.accent
    color: theme.ink
    radius: 8
    padding: {10, 16}

    hover { background: #6875ff }
    pressed { background: #4752c4 }
    disabled { opacity: 0.5 }
}
```

Theme values are typed data. A mutable palette uses explicit bindings. Font family, size, weight, line height, language, text direction and foreground color inherit from the nearest supplying ancestor. Other properties use local defaults. An explicit local value stops inheritance for that field.

State blocks override individual presentation fields. Priority from low to high is base, `hover`, `focus_visible`, `pressed`, `disabled`. Disabled controls lose hover and press eligibility. Focus indication uses an outline that consumes no layout space. State blocks may change colors, shadows, outline and opacity. Geometry changes use explicit bindings to avoid accidental hover-driven layout loops. An underlying binding remains current while masked by a state. Removing the override reveals the latest base value.

## 5. Values and box model

Coordinates use logical pixels, origin at the top left, positive X right and positive Y down. Layout uses finite floating-point values. The renderer converts to physical pixels using the window scale. Shared edges snap consistently at rasterization. Pointer coordinates use the inverse scale.

| Property | Accepted values | Default |
| --- | --- | --- |
| `width`, `height` | Logical pixels, percentage, `Auto` | `Auto` |
| `min_width`, `min_height` | Pixels or percentage | 0 |
| `max_width`, `max_height` | Pixels, percentage, `None` | `None` |
| `aspect_ratio` | Positive width divided by height, or `None` | `None` |
| `padding`, `margin` | One, two or four pixel values | 0 |
| `gap` | One value or row and column gaps | 0 |
| `border` | Width and color, uniform or per edge | Zero width |
| `radius` | One or four circular radii | 0 |
| `background`, `color` | RGB or RGBA | Transparent, inherited white |
| `shadow` | X offset, Y offset, blur radius, color | Absent |
| `opacity` | 0 through 1 | 1 |
| `overflow` | `Visible`, `Hidden`, `Scroll` | `Visible` |
| `visibility` | `Visible`, `Hidden`, `Collapsed` | `Visible` |
| `position` | `Flow`, `Absolute` | `Flow` |
| `top`, `right`, `bottom`, `left` | Pixels, percentage, `Auto` | `Auto` |
| `z_index` | Signed integer | 0 |

- A bare number in a length context is a logical pixel count. `50%` is a typed fraction of the containing content size on the corresponding axis. The suffix is recognized in length contexts only. Arithmetic remainder retains its existing meaning. `percent(x)` accepts a numeric value in percentage points.
- `#RRGGBB` stays compatible with engine RGB colors. UI paint also accepts `#RRGGBBAA`, with alpha last. RGB converts to opaque paint. Existing engine `Color` keeps its representation.
- Two edge values mean vertical then horizontal. Four mean top, right, bottom, left. Corner order is top left, top right, bottom right, bottom left. For example, `border: {{1, 0, 1, 0}, #343740}` paints horizontal edges.
- Negative margins and offsets are valid. Sizes, padding, gaps, border widths, blur and radii are nonnegative. Invalid constants are diagnosed. Runtime negatives for nonnegative lengths clamp to zero. Opacity clamps to its domain. Non-finite inputs and invalid ratios use the property default.
- All size constraints apply to the border box. Margins sit outside. Content size is the border box minus border and padding, floored at zero. The minimum wins over a conflicting maximum. The border box cannot shrink below its border plus padding.
- Oversized radii scale together by the largest factor at most one that fits every adjacent pair on its edge. Inner radii subtract the corresponding border widths and clamp at zero. A shadow never expands layout or input bounds.

## 6. Layout algorithm

The initial layout model is a defined subset of Flexbox. It has no implicit browser stylesheet or automatic minimum content size.

| Property | Values | Default |
| --- | --- | --- |
| `direction` | `Row`, `Column` | `Column` |
| `wrap` | `NoWrap`, `Wrap` | `NoWrap` |
| `justify` | `Start`, `End`, `Center`, `SpaceBetween`, `SpaceAround`, `SpaceEvenly` | `Start` |
| `align` | `Start`, `End`, `Center`, `Stretch`, `Baseline` | `Stretch` |
| `align_self` | `Auto` or any item alignment | `Auto` |
| `align_content` | Distribution values or `Stretch` | `Stretch` |
| `grow`, `shrink` | Nonnegative weights | 0, 1 |
| `basis` | Length or `Auto` | `Auto` |

### Measurement and placement

1. A root receives the logical viewport. Propagate definite constraints downward. A percentage against an indefinite axis contributes as `Auto` during intrinsic measurement. Resolve it in final placement if the parent size becomes definite. Never feed that result back into the parent's intrinsic size.
2. Measure leaves under the available constraints. Images use intrinsic dimensions. Text returns width, height and first baseline. Empty nodes contribute only their box edges. For a single line, sum outer main sizes and gaps and take the largest outer cross size. Wrapped lines use the largest line main extent and the sum of line cross extents plus gaps.
3. Compute each flow child's main basis from explicit basis, preferred main size or intrinsic size, in that order. A definite axis supplies the other automatic axis through the aspect ratio when available. Two explicit dimensions take priority over the ratio.
4. Greedily form lines in sibling order using clamped outer bases and gaps. Wrap only with a definite main limit. An oversized first child occupies its own line.
5. For each line subtract margins, gaps and bases from the available main size. Distribute positive space by grow weight and deficits by shrink weight times the original basis. Freeze children that hit a limit, then redistribute the remainder among unfrozen children. Zero total weight leaves any surplus or overflow in place.
6. Remeasure width-sensitive content at its allocated width. Determine line cross sizes, including baseline ascent and descent. A single unwrapped line spans the definite cross axis. Stretch only automatic cross sizes, respecting limits. Baseline alignment in rows uses the first text baseline or the bottom border edge. In columns it falls back to start.
7. Distribute remaining positive space with `justify` and `align_content`. Gaps are minimum separations. Space-between with one item falls back to start. Negative free space uses start alignment for distributed modes. Row start follows text direction. Column start is top.
8. Place children using local coordinates. Resolve absolute children afterwards against the parent's content box. Opposing offsets stretch an automatic size. With an explicit size, left and top win. Missing offsets default to the start edge. Absolute children do not contribute to flow measurement.

For example, a 500-pixel row with 20 pixels of padding on each side, a 12-pixel gap and a fixed 160-pixel sidebar leaves 288 pixels for a growing sibling. A one-pixel border on each side of the row reduces that result to 286.

A stack measures the maximum outer extent per axis and overlays its flow children. Its horizontal and vertical alignment default to stretch. An image supports `Contain`, `Cover`, `Fill` and `Native` fitting inside its content box, centered by default.

### Visibility, clipping and scrolling

Hidden subtrees retain layout but skip paint, hit testing and accessibility traversal. Collapsed subtrees also leave flow and gap accounting. Opacity alone has no effect on input. A collapsed subtree keeps its entities and refreshes stale measurements before becoming visible.

Overflow clipping applies at the rounded inner border. Descendants intersect the inherited clip chain. Scroll measures its content with an indefinite limit on enabled axes and the viewport constraint on other axes. The effective offset clamps to the content extent minus the viewport, with a zero lower bound. Resize and content removal reclamp before paint. Nested scrolling passes the unused wheel delta to the nearest eligible ancestor.

Scrolling translates cached content and changes the visible range. It cannot change intrinsic sizes by itself. A focused descendant can request the minimum scroll needed to reveal its border box.

## 7. Reactive properties

```ecs
mut health: u32 = 75;
mut max_health: u32 = 100;
derive critical = health < 25u32;

Text {
    value: bind "{health} / {max_health}"
    color: bind if critical { #ff4444 } else { #ffffff }
}
```

An ordinary initializer samples a value once under the normal scene rules. A binding declares an ongoing dependency. It is valid in a static tree because the compiler can determine the destination and expression even when the value is dynamic.

### Binding contract

- The destination is one typed field or one exposed property with a statically known set of destination fields. A binding expression obeys the purity, ownership and comparison rules of `derive`. It cannot retain a query borrow.
- The compiler lowers a binding to a derived result and a scheduled field update. Fixed reads use compiled routes. Dynamic reads follow the actual selected handles and branches, dropping obsolete dependencies on reevaluation.
- The first evaluation initializes the destination before its first measurement or paint. Multiple invalidations before the binding's slot coalesce. Equal derived results produce no destination write. Changing health from 75 to 74 updates the string and leaves the color untouched.
- An instance override replaces an inherited binding on the same property. Overlapping assignments within one initializer are errors. An active binding owns its destination. Conflicting writes, whole-record replacements and removals must be rejected when provable and diagnosed at the conflicting access for dynamic aliases. Other fields remain writable.
- Destroying the owner releases its subscriptions. A missing dynamic source must be handled through the language's optional access rules and a typed fallback. A repeated row ceases to observe its source when the row leaves the query.
- Binding cycles are errors. Layout outputs cannot feed a binding that controls the same layout pass. Use the viewport input for responsive constraints. Explicit systems may sample the last committed geometry for a later update.

Visual state overrides are resolved after base bindings. Paint and layout observe the effective value. Ordinary ECS writes still count as writes under the language contract. A presentation cache may suppress downstream work when the effective result is unchanged.

### Frame order

The engine currently submits work in `__engine_frame` after `Update`. The proposal requires explicit ordering inside the frame and an input stage before application updates.

| Stage | Work |
| --- | --- |
| Input | Collect window size, scale and ordered native input. Route against the last committed geometry |
| Application | Publish input actions, run handlers, simulation and ordered UI model producers |
| Membership | Apply published query deltas and materialize required rows |
| Bindings | Evaluate pending properties, inheritance and presentation states |
| Layout | Measure invalidated content, resolve constraints, update clips and scroll ranges |
| Presentation | Prepare changed draw data and semantics, submit the overlay after the scene, present once |

These are scheduling boundaries. Existing event batches, structural publication and reaction deadlines still apply. A producer that runs after its consumer's slot schedules work for the next eligible pass. A UI reaction does not run repeatedly until the world settles.

A new window has no pointer targets before its first committed layout. Input records retain the scale and coordinates of their window at collection. A resize invalidates root constraints. Recompute hover under a stationary pointer after committing changed geometry. Any resulting paint update runs at the next eligible presentation slot.

## 8. Query-driven children

```ecs
struct Item(name: string, count: u32)
tag InInventory()
query Inventory(id: entity, item: Item, InInventory)

prefab InventoryPanel : Column {
    gap: 8

    for id, item in Inventory {
        Row {
            padding: 12
            justify: SpaceBetween
            Text { value: bind item.name }
            Text { value: bind "×{item.count}" }
        }
    }
}
```

A query loop in a scene declares a persistent group of children at that sibling position. A range loop in a static scene keeps its existing expansion rules. Query parameters are read-only here. Each iteration has one root and its own child name scope. A row template can access the source handle in event-related components without retaining the source storage address.

The default key is the full source handle including generation. Queries producing multiple rows per source must identify a unique tuple of entity handles with `key (source, target)`. Duplicate live keys are errors. Default presentation order is ascending handle tuple, comparing entity index then generation. An explicit `order by item.name` uses ascending value order with the key as a stable tie breaker. String order uses UTF-8 bytes. Physical table order is irrelevant.

| Published change | Required result |
| --- | --- |
| New key | Instantiate the row and initialize bindings |
| Removed key | Cancel pending input, unsubscribe and release the owned row |
| Same key, new data | Update only affected bindings |
| Changed sort key | Move the existing row and preserve local state |
| Source changes archetype but remains a match | Preserve row identity and refresh physical access routes |
| No change | No query rescan or row synchronization |

Process a publication against its final membership. Reuse across distinct publications requires continuous membership. A repeated group cannot recursively populate its own source query. Reject statically detectable feedback and report the responsible template for a dynamic membership cycle.

### Virtual lists

```ecs
VirtualList {
    height: 384
    row_height: 48
    overscan: 4

    for id, item in Inventory {
        Row {
            align: Center
            Text { value: bind item.name }
        }
    }
}
```

The first version supports a vertical list with one query group, a definite viewport height and a positive fixed row extent. The extent includes spacing. Rows occupy the full viewport width and cannot introduce external margins or an additional list gap.

For count `N`, effective offset `y`, viewport height `h`, extent `r` and overscan `k`, content height is `N * r`. Materialize the half-open interval below, using saturating arithmetic.

```text
first = max(0, floor(y / r) - k)
end   = min(N, ceil((y + h) / r) + k)
```

A zero-height viewport materializes no ordinary rows. Use a wide accumulator for large offsets and convert to viewport-relative coordinates before GPU upload. Maintain an ordered membership index that supports rank and range lookup. A full query scan per scroll event defeats virtualization.

Because the viewport can itself change during layout, resolve its outer box before realizing its final row range. A dedicated row initialization stage evaluates newly visible bindings before laying out those rows. This stage cannot change the viewport extent or rerun already executed reactions. It does not expose partially initialized rows to application systems.

Rows remaining in range keep their handles. A focused, composing or captured row stays materialized while its source exists. Recycling releases subscriptions, transient input state and old entity handles. Durable selection and edits belong to the model keyed by source identity. Preserve the first visible key and its intra-row offset when entries above it change. If that key disappears, use its successor or clamp to the end.

## 9. Input, focus and accessible controls

A per-frame button snapshot cannot represent two clicks or ordered text edits in one frame. The host must also retain ordered pointer, wheel, key, text, composition, focus and cancellation records per window. Existing engine polling remains available.

### Routing

1. Visit candidates in reverse paint order, respecting rounded bounds, effective clips and window ownership. A decorative leaf passes input through by default. Hit policy can select the node, its descendants, both or neither.
2. Resolve a valid pointer capture before ordinary hit testing. Snapshot the target path for the record. The root-to-target capture stage precedes the target and the target-to-root bubble stage.
3. At each step run ordered routing behaviors with a scoped record exposing target, current node, local position and device information. Stopping propagation skips later nodes. Preventing the default suppresses the built-in action. These flags belong to synchronous routing and cannot be changed retroactively by a buffered event handler.
4. Publish typed notifications and actions through normal RECS events. Process the next record after the preceding record's publication. Skip invalid handles. A structural mutation never reroutes an in-flight record to a replacement entity.

Routing behaviors are library systems operating on a temporary dispatch record with explicit ordering. The record cannot escape the dispatch. Only ancestors with relevant behaviors need visits. Standard controls consume their own activation and expose the owning control as the action target even when a label was hit.

### Control contract

The library exposes these minimal event payloads. Application handlers subscribe with ordinary `on` declarations.

```ecs
event Click(target: entity, position: Vec2, button: u16)
event Activate(target: entity)
event ToggleRequested(target: entity, checked: bool)
event SliderRequested(target: entity, value: f32)
event EditRequested(target: entity, value: string)
```

`Click.position` is in window logical pixels. A control consumes raw input once and produces its action independently of the number of application subscribers. A handler that needs the source item of a repeated control can read an application component on the target.

| Interaction | Observable behavior |
| --- | --- |
| Pointer down | Focus eligible control, establish press owner and optional capture |
| Move | Update hover from physical hit testing, deliver dragging to capture owner |
| Release | Release capture, emit `Click` for a matching press and release inside the eligible owner |
| Activation | Button converts accepted click, Enter, Space release or equivalent controller action into one `Activate` |
| Cancellation | Clear press and capture without activation on focus loss, removal, disable or explicit cancel |
| Tab and Shift+Tab | Traverse eligible controls in logical sibling order within the current focus scope |
| Modal | Restrict input and focus to the top scope, restore the previous eligible focus on close |
| Directional navigation | Prefer explicit neighbor links, otherwise choose the nearest eligible center in the requested half-plane with logical order breaking ties |

Focus is per window and capture is per pointer. Removing the focused entity moves focus to the next eligible control in its scope or clears it. Disabled ancestors disable descendants. Keyboard and controller focus show a visible indicator. Pointer focus does not require the indicator.

A slider observes captured movement outside its bounds. A checkbox emits a change request containing its proposed value. A controlled widget reads the authoritative value through a binding and sends an event to the model. There is no implicit two-way write through a binding.

### Semantics

Controls supply a role, accessible name, state, value and supported actions. Text labels may supply the owning control's name. Decorative nodes do not add redundant stops. Semantic order follows logical order even when stacking differs. Export changed semantics and bounds through a platform adapter. Virtualized collections expose total count and logical positions and support revealing a requested index before moving focus.

## 10. Text and assets

```ecs
Text {
    value: "A long localized title"
    size: 18
    weight: Bold
    line_height: 24
    wrap: Word
    max_lines: 2
    ellipsis: true
    text_align: Start
}
```

Text is UTF-8. Default size is 16 logical pixels, normal weight, font-derived line height, start alignment, word wrapping and unlimited lines. Explicit newlines always break lines. `NoWrap` disables soft breaks. Word wrapping falls back to grapheme boundaries for oversized words. Ellipsis replaces trailing visible clusters at the final permitted line when content is truncated. Respect paragraph direction and recompute shaping at the truncation boundary.

- Resolve direction, script, language and fallback faces per run. Use Unicode bidirectional ordering and line breaking. Shape with HarfBuzz and rasterize with FreeType. Fallback must preserve cluster boundaries. A missing glyph produces a visible replacement with a defined advance.
- Cache shaped runs by text content, face revisions, size, weight, script, direction, language and shaping features. Cache line placement separately by run identity, width and wrapping constraints. Changing foreground color reuses both.
- Measurement and painting consume the same advances and baselines. Atlas residency never determines line breaks. Cache glyph images by resolved face, glyph, physical size and rasterization parameters. Protect in-flight atlas pages from reuse.
- A scale change invalidates affected raster data. Reuse logical measurements when metrics are unchanged. Font asset replacement invalidates only dependent runs. An unloaded image has zero intrinsic extent unless given an explicit size. Asset arrival invalidates dependent measurements and paint.

Editable controls keep selection endpoints at grapheme boundaries, use shaped cluster geometry for hit testing and preserve visual caret order in bidirectional text. Keep IME preedit separate from committed content. A commit replaces the selected range once. Cancel discards preedit. Selection, clipboard operations, undo and keyboard shortcuts belong to the control. Publish a typed edit action for committed changes. Position the platform candidate window from the committed caret rectangle.

## 11. Incremental execution and native code generation

### Change propagation

Track pending work by stage and entity generation. Deduplicate entries before processing. Never scan every node to discover dirty flags. Maintain inherited-property consumers, ordered child ranges and reverse dependencies only where the compiled program needs them.

| Change | First affected work | Stop condition |
| --- | --- | --- |
| Fill, outline color, radius, shadow | Paint, plus clip and hit bounds when affected | Effective decoration unchanged |
| Border width, padding, gap | Box sizing and line placement | Parent inputs and output extents unchanged |
| Text content, face, size | Shaping and measurement | Unchanged metrics stop ancestor layout, changed glyphs still repaint |
| Width constraint | Constrained placement and possible rewrap | Child constraints unchanged |
| Scroll offset | Translation, visible range, clipping and hit testing | Effective offset unchanged |
| Reparent or reorder | Old and new parents, inheritance, stacking, focus order | Unaffected branches retain cached results |
| Window resize | Root constraints | Descendant constraints unchanged |

Measure affected descendants before consuming their intrinsic sizes. Propagate changed contributions upward only along actual size dependencies. Resolve definite constraints downward. Cache keys include available space and whether each axis is definite. Identical numeric limits with different definiteness are distinct inputs.

A change to a fixed-size label can still move a baseline. Compare every contribution the parent consumes. A row whose first child grows may require repositioning every following sibling. A window resize can legitimately touch the whole tree. Moving an unchanged subtree should update its parent-relative transform without rewriting all local rectangles.

### Closed-world specialization

- Lower static properties, source paths and fixed bindings to typed field accesses. Share immutable templates where independent writes and query observations remain correct.
- Compile stable child order into compact ranges. Maintain dynamic order at structural publication. Never assume a statically declared entity remains attached when the program can reparent it.
- Specialize layout routines by the features reachable at each call site. A fixed non-wrapping row needs no wrapping scratch space. Preserve generic behavior for values or topology that can change.
- Store hot traversal data densely. Keep text buffers, interaction records, clip chains and rarely used effects out of unrelated loops. Reuse frame scratch storage.
- Remove unreachable UI code, event routes, shader variants and assets. A screen with no text should not initialize a font atlas.
- Preserve the language's observable entity handles, query membership, publication order and writes. A compact render index is a derived cache. It never replaces ECS ownership.

## 12. Painting and GPU submission

Each window draws its UI after its scene views and before presentation. Paint roots and siblings by increasing `z_index`, then stable sibling order. A subtree occupies a contiguous stacking group. Paint the node shadow, background, border, leaf content, descendants and focus outline in that order. A popup that must escape a clip belongs in an overlay root with an explicit logical owner for focus restoration.

Use instanced quads for rectangles, images and glyphs. A rounded rectangle evaluates outer and inner coverage in the fragment shader. The common fill and border case should use one instance. Apply antialiasing in physical pixel space. Convert sRGB colors to linear values and use premultiplied alpha for blending. Group opacity composites the subtree once. Overlapping translucent descendants may require an intermediate surface.

Axis-aligned rectangular clips use scissors where possible. Rounded or nested clips use coverage masks or stencil with the same geometry used for input. A fully clipped subtree submits no visible primitives. Shadows expand paint bounds without expanding hit bounds.

Batch adjacent commands with compatible pipeline, texture, clip and blending state. Never reorder overlapping transparent elements to improve batching. Retain unchanged instance ranges and upload changed ranges only. Invalidate retained references when a texture or atlas page changes generation. Rebuild GPU resources after device loss from owned ECS and asset data.

An idle window may still need a present and cached draw submission. The idle CPU target excludes recurring layout, shaping, tree reconstruction and instance uploads. GPU fill cost remains proportional to visible coverage and overdraw.

## 13. Diagnostics and tooling

Errors should identify the authored property and its expanded target. Include the prefab instantiation chain when the declaration is elsewhere.

| Invalid program | Required diagnostic |
| --- | --- |
| `raduis: 8` | Unknown property and nearest valid spelling |
| `width: #ffffff` | Expected length and actual color type |
| `padding: {2, 4, 6}` | Accepted edge counts and order |
| Child under `Text` | Leaf cannot host children |
| Binding reads its own layout to set width | Dependency path and conflicting layout stage |
| Two sources own one field | Both source spans and destination field |
| Repeated query has ambiguous identity | Missing key dimensions |
| Virtual row uses an automatic extent | Required positive fixed extent |
| Invalid static root or scroll hierarchy | Expected parent or child count |

The language server should complete properties from expanded prefab types, offer legal values for the expected field, resolve exposed aliases to their definitions and show inherited defaults. An inspector should connect a picked entity to its source, constraints, measured size, effective paint values and the reason it last changed. Inspection must not require a separate UI implementation.

## 14. Delivery and acceptance

Each milestone extends the same execution path. The examples below define acceptance criteria, not measured results.

| Milestone | Deliverable | Acceptance scenario |
| --- | --- | --- |
| 1. Boxes | Window roots, order, sizing, fills, borders, radii, DPI | Nested asymmetric panels have matching visible and computed edges at fractional scale |
| 2. Layout | Flex lines, stack, absolute positioning, clips, incremental constraints | Resize a split pane, verify grow, shrink, wrapping and unaffected branches |
| 3. Text | Shaping, atlas, fallback, baselines, ellipsis | Render mixed scripts and resize a paragraph without changing unrelated runs |
| 4. Reactivity | Bindings, inherited fields, compiled routes | Change health from 75 to 74, then cross the threshold and observe only the expected writes |
| 5. Controls | Ordered input, button, capture, focus, semantic roles | Activate with keyboard and pointer, cancel a drag by removing its owner |
| 6. Composition | Slots, themes, state overrides, reusable forms | Reuse a section twice, change theme while hovered and restore the latest base color |
| 7. Collections | Scroll, keyed queries, virtualization | Scroll 100,000 items, insert above the viewport and preserve focus and anchor |
| 8. Editor UI | Editing, IME, modal scopes, tables, trees and split panes | Edit a filtered row, open a dialog and return to the same selection |

Grid layout, variable-height virtualization and property animation require separate algorithm specifications before implementation. They must preserve the identity, scheduling and invalidation contracts above.

### Performance evidence

Measure matched native workloads with the same viewport, scale, fonts, visible output and input sequence. Separate startup, warmed steady state and resize bursts. Record CPU time by stage, frame-time percentiles, resident memory, allocations, evaluated bindings, measured nodes, placed nodes, shaped runs, realized rows, uploaded bytes and draw calls. Report GPU time separately where available.

| Workload | Expected invariant after warm-up |
| --- | --- |
| Idle static tree of 10,000 nodes | Zero binding evaluations, layout visits, reshaped runs and instance uploads |
| Hover one fixed-size button | No text measurement or flex resolution |
| Update one fixed-size counter | No unrelated label shaping or sibling placement when consumed metrics stay equal |
| Scroll a fixed-height list by one row | At most one new ordinary row at a steady interior range, no full membership scan |
| Reorder an existing item | Preserve its handle, selection and active subscriptions |
| Resize a wrapped panel | Recompute affected lines and reuse unchanged shaping inputs |
| Repeatedly open and close a dialog | No retained dead subscriptions, captures or owned descendants |

Treat these as falsifiable targets. Compare equivalent output before drawing performance conclusions. A compiler check establishes syntax and typing only. Visual correctness, input behavior and runtime cost each need their own evidence.
