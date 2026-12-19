# RECS UI implementation roadmap

This roadmap implements [RFC 0002](rfc-ui.md) in three cumulative phases. Each phase ships a standalone, runnable `example.ecs` in its own directory. Keep all three examples working as the implementation evolves. Each example uses the public UI library and the same native execution path as an application.

A phase is complete when its example runs, its acceptance criteria hold and every item in that phase is checked. Update [the language RFC](docs/rfc.md) alongside each accepted language change. Keep [the compiler roadmap](docs/roadmap.md) separate. The checkboxes below track implementation work, including evidence still to collect.

## Phase 1 — Render a complete static interface

**Deliverable** · [Inventory dashboard](examples/ui/01-dashboard/example.ecs) · RFC milestones 1–3

Build the inventory screen from RFC §2 with fixed data. The user can resize the window and see a sidebar, a flexible item area, a balance, item images, a wrapped description and an overlaid quantity badge. Use a multilingual item name and a long title to exercise text shaping and truncation. No application systems should be needed to draw the screen.

```sh
recs run examples/ui/01-dashboard/example.ecs
```

### Entity model and compiler

- [x] Add `use ui;`, library declarations and window-space roots. Support multiple windows, multiple ordered roots, UI-only windows and overlays after 3D views. Programs without UI incur no UI initialization.
- [x] Implement the public component model from §3.2 for boxes, typography, images, clipping and layout results. Expose read-only computed geometry to queries. Preserve ordinary ECS membership and independent instance values.
- [x] Implement `Root`, `Node`, `Row`, `Column`, `Stack`, `Text`, `Image` and reusable `Panel` prefabs. Lower typed properties and `expose optional` to component fields. Validate aliases, defaults, required fields and overlapping assignments.
- [x] Implement logical lengths, percentages, `percent(x)`, RGB-to-paint conversion, RGBA literals and typed edge, corner and border shorthand. Preserve existing remainder expressions and engine RGB storage.
- [x] Maintain ordered `ChildOf` ranges for static and dynamic entities. Handle append, reorder, reparent, detach, reattach, window removal and explicit child-first `despawn_tree`. Preserve entity handles across storage moves.
- [x] Compile static templates, field access and stable child ranges. Share immutable data where observable behavior permits. Keep optional decorations absent when unused.

### Layout and drawing

- [x] Implement the complete box model from §5, including defaults, runtime clamping, min/max precedence, aspect ratios, margins, padding, per-edge borders, per-corner radius normalization, shadows and DPI conversion.
- [x] Implement all eight layout steps from §6. Cover indefinite percentages, intrinsic measurement, wrap, gap, grow, scaled shrink, limit redistribution, baseline alignment, stretch, direction, line distribution, stack and absolute placement.
- [x] Implement hidden and collapsed subtrees, rounded overflow clips, image fitting, inherited typography and foreground color. Track invalidation on resize, hierarchy changes, asset arrivals and ordinary ECS writes.
- [x] Cache constrained measurements and local geometry. Deduplicate dirty work by entity generation and stage. Stop propagation when all contributions consumed by the parent remain equal.
- [x] Integrate HarfBuzz and FreeType. Resolve Unicode direction, scripts, language and fallback faces. Implement line breaking, grapheme-safe wrapping, ellipsis, alignment, baselines, missing glyphs and explicit newlines.
- [x] Separate shaping, line placement and raster caches. Manage atlas residency, physical scale changes, font revisions and in-flight resources. Use identical metrics for layout and paint.
- [x] Implement retained GPU submission from §12 with instanced rounded boxes, borders, shadows, images and glyphs. Preserve stacking groups, linear premultiplied blending, group opacity, nested clips and transparent draw order. Batch compatible neighbors, upload changed ranges and recover resources after device loss.
- [x] Specialize reachable layout and rendering features. Keep text state and atlas initialization out of text-free programs. Add source diagnostics for invalid trees, property names, units and shorthand.

### Acceptance

- [x] At 500 logical pixels, the RFC row with 20 pixels of horizontal padding per side, a 12-pixel gap and a fixed 160-pixel sidebar leaves 288 pixels for its sibling, or 286 with one-pixel borders.
- [x] Resize through wrapping and shrink limits at integer and fractional scales. Inspect computed boxes and rendered edges, mixed-script baselines, clipped corners and badge order. Confirm unrelated branches retain valid caches.
- [x] After warm-up, an idle 10,000-node screen performs zero layout visits, reshaping and instance uploads. Record startup and steady-state costs separately.

### Phase 1 evidence

- The native example uses three local item assets and no application system.
  Run it from the repository root with the command above. Text uses PangoCairo
  with HarfBuzz and FreeType. Images use GdkPixbuf.
- A 500 × 300 window returned sibling widths **288** and **286** from
  `UiLayout` without borders and with one-pixel borders, respectively. A width write, removal and dynamic append
  produced 348, 460 and 416 pixels. Reordering moved the sibling from x = 192
  to x = 20 and back without changing its handle.
- Inspected native SDL3/Vulkan windows on Linux at 2× and a temporary build
  supplying 1.25× as the display scale. The latter wrapped three items to
  two plus one at 712 logical pixels. A height-only resize reused 44 cached
  measurements, placed 7 of 62 nodes and issued no new paragraph setup.
  Also inspected asymmetric corners, quantity badges, mixed scripts,
  truncation, a second window and two roots over a 3D view. Forced device
  recreation restored the dashboard. No physical driver fault was induced.
- Idle measurement on this host used an instrumented copy of generated C
  compiled with GCC `-O2`, X11 and Vulkan. A 1000 × 1000 logical window held
  one wrapping row root, one 10 × 10 text leaf and 9,998 filled 10 × 10 nodes.
  One run took **150.07 ms** from world initialization through first submission,
  including **39.25 ms** for the UI snapshot, layout and draw preparation.
  After 30 warm-up ticks, 300 ticks took 2496.97 ms elapsed and 67.10 ms of
  process CPU time. They issued 300 overlay submissions with **zero layout
  visits, zero shaping calls and zero instance uploads**. Times exclude
  compilation and do not measure GPU execution time.

## Phase 2 — Build reactive, reusable and accessible controls

**Deliverable** · [Interactive settings panel](examples/ui/02-settings/example.ecs) · RFC milestones 4–6

Build two sections from the same slotted prefab. Include a live health preview, theme switch, compact sidebar, checkbox, volume slider and Apply button. Let users operate the entire screen with a pointer, keyboard or controller. The example must show an ordinary ECS handler changing application state and bindings updating the affected properties.

```sh
recs run examples/ui/02-settings/example.ecs
```

### Composition and scheduling

- [x] Implement default and named slots with caller scope, inherited insertion points, expanded paths, empty groups and diagnostics for ambiguous or misplaced children.
- [x] Lower `bind` to typed derivations and scheduled field updates. Support global, per-entity and dynamic dependencies, first initialization, equal-result suppression, coalescing, late producers, optional sources and subscription cleanup.
- [x] Enforce binding ownership, inherited overrides, purity and cycle detection. Handle dynamic alias conflicts and reject same-pass layout feedback. Expose previously committed geometry to application systems.
- [x] Establish the §7 frame order from host input through application publications, membership, bindings, layout and presentation. Preserve ordinary event batches, phase deadlines and one presentation per window.
- [x] Implement constant and reactive themes, inheritance boundaries, base values and `hover`, `focus_visible`, `pressed`, `disabled` precedence. Materialize the component union at construction. Keep masked bindings current without triggering unnecessary paint.

### Input and controls

- [x] Collect ordered per-window input records alongside existing polling. Route against committed geometry using inverse DPI conversion, rounded hit bounds, inherited clips, reverse paint order and hit policies. Refresh hover after geometry moves.
- [x] Implement scoped capture, target and bubble dispatch, propagation stops, default prevention and buffered typed actions. Preserve the target path across structural changes and validate handles between records.
- [x] Implement per-pointer capture, drag cancellation, hover, press ownership, click matching, per-window focus, visible focus rings, Tab traversal, directional navigation, focus scopes and restoration on removal or close.
- [x] Implement `Button`, `Checkbox` and `Slider` in RECS. Expose `Click`, `Activate`, `ToggleRequested` and `SliderRequested`. Keep controlled values in the application model.
- [x] Implement semantic roles, accessible names, values, supported actions, logical reading order and incremental platform accessibility export. Route assistive activation through the same control behavior.
- [x] Add diagnostics with source spans and prefab chains. Provide language-server completion, expected values, alias navigation and inherited defaults for the implemented properties.

### Acceptance

- [x] Changing health from 75 to 74 updates the label without writing its color. Crossing below 25 changes the color. Repeated writes before the binding slot coalesce. A producer after the slot refreshes on the next eligible pass.
- [x] Reuse the section twice without sharing local state. Change theme during hover, release the override and observe the latest base color. Hovering a fixed-size button causes zero text measurements and flex resolutions.
- [x] Deliver two clicks in one frame, activate once per accepted keyboard or controller action, drag outside the slider and remove its owner mid-drag. Confirm cancellation, focus behavior and accessible names and actions.
- [x] Confirm an idle screen evaluates zero bindings and a fixed-size counter update leaves unrelated labels and sibling geometry untouched when consumed metrics stay equal.

### Phase 2 evidence

- Built and opened the settings panel with SDL3, X11 and Vulkan at 2×.
  Checked both UI examples with `recs check` and the compiler and language
  server with `make check`. The control example also needs the Linux
  `atk` and `atk-bridge-2.0` development packages.
- Injected ordered SDL records into an instrumented copy of the generated
  C. A frame with two damage clicks took health from 74 to 72. A frame
  with 48 clicks took it to 24 with two property evaluations and one
  foreground write. From 75 to 74 the label changed with zero foreground
  writes, zero measurements of other labels and zero flex passes. Idle
  and fixed-button hover frames had zero evaluations, text measurements
  and flex passes. A producer in a phase after `UiBindings` changed the
  model on the first frame and the label on the second.
- Changed the palette while Apply was hovered. The visible green channel
  stayed at 148 while the base changed from 123 to 100. Moving off the
  button exposed 100. Space activated once and an SDL gamepad south-button
  press and release toggled Music once. Controller input was simulated.
  A captured drag outside the track reached 100. A variant removing the
  slider during a drag cleared capture, advanced focus and ignored later
  motion. A routing callback prevented the damage action.
- Inspected the running application's AT-SPI tree. It exported eight named
  controls in logical order, with activation, toggle and range actions.
  Assistive activation switched the theme and an assistive write changed
  volume from 65 to 48 through the application handler.
- Checked inherited slots, caller arguments, empty groups, duplicate and
  misplaced children, binding overrides, optional entity reads and cycles.
  A conflicting direct write produced E339 and a selected-entity write
  stopped at its source line with R018.

## Phase 3 — Ship the complete UI framework

**Deliverable** · [Inventory editor](examples/ui/03-editor/example.ecs) · RFC milestones 7–8 and final conformance

Build a resizable editor with a category tree, filter input, tabs, a virtualized table of 100,000 items, a details panel and an edit dialog. Support sorting, insertion, deletion, drag and drop, multilingual editing and keyboard navigation. Keep selection and edits attached to source entities as rows move. Use the same public APIs available to any RECS application.

```sh
recs run examples/ui/03-editor/example.ecs
```

### Dynamic content

- [ ] Implement `Scroll` with constrained viewport measurement, effective offset clamping, nested wheel remainder, clipping, focus reveal, translated cached content and visible-range updates.
- [ ] Implement persistent query children with read-only row bindings, one root per iteration, stable generation-aware handles, tuple keys, deterministic ordering, `order by`, scoped names and source-target associations.
- [ ] Apply membership deltas at publication. Preserve row identity across moves and archetype changes. Release owned descendants, subscriptions and input references on removal. Diagnose ambiguous keys, duplicate live keys and recursive membership.
- [ ] Implement fixed-height `VirtualList` with an ordered rank index, exact half-open ranges, overscan, zero-height behavior, wide offsets and viewport-relative GPU positions. Initialize newly visible rows before presentation without rerunning existing reactions.
- [ ] Preserve the scroll anchor on insertion and removal. Pin focused, captured and composing rows. Release stale handles and transient state on recycling. Expose logical positions, count and reveal-by-index through accessibility APIs.

### Editing, complex widgets and tooling

- [ ] Implement `TextInput`, grapheme-safe selection, bidirectional caret movement, shaped hit testing, clipboard, undo, shortcuts, IME preedit, commit, cancellation, candidate positioning and `EditRequested`.
- [ ] Deliver `Tooltip`, `Modal`, `Tabs`, `SplitPane`, `TreeView` and `Table` as library compositions. Support overlay ownership outside clips, modal focus containment, focus restoration, pane resizing and drag and drop with cancellation.
- [ ] Finish every diagnostic in §13, including query identity and virtual extent errors. Complete language-server support for all proposed constructs. Provide an inspector linking picked entities to source, constraints, measured geometry, effective paint and invalidation causes.
- [ ] Complete native specialization across dynamic topology, row routes, inherited consumers, scratch reuse, retained draw ranges and unreachable feature elimination. Preserve query visibility, structural order and observable writes.

### Final acceptance

- [ ] Edit a filtered row using an IME, open and close a modal, restore focus and selection, then move or remove the source. Confirm no stale edit, capture, focus or subscription survives removal.
- [ ] Scroll by one row in the interior of a 100,000-item list. Realize at most one new ordinary row with no full membership scan. Insert above the viewport and preserve the visible anchor. Reorder a live row without replacing its handle.
- [ ] Repeatedly open and close a dialog. Verify that owned descendants, subscriptions, capture and retained resources are released. Exercise nested clipping, accessibility navigation and device recovery.
- [ ] Run all three examples against the final compiler. Inspect rendered output and exercise input behavior. Verify that the examples require no private engine hooks, alternate execution paths or manual synchronization of bound values.
- [ ] Collect the full §14 performance evidence under matched native workloads. Record viewport, scale, fonts, visible output and input sequence. Separate startup, idle, incremental updates and resize bursts. Report stage CPU times, frame-time percentiles, memory, allocations, bindings, layout visits, shaped runs, realized rows, upload bytes, draw calls and GPU time where available.
- [ ] Reconcile the language RFC, UI RFC and shipped API. Check every row below against implementation and runtime evidence. Keep Phase 3 open while any requirement of RFC 0002 remains unmet.

## RFC coverage at completion

| RFC sections | Completion evidence | Phase |
| --- | --- | --- |
| §§1–3 · Goals, screen and ECS contract | Public inventory screen, stable identity, optional components, all primitives and library controls | 1–3 |
| §4 · Composition | Reused slots, theme changes and state precedence | 2 |
| §§5–6 · Values and layout | Box arithmetic, complete flex subset, stacking, visibility, clipping and scrolling | 1, 3 |
| §7 · Reactivity | Ownership diagnostics, dependency routing, scheduling and late updates | 2 |
| §8 · Collections | Publication deltas, stable keys, ordering, virtualization and anchoring | 3 |
| §9 · Interaction and accessibility | Input routing, controls, focus scopes and platform semantics including virtual rows | 2–3 |
| §10 · Text and assets | Shaping, rasterization, asset invalidation, selection and IME | 1, 3 |
| §§11–12 · Native execution and painting | Incremental work counters, specialized code, retained rendering and recovery | 1–3 |
| §13 · Developer tools | Source diagnostics, language-server features and live inspection | 1–3 |
| §14 · Delivery | All eight RFC milestones and all performance workloads verified | 3 |

The completion boundary follows RFC 0002. Grid layout, variable-height virtualization and property animation require separate specifications under §14. The fixed-height virtual list, full specified Flexbox subset and all named editor controls are required for completion here.
