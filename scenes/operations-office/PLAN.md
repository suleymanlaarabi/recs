# Operations Office

Scene entry point is `scenes/operations-office/main.ecs`. Run with `recs run scenes/operations-office/main.ecs`. This document records the scene design and open engine proposals.

## What the finished scene must demonstrate

From a slightly elevated aisle, see long, staggered banks of occupied desks, with real, readable applications in the foreground and rows of smaller live displays stretching to the windows. Walk up to either side of any island, use either monitor directly, sit down, resolve a ticket, watch the service totals change overhead, leave and return to the same selection and draft.

Ship one scene with **500 stations, 1,000 distinct interactive monitor canvases and at least 30,000 real application widgets**. Ceiling displays are extra. All stations run the same simulation regardless of camera position. No screenshots, impostors, duplicate feeds for independent monitors, hand-painted controls, distance modes, scene renderer or custom input backend. Ignore the reference image's overlay and counters. No performance target, benchmark or optimization pass in this stage.

## Engine findings and decisions

| Evidence in the current tree | Use in this scene |
| --- | --- |
| [Engine declarations](../../src/syntax/engine.ecs), [cinema](../port-soleil/cinema.ecs), [RFC](../../docs/rfc.md) | A named Camera3d with CameraCanvas and a child CameraRoot per application. A thin Cube has a CameraDisplay relation to that camera. Only the explorer is a direct camera child of the Window. |
| [UI declarations](../../src/syntax/ui.ecs), [dashboard](../../examples/ui/01-dashboard/example.ecs), [editor](../../examples/ui/03-editor/example.ecs) | Retained layouts, controlled inputs, icons, themes, state styles, slots, scrolling, live rows and typed requests. Reuse component definitions, never mutable view state. |
| [Native routing](../../src/native/runtime/ui/input.c), [editor input](../../src/native/runtime/ui/editor.c) | Window UI takes precedence. The runtime projects hits onto eligible faces, checks obstruction, routes wheel and keyboard input, and keeps pointer capture within the source canvas. Keep the HUD passive. |
| [eng_panel_rect](../../src/native/runtime/engine/panels.c), [eng_render_canvas](../../src/native/runtime/engine/targets.c) | The engine tests layers, dimensions and face orientation and reuses unchanged targets. It allocates targets on demand. A thousand live UI trees does not imply a thousand GPU redraws per frame. Leave these rules intact. |
| [Port Soleil input](../port-soleil/main.ecs) | Use the station transform and facing for seat selection and route_ui for focus tracking. Native UI owns actual widget hits. |

### Engine decisions requiring review

1. **Release keyboard focus on Escape.** ui_route_canvas switches the focused canvas on click or window focus loss. Escape cancels pointer/key actions but does not generally clear the focused editor and window's canvas route. No public scene command was found to do both. First exercise Escape with a focused TextInput, active composition and a captured pointer. If focus persists, propose a general `clear_ui_focus(window)` command applied at input publication. Cancel capture, pressed keys and composition, blur once, clear the window's canvas route, and stop text input for that window. Preserve committed text, selection model and scroll. Repeated calls are harmless. Verify with two canvases and a window control. Do not silently change Escape behavior for every RECS app or simulate a click.
2. **Real glazing.** Ordinary mesh Color is RGB. UiPaint alpha belongs to UI. For visible transparent panes propose a general opt-in `Opacity` mesh component with a normalized scalar. Opaque meshes retain their existing path. Draw translucent meshes back to front per view with depth testing, blending, no depth writes and no opaque shadow casting. Include displayed faces behind glass in the composition check. Keep solid frames and door rails separate. Test a pane in front of furniture and a monitor from both sides. Frames, handles and privacy stripes alone are a blocking mock-up, not completed glazing. No water or UI plane as glass.
3. **Charts and search.** Use native Progress controls with shared quantitative scales, values and sample labels. Ticket search checks a local eight-record queue by exact ID, subject, name or priority. A company-wide VirtualList would mix owners. A general substring operation on strings would enable partial queries without constructing a separate query per station.

Any accepted public API change gets its own general implementation, focused check and RFC update. The scene uses the existing engine. The glazing and native blur proposals remain open. Report a newly encountered hard limit with its smallest reproduction and proposed general fix before touching the engine.

### Scale uncertainties to check during implementation

Use 960 × 540 logical and physical pixels per workstation screen, layers = 0, refresh = 0ns, resolution_scale = 1, interactive = true. At four bytes per pixel, 1,000 allocated color targets alone represent about 1.93 GiB before allocator overhead, glyphs, geometry or other resources. This estimate is neither a measured footprint nor a guarantee of device support. Check compiler expansion, entity counts, Vulkan allocations and first presentation at full scale. Keep the requested settings and report failures. No forced invalidation, reduced resolution or artificial activity to change the result.

## Scene organization and ownership

| Module | Responsibility |
| --- | --- |
| main.ecs | Imports, window, explorer, constants, index-to-pose functions, generated room and station instances |
| room.ecs, furniture.ecs | Shell, meeting rooms, lighting, islands, chairs, accessories, display mounting and seat anchors |
| office.ecs, actions.ecs | Identity, service membership, records, commands, clock, deterministic activity and projections |
| explore.ecs | Exploration, seating, focus transitions and the small contextual prompt |
| apps.ecs, room.ecs | Theme, app frame with slots, navigation, status, quantitative series and wallboards |
| apps.ecs, present.ecs | One reusable view and local behavior per application type |

Use one shared namespace with office-specific names where needed. Keep scene composition in compile-time loops and constant prefab arguments. Update station-local records on receipt. Do not generate source files or systems per workstation.


Each station has a Worker component with a stable numeric ID, pair, revision, presence and next deadline. Populate adds just the selected pair component (Queue, Team, Inbox, Workbook or Host). Each typed record holds the business state and local selection for both monitors. FieldRef carries the target, field and row. AtDesk joins native nodes to Worker. DisplayFields skips unchanged revisions. Company totals and the incident flag are shared. Layout loops permute ten templates per complete group of ten desks, with 100 instances of every app by default.

| Pair | Shared workflow |
| --- | --- |
| Tickets + dashboard | Assign and resolve incidents, see queue and service totals change |
| Chat + task board | Discuss a job, move its card, receive a linked activity entry |
| Mail + calendar | Read an invitation, accept it and open the scheduled event |
| Sheet + files | Open a departmental workbook and inspect its rows and totals |
| Terminal + system monitor | Inspect the same host, run diagnostics and see resource activity |

## Room, composition and furniture

Use the supplied image as the primary reference. Preserve its warm pale worktops, charcoal equipment, carpet, low colored partitions, varied chair backs, thin monitor stands, dense perspective and exposed bands of ceiling structure. The screens should be the brightest small shapes. Avoid a wall of equally saturated colors.

- **Constants** start with STATIONS = 500, ISLAND_COLUMNS = 5, SEATS_PER_SIDE = 5, DESK_WIDTH = 1.65 m, DESK_DEPTH = 0.80 m, SIDE_AISLE = 1.8 m, BACK_AISLE = 2.6 m, PERIMETER = 2.4 m, MEETING_DEPTH = 5 m, CEILING_HEIGHT = 3.6 m and SEED. Derive island count by ceiling division by twice SEATS_PER_SIDE, then row count by ceiling division by ISLAND_COLUMNS. Generate only indices below STATIONS, including a partial last island. Expose ROOM_WIDTH and ROOM_DEPTH with defaults derived from these extents and margins. Center the grid in larger rooms and flag undersized layouts.
- **Plan** uses X along desks, Y up, Z across rows. The default 5 × 10 islands occupy 48.45 × 39.4 m before margins, meeting strip and an extra 1.2 m in the middle cross aisle. Default room is 53.25 × 50.4 m. Derive floors, lights, pillars, windows and board positions from the same grid. Place pillars at island ends clear of seats and circulation.
- **Opening view** sits about 1.89 m high behind a near row, 25° oblique to the screen normals, looking down about 12° with a 58° vertical field of view. Frame three or four nearby dual setups across the lower edge, a clear aisle to the right, two overhead boards and glass rooms at the back. Adjust the camera against an actual render. Keep overhead signage out of the foreground sightline.
- **Bench** has a 0.74 m high, 35 mm thick slab, recessed metal legs, underside raceway and shared fabric divider rising 0.32 m above the surface. Give each side its own fabric face. Use coherent runs of two to five seats in slate blue, sage, burnt orange or grey. Vary ivory and cool grey tops by island.
- **Electronics** use a 0.544 × 0.306 m active face, narrow bezel, deeper rear case, stem and weighted foot. Place centers about 0.58 m apart at 1.08 m height and toe inward 5–10°. Local +Z points toward the seated user. Put the display on the front face with no overlapping mesh. Rotate the complete station by 180° for the opposing side. Add a vented tower with drive bay and power light, 44 cm keyboard with grouped key rows and spacebar, rounded mouse and mat, and cable exits.
- **Chair** has a 46 cm seat height, shaped cushion, lumbar insert, back spine, adjustable arm pads, center gas lift and five radial legs with casters. Vary pull-out and yaw within aisle limits. Use petrol, blue, teal and graphite upholstery. Offset a two- or three-drawer pedestal to leave knee room.
- **Personalization** uses independent hashes of seed, station and prop category for mug, notebook, pen and small plant. Reserve separate placement zones away from input devices and sightlines. Add larger plants by pillars, framed exterior windows with reveals and distant massing, glass meeting rooms with doors, long tables, chairs and presentation boards.
- **Light** combines cool window daylight from one shadowed DirectionalLight, ambient fill, recessed ceiling panels and localized neutral lights grouped by bay. Use a tiled suspended ceiling with beams, vents and suspension rods. Check the roof does not black out the sunlit interior. Use NoShadowCast selectively on the ceiling lining and light diffusers. Inspect contact shadows under chairs, desk edges and pillars, and avoid blown-out whites or bloom on monitors.
- **Overhead** hang double-sided boards at aisle intersections with the bottom above 2.25 m. Use additional native CameraRoot feeds for company queue, service health, latest incident and resolved totals. Opposite faces of the same sign may share its identical source. These are separate from the 1,000 desktop feeds.


## Interaction and application checks

Use WASD, right drag, Space/Ctrl and Shift to fly. Click any visible face directly. E selects a nearby seat using distance and facing. Save the free pose and frame both screens. Escape restores the pose and suppresses editor input until the next click. Keep UI trees alive, including scroll and unsent drafts. A native blur command remains an engine proposal.

| Application | Action and observable result |
| --- | --- |
| Tickets | Search the local queue, select a row, cycle owner and priority, resolve once. Compare the neighbor and the overhead total. |
| Dashboard | Switch between backlog history and current open counts by priority. A resolved ticket changes the totals immediately. |
| Chat | Select one of three channels, type and send. Revisit the channel and scroll its newest-first transcript. |
| Task board | Click a card to move it to the next column, then reopen completed work. Check the operations channel. |
| Mail | Switch inbox/archive, read a message and accept the invitation. Incoming mail rotates the local inbox. |
| Calendar | Navigate six weeks from June 1, 2026. Select a day, inspect its agenda and check accepted meetings. |
| Files | Select a department under Shared drive, then one of its workbooks. Check the open filename in Ledger. |
| Sheet | Scroll 24 lines, select a cell and compare its value with the formula strip. Totals multiply units by rate. |
| Terminal | Run help, hostname, uptime, top, ping, diagnose and clear. Recall a command and try an unknown command. All commands are simulated locally. |
| System monitor | Switch CPU, memory and traffic history. Diagnose raises CPU and memory for five samples. |

## Simulation and verification

OfficeClock steps every 250 ms. Hash the seed, worker ID and local cycle for repeatable deadlines and choices. Hosts sample every 4–7 steps. Other stations evolve every 18–48 steps. At 45 seconds in each simulated minute, raise a network incident for 15 seconds. Change network traffic, ping, service notices, chat, mail, tickets and the suspended summary. User actions are separate from the seeded stream. Compare at equal simulation steps and input order.

Check the full scene with `recs check scenes/operations-office/main.ecs`. In a temporary harness count workers, canvases and UI nodes, dispatch native requests, and verify isolation. In a window check the opening angle, legibility, direct clicks, scrolling, seating and Escape. Keep benchmarks for the next stage.
