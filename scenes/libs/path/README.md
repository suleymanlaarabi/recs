# Path

Lines through space, as `Buffer<TubeStop>`, and what is laid along them. Written in RECS over the mesh tools of the engine.

| Function | Effect |
| --- | --- |
| `track_of(&path, closed)` | Measures a line: `track.length`, and `track.far` at each stop. |
| `spot_at(&mut track, s)` | The place at the length `s`, with its directions `along`, `side` and `up`. Asking in order is fast. |
| `spot_off(&spot, along, side, up)` | A place beside it. |
| `path_even(&mut path, closed)` | Takes small waves out. Corners and open ends stay. |
| `path_tighten(&mut path, &floor, &held)` | As short as possible over a surface, between the stops that are held. |
| `lay_line(&mut m, &path, &line, closed)` | A ribbon, a string, a chain, rings or beads, in one or more strands. `Line` is in millimetres. |
| `lay_ruffle(&mut m, &path, frill, full, closed, calm)` | A strip in waves. `frill` is its depth and the length of a wave, in millimetres. |

`scenes/studio` uses all of them for cords, hems and the borders of cut-outs.
