# Local game data

Start with the [playable example](../examples/persistence/main.ecs) and the [language contract](rfc.md#local-persistence-use-persist). Run `cargo run --release -- run examples/persistence/main.ecs -O3`. Create slot A, open the chest and save. Wait for the confirmation, then load A after restarting. The chest stays open. Creating slot B gives you a fresh chest while preserving the player's total. Use Preview before changing settings to try Cancel.

## Choose a lifetime

| Lifetime | Put here | When it writes |
| --- | --- | --- |
| `settings` | Volume, display and shared input preferences | After 500 ms without edits, on apply or flush, and at shutdown |
| `profile` | Achievements, account-wide unlocks and shared inventory | After 2 s without edits, on flush or profile switch, and at shutdown |
| `save` | Per-playthrough inventory, progress and selected world fields | Explicit checkpoint or configured autosave |

Use `on SaveCreated` to initialize a new adventure. Call `save.commit()` after the changes to keep. Wait for `SaveCompleted` before switching to another slot. A write made during capture belongs to the next checkpoint. Check `save.dirty` before leaving. A failed operation can report `UnsavedChanges`, `InvalidData`, `IoError`, `AlreadyExists`, `NotFound`, `CapacityExceeded` or `Busy`. Retry a busy request at a later publication. Use `save.discard()` only when dropping uncommitted changes is intended. It leaves the last checkpoint on disk.

## Storage and recovery

Set a stable game ID before distributing a build. On Linux the configuration root defaults to `~/.config` and the data root to `~/.local/share`. Absolute XDG overrides are honored.

```text
$XDG_CONFIG_HOME/<game>/settings.toml
$XDG_DATA_HOME/<game>/current
$XDG_DATA_HOME/<game>/profiles/<profile>/profile.recs
$XDG_DATA_HOME/<game>/profiles/<profile>/saves/<slot>.recs
```

The runtime takes an exclusive game lock. A second instance that cannot acquire it keeps defaults and reports `profile.ready == false`. Settings use TOML tables named for the groups. Enums use variant names. Out-of-range fields fall back to their defaults. Rewriting settings regenerates the file, including only declared fields.

Binary manifests contain scope, format version, named fields, layout descriptors and a checksum. For fields of at least 64 KiB, immutable blocks live in a sibling `.recs.pages` file. The writer syncs pages before publishing the manifest via a temporary file, backup link, rename and directory sync. The loader validates staged fields before installing them. If a valid backup exists it can recover a broken manifest and move the damaged file to `.invalid`. Both generations can reference the same pages. **Copy the entire profile directory when backing up a game.** Checksums detect accidental damage. Profile deletion moves the directory out of the active catalog. Slot deletion removes its manifest, backup and page file.

## Evolve and inspect data

```sh
recs persist inspect examples/persistence/main.ecs
recs persist freeze examples/persistence/main.ecs
recs persist validate examples/persistence/main.ecs
recs save list --game examples/persistence/main.ecs --profile default
recs save inspect a --game examples/persistence/main.ecs
recs save validate a --game examples/persistence/main.ecs
recs save export a --game examples/persistence/main.ecs
recs save diff a b --game examples/persistence/main.ecs
```

Freeze writes a JSON schema under `schemas/` beside the entry file. Check these files into version control and run validate in CI. Validation compares retained keys with frozen schemas. Adding fields uses their initializers, and removing fields drops data on the next write. For a rename, keep the original spelling with `renamed("gold")`. Binary scalar migration supports same-signedness integer widening and enum reordering by variant name. Keep nested layouts stable. Slot validation checks framing and checksums. Runtime loading additionally checks compatibility with compiled fields. Export produces typed byte arrays.

## Implementation handoff

- **Done** — Declaration expansion and UI bindings live in `src/syntax/parser/`, validation in `src/semantic/persist.rs`, write tracking in `src/native/publication/`, and LLVM bindings in `src/native/codegen/llvm/persist.rs`. The native runtime is under `src/native/runtime/persist/`. The vendored TOML reader is tomlc99 with its license in the source files. Schema and slot commands live in `cli/src/persist_cli.rs`.
- **Verified** — `cargo test --test persistence` covers restart, profiles, sorted catalogs, automatic and manual checkpoints, recovery, selected static components, UI expansion, schema changes, command output and page reuse. The [benchmark](performance.md#persistence) covers idle, sparse, dense and large writes.
- **Spawned instances** — `src/syntax/persist_spawn.ecs` holds the generated tables: a row for each instance, its number, and two tables for each buffer. Numbers stand for the entities that components name. An idle tick reads nothing. With 20,000 instances, one edit and one `save.mark()` per tick cost less than 0.01 ms.
- **Saved resources and texts** — `persist Resource;` registers the variables of the fields (`kept_resources` in `src/syntax/parser/resource.rs`). The `string` fields of saved prefab components are byte tables, filled by three native functions. Checked with a headless script for a commit, changes, discard and load.
- **Saved relations** — `persist Relation;` is generated by `src/syntax/parser/persist/instances/relations.rs` from the end of `persist_spawn.ecs`. Native code counts the changes of each saved relation (added, removed, stored, data written in place): an idle tick compares one counter. Checked with headless scripts for a reload with saved instances, and for undo and redo. No test of the repository covers it yet.
- **Next** — Keep unselected runtime resources alive during replacement. Move synchronous loading and transitions off the frame path. Add safe page reclamation that retains both published generations, explicit migration functions and nested schema validation. The current page file grows with changed data. Compression and interactive UI performance remain unverified.

The release workspace run on the working tree based on `481812b` passed 169 tests, including all 12 persistence cases. One test was ignored and `navigators_follow_areas_and_views_focus_the_aligned_item` was excluded after reproducing its unknown-name errors on the unchanged commit. The demo ran for 300 virtual ticks. The six-case release benchmark recorded a 0.262 ms steady-frame P99 and 0.346 ms maximum for the 100 MiB workload, and a 0.655 ms P99 for dense inventory edits. These are local headless observations. Raw output is in `target/bench-persist/summary.json`.
