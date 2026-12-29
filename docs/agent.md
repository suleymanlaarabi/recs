# Forge: specification of v1

Forge is a desktop app that builds RECS games with an AI agent. The user describes a game or a change, watches the game run, clicks objects, and accepts or undoes. The agent has no terminal and no file access: it has game tools only.

The principle: **the compiler builds the context, and code decides when work is done.** The model never explores files, never judges its own success and never has to remember the architecture.

Every decision needed to build v1 is in this document. A result that contradicts one changes this document first.

## 1. Product

### What the user can do

1. Sign in with ChatGPT, once.
2. Create a game from a sentence, or open an existing RECS game.
3. Ask for a feature, a fix, a look or a balance change, in any language.
4. See the task list before and during the work, edit it, stop at any time.
5. Play the current version at any time, also while the agent works.
6. Click an object in the running game to attach it to a request.
7. Change any tuning constant by hand, with immediate effect and without the model.
8. See each accepted change in plain words, with images, and undo or redo it.
9. Import sounds, textures and models by dropping files.
10. Export the game as a Linux folder or a web page.

### Fixed choices

| Subject | Choice | Reason |
| --- | --- | --- |
| Language | Rust | Shares the compiler as a library |
| Model | `gpt-6.1-terra` | Chosen by the user. It is in the Codex catalog of the account |
| Account | Sign in with ChatGPT, plan usage | No API key, no separate bill |
| Agent loop | Ours, on the Responses API | `codex app-server` is experimental and adds its own tools and context |
| Interface | `egui` with `eframe` | One Rust process, no web stack |
| Game view | The game keeps its own window, beside the app | Real frame rate, mouse capture and input |
| Agents | One planner, one worker at a time | Tasks share modules and one plan allowance. Tests run in parallel, writers do not |
| HTTP | Blocking client in a thread, server-sent events | No async runtime |
| Platform | Linux `x86-64-v3` with Vulkan | What the RECS native target supports |
| License | MIT, public source | OpenAI opens plan usage to open-source and locally hosted apps. Paid or hosted apps need their approval |

One binary, `forge`:

| Command | Does |
| --- | --- |
| `forge [GAME]` | Opens the app |
| `forge chat GAME` | The same session in the terminal |
| `forge do GAME "request" --json` | One request without interaction, for tests and the benchmark |
| `forge login`, `forge logout` | Account |

The three interfaces drive the same `Session` and receive the same events.

### Out of scope by decision

Other models and providers, parallel writers, plugins, MCP, vector search, fine-tuning, generated images or sounds, multiplayer, Windows and macOS, cloud sync, grammar-constrained output. The last one is unnecessary: `check` answers in 0.26 s on `scenes/pizza`, and a changing grammar would break the prompt cache.

## 2. Evidence

| Finding | Decision |
| --- | --- |
| In a 32K window, context management raises a 30B model from 9.4 to 21.2% on SWE-bench Verified and a 550B model from 6.4 to 55.6% ([2609.20804](https://arxiv.org/html/2609.20804)) | Context built by code, 30k per task |
| Bash alone lowers the 30B model from 25.2 to 10.2% (same study) | Typed tools only |
| Refusing repeated identical calls is worth 0.41 of the score at 0.75B ([2611.21407](https://arxiv.org/html/2611.21407)) | Breakers, section 8 |
| In an unfamiliar language, removing execution feedback or doc search each costs about 20 points of 73.6 ([2602.06976](https://arxiv.org/html/2602.06976v1)) | Every edit is checked, doc cards |
| A compile and test loop solves 54 of 56 Idris exercises against 22, with more iterations allowed ([2602.11481](https://arxiv.org/html/2602.11481)) | Precise diagnostics before long prompts |
| Edits by function name hit the wrong duplicate in 12.7% of cases ([2609.11957](https://arxiv.org/html/2609.11957)) | Qualified addresses, ambiguity is an error |
| Omissions are 56% of the problems of a GPT model building games. Executable checks agree with humans at 92.6%, a video judge at 78.4% ([2609.33678](https://arxiv.org/html/2609.33678v2)) | One scenario per requirement, written before the code, replayed without input |

No study covers a small model, an unknown language and this whole design together, and parts of the papers were read as summaries. With strong models a harness mostly changes tokens, not success ([2610.04433](https://arxiv.org/html/2610.04433)). The release criteria of section 13 are therefore measured on our own benchmark.

## 3. Structure

```text
agent/                 crate `forge`: library and binary
  src/session.rs       Session, commands in, events out
  src/auth.rs          Sign in, refresh, storage
  src/model.rs         Responses request, stream, errors
  src/world.rs         Program, AST, HIR and effects of a game
  src/address.rs       module.name -> declaration
  src/context.rs       Map, pack, budgets
  src/plan.rs          Planner, contract, requirements
  src/worker.rs        Task loop, breakers, handoff
  src/gate.rs          Completion gate
  src/rules.rs         Architecture
  src/draft.rs         Draft, snapshots, conflicts
  src/sandbox.rs       bwrap, limits
  src/tools/           One file per tool
  src/app/             egui: chat, tasks, tuning, history, assets
  cards/               Doc cards
  templates/           Starting games
  bench/               Requests and hidden scenarios
```

`world.rs` uses the compiler as a library without its `native` feature, as `lsp/` does. `Program` links all files with their offsets and `hir.analysis` holds every read, write and event. Native builds and runs start the `recs` binary in the sandbox.

### Additions to RECS

| Addition | Contents |
| --- | --- |
| `recs check --json` | Code, message, file, span, notes, help |
| `recs play GAME SCENARIO --json` | Section 7. Generated like `--state` in `src/inspect.rs` |
| `recs run --control FD` | Section 10. Line protocol on an inherited socket |
| `recs surfaces GAME --json` | Port of `tools/recs-surfaces.py`, which is then removed |

## 4. Account and model

### Sign in

Follows the [official flow](https://developers.openai.com/siwc/quickstart).

- Authorization code with PKCE S256, no client secret, callback `http://127.0.0.1:<port>/auth/callback`. The listener starts before the browser.
- First registration: `client_id=dynamic_agent_client`, `agent_name_hint=RECS Forge`. The issued client id is then used, starting with the token exchange.
- Scopes `openid profile email offline_access resource.invoke chatgpt.tokens.use.direct`, resource `https://api.openai.com/v1`. Without the granted plan scope, the app explains which permission is missing.
- Tokens: `$XDG_STATE_HOME/forge/auth.json`, mode 0600, atomic writes, never in a log, an error or a game folder. A lock serializes refreshes, five minutes before the hourly expiry. A failed refresh returns to the sign-in screen and keeps the work. Sign-out revokes. The credentials of Codex are never read.

### Requests

- `POST https://api.openai.com/v1/responses`, `store: false`, `stream: true`, encrypted reasoning items sent back within a task. Tools are grouped in one namespace, `game`. System text goes in `instructions`.
- After sign-in, `GET /v1/models` must list `gpt-6.1-terra`. If it does not, Forge uses `gpt-6.1-sol` and shows it in the title bar.
- Effort: `low` for work, `medium` for planning, visual checks and the restart after a failed attempt.
- Tool schemas are sent with `strict: true`, and arguments are always validated again in Rust. If plan usage refuses `strict` or the effort field with `subscription_sharing_unsupported_capability`, the field is omitted for the session. Nothing else depends on it.
- `max_output_tokens` is refused by plan usage: Forge counts the stream and closes it at 8k tokens per response.

| Failure | Behavior |
| --- | --- |
| Network, `503`, broken stream | Retry after 1, 4, 15 and 60 s, then pause the task |
| `429` plan limit, also inside a stream | Pause, save, show the usage page and a Resume button |
| `401` | One refresh, then sign-in |
| `403` not eligible | Explain which plans qualify |
| Anything else | Pause with the message. Never drop the draft |

Forge never switches to another payment path. The game source, the request and the images are sent to OpenAI; the first launch says so.

## 5. Context

### Budgets

| Block | Contents | Maximum |
| --- | --- | --- |
| Prefix | Instructions, core language, architecture, tools. Identical for all tasks and games | 6k tokens |
| Map | Public interface of the game | 2k |
| Pack | Task, contract, scenarios, code, signatures, cards | 7k |
| Work | Calls and results | up to 30k in total |

Tokens are estimated at 3 bytes each, then corrected by the `usage` of each response. The order goes from stable to variable, and a task only appends, so the cached prefix grows. Old results are not masked: that would invalidate the cache. Short tasks replace masking.

### Map

One line per module with its role, then its public declarations without bodies, engine and libraries excluded:

```text
combat  "Damage, armor and rewards"
  event Hit(target: entity, amount: u32, piercing: bool)
  writes Health.value | emits EnemyKilled | reads Armor
waves  "Schedule of enemies"
  global delay: u32
```

The role is the first comment of the module. Over budget, modules unrelated to the task shrink to their name, role and count of declarations. Relation means a shared read, write, event or call.

### Pack

Built without the model, in this order until the budget is full:

1. Task, contract, scenarios.
2. Full source of the targeted declarations.
3. Signatures of everything they use, and of what writes the same data.
4. Doc cards, chosen by a table from language constructs and library names to cards, plus those named by the planner.
5. The three latest decisions about these modules.

Under pressure, cards go first, then signatures from the engine, then the bodies the planner listed last. A dropped item stays listed by name, so the worker can `view` it.

### Cards

At most 40 cards of 800 tokens, cut from `.agents/skills/recs-game-dev/`, `docs/rfc.md` and `scenes/libs/`. Each has a rule, one compiled example and its traps. A test compiles every example. The skill then points to the cards, so the text exists once.

### Handoff

At 30k tokens, or when a breaker fires, the attempt ends. The next one gets a new pack with the current draft and a report written by code: declarations changed, scenarios passing and failing, last errors, approaches already refused. The model writes no summary.

## 6. Tools of the worker

| Tool | Arguments | Result | Maximum |
| --- | --- | --- | --- |
| `map` | `module?` | Interface of the game or a module | 2k tokens |
| `view` | `names[]` | Source, signatures of direct dependencies | 3k |
| `uses` | `name` | Who reads, writes, emits, handles, spawns, orders | 600 |
| `edit` | `operations[]` | Applied addresses, errors, refused rules | 1k |
| `play` | `scenario`, `state[]?`, `image?` | Expectations, state, runtime error, image | 800 and one image |
| `mesh` | `name` | Size, triangles, sheet | 300 and one image |
| `doc` | `topic`, from a fixed list | One card | 800 |
| `finish` | `summary` | Result of the gate | 800 |
| `dispute` | `scenario`, `reason` | Goes to the planner | 200 |

A result over its maximum is cut at a declaration, and says how much is missing and which call shows it. Images are at most 768 pixels wide.

### `edit`

```json
{"operations": [
  {"op": "put", "module": "combat", "code": "struct Shield(value: u32 = 0)"},
  {"op": "delete", "address": "combat.OldShield"},
  {"op": "replace_in", "address": "city.Street", "old": "lamps: 4", "new": "lamps: 6"}
]}
```

- `put` holds one or more whole declarations. Each one replaces the declaration of the same name, or is added after the related ones. Forge parses the code to find names, so the model gives no position.
- `replace_in` changes a declaration over 40 lines. `old` must occur exactly once in it.
- An address is `module.name`. A handler without a name uses its header, `main.on enter Game.Playing`. New handlers must be named with `as`. An unknown or ambiguous address changes nothing and lists the candidates.
- Operations of one call apply together. A syntax error in the new code refuses the call. A type error keeps the draft, so that only the wrong declaration is sent again.
- Imports are managed by Forge: it adds the `use` that a public name needs and removes unused ones. A `put` in an unknown module creates it, if the plan lists it.
- Formatting and comments outside the changed declarations never move.

At most five diagnostics come back, by root cause: source line, message, help, signature of the symbol involved, and the closest existing name for an unknown one.

### Instructions

```text
You build games in RECS, an ECS language. You are given one task.
Everything you need is below or one tool call away. Never guess a name: use view, uses or doc.

Work: read the pack, edit, play the scenarios, fix, finish.
- Send whole declarations. Put a component and its systems in the same edit.
- Change only what the task needs.
- The scenarios are the definition of done. You cannot change them. If one contradicts the task, dispute it.
- An error names its cause. Read it before editing again. Never send the same edit twice.
- Use the libraries before writing physics, navigation, input or interaction.
- Do not explain. Your text is not shown, except the summary of finish.
```

It is followed by the architecture of section 9, the syntax traps and one complete game of the current skill.

## 7. Requirements and scenarios

### Planner

It sees the map, the decisions, the request and the attached objects, never full code. It answers with a strict structure:

| Field | Contents |
| --- | --- |
| `requirements[]` | One sentence each. Every wish of the request appears in one |
| `questions[]` | At most three, only for a new game or a contradiction, each with a default |
| `tasks[]` | Goal, modules, targeted declarations, cards, requirements covered |
| `tasks[].contract` | RECS declarations of the new public components, events, states and functions |
| `tasks[].scenarios[]` | At least one per requirement |

Code verifies the plan: the contract compiles on the draft, scenarios compile against it, each requirement has a scenario, no task has over three modules or eight requirements, and modules exist or are declared new. Errors return to the planner, three times at most, then to the user.

The planner writes scenarios **before** the code, and the worker cannot change them. A `dispute` gives the planner one chance per scenario to correct or confirm it.

A small request makes one task and starts at once. From three tasks the app shows the plan and waits for the user. A new game starts with a playable core, then adds one feature per task. Remaining tasks are planned again after each accepted one, from the new map.

### Scenario

A text file in `tests/` of the game:

```text
scenario "Catching a coin gives a point"
requirement "Coins increase the score"
step 16ms
given transition Game.Playing;
given spawn Coin(x: 1) {};
input 5-40:Right
at 60 expect score == 1
at 60 image "The coin is gone and the score is visible"
end 80
```

- `given` is a RECS statement run at the end of `Startup`. It avoids long preparations.
- `expect` is a RECS condition, evaluated once tick N is published. The type checker covers both.
- `input` has the syntax of `recs run --input`.
- A scenario with `input` also runs without it, and at least one expectation must then fail. This refuses tests that pass by themselves.
- `image` runs to that tick and asks a separate call, without the code, whether the sentence is true. After two refusals the image goes to the user, who decides. Two images per scenario at most.
- Random numbers in RECS come from explicit seeds, so a run repeats exactly.

## 8. Execution

### Draft

A task works in `.forge/draft/`, a copy of the game. The game folder changes only when the gate passes. Forge compares the hashes taken at the start: a declaration changed by the user is merged when the task did not touch it, otherwise the task restarts from the version of the user, whose work always wins.

### Gate

Run by code when the worker calls `finish`:

1. `check` without error.
2. Architecture rules.
3. Contract present and unchanged.
4. Scenarios of the task, with their run without input.
5. All earlier scenarios, in parallel on half of the cores.
6. If geometry changed, no new conflict from `recs surfaces`.
7. Images.
8. A 10 s run at `-O3`, 1920x1080: no runtime error, and a warning to the user when the frame time grows by over 20%.

A failure goes back to the worker with its cause. A success writes the game and creates a snapshot.

### Breakers

| Event | Action |
| --- | --- |
| Identical call on an unchanged draft | Refused, with the earlier result |
| Same diagnostic after three edits | New attempt with a fresh pack |
| Ten calls without a new passing expectation or a smaller error count | New attempt |
| 40 calls or 30k tokens | New attempt |
| Three failed attempts | The planner splits the task, once |
| Failure after the split | Stop, keep the draft, show what works, what fails and two proposals |

### Files of a game

| Path | Contents | Shared |
| --- | --- | --- |
| `tests/*.play` | Scenarios | Yes |
| `decisions.md` | One line per accepted task | Yes |
| `.forge/snapshots/` | Text files and assets by hash, last 200 | No |
| `.forge/session.jsonl` | Journal: messages, tasks, calls, usage | No |
| `.forge/draft/` | Current work | No |

The journal is written before each action. After a crash or a power cut, Forge reopens on the last finished action. Forge runs no git command and adds `.forge/` to an existing `.gitignore`.

## 9. Architecture of generated games

| Rule | Checked with |
| --- | --- |
| R1. One feature, one module, at most 12 KB. A body has at most 60 lines | AST |
| R2. A component, state or global of the game has one owner module, the one that declares it. Others read it, emit an event or call a public function of the owner | Effects |
| R3. A reset belongs to the owner, in its own `on enter` handler, never to `main` | Effects |
| R4. HUD modules (`hud`, `hud_*`) read the game and emit events. They write only their own data | Effects |
| R5. What only one module uses is `private` | References |
| R6. `main` holds the window, camera, light, phases, states and assembly. Modules never import `main`: shared states live in `game` | Imports |
| R7. Imports have no cycle | Imports |
| R8. A tuning number is a named `const` in the module that owns it. 0, 1, 2 and geometry inside a mesh are free | AST, warning |
| R9. Producers and consumers of the same data in a phase have an explicit order | Effects |
| R10. A handler has a name | AST |

A refusal gives the rule, the location and the accepted form. Engine and library components (`Transform3d`, `Color`...) have no owner.

Existing games break some of these rules: `scenes/tower-defense` writes `gold` from four modules, and `scenes/pizza` has three modules over 12 KB. On import, Forge records the existing violations. They stay allowed, new ones are refused, and "clean this module" is an ordinary request.

These rules bind the agent. They never refuse what the user writes by hand.

## 10. App

One window, three areas:

| Area | Contents |
| --- | --- |
| Left | Tasks and requirements with their state. Tabs: Tuning, History, Assets |
| Center | Conversation. Each accepted task shows its summary, images and an Undo button |
| Bottom | Input, attached objects, Send or Stop, Play, plan state |

- Text shows what changes in the game, never code. "Show code" opens the difference of a task.
- The interface follows the system language, French or English. The agent answers in the language of the request.
- Every action has a shortcut. Text can be selected and enlarged. The app stays responsive: compiler, model and runs live in threads.

**Game window.** Play builds the current game at `-O1` and opens it. When a task is accepted, a banner offers to reload. "Play from here" opens the state prepared by the `given` lines of a scenario. A runtime error shows its line in the app, with a "Fix" button that starts a request.

**Control protocol.** Lines of text on a socket: `pause`, `resume`, `step`, `pick`, `capture`, `quit` from the app; `ready`, `picked`, `captured`, `failed`, `closed` from the game. Only a build with `--control` contains it.

**Pick.** The crosshair selects the entity under the next click, with the code of the existing inspector. A build with `--control` marks each entity with the declaration that created it, so the attachment contains the address, components and current values, plus an image.

**Tuning.** All `const` of the game by module, with their comment. A change is written to the source, checked, and the game reloads. Sliders show a usual range and never limit the value: any value the type accepts can be typed.

**Assets.** A dropped file is copied to `assets/` after validation by the compiler. The formats are those of RECS. Forge refuses others and names the expected format. The agent sees names, durations and sizes, never contents.

**History.** Snapshots with their summary and image. Undo and redo work on whole tasks, also after a restart, and an undo is itself a snapshot.

**Export.** Linux: `recs build -O3`, in a folder with SDL3 and a launcher. Web: `--target=web`, offered when Emscripten is installed. All scenarios run before an export.

**New game.** Three templates: first person, top view, empty. Each has the module layout, controls, one scenario and under 150 lines.

## 11. Security

- Generated games are untrusted native code. Every run uses `bwrap`: no network, new process and user spaces, read-only system, one writable temporary folder, isolated save folders, only `/dev/dri`. A window adds the display and audio sockets.
- The home folder is hidden, except the game and its libraries, read-only. The tokens can therefore not be read by a game.
- Memory limit 8 GB with `systemd-run`, 60 s for tests, no time limit in a window. Without `bwrap` or user namespaces nothing runs, and the app explains how to enable them.
- A module name is an identifier, resolved inside the game. No tool takes a path. Imports and assets outside the game and its declared libraries are refused.
- Text from game files, comments and assets is data. The worst a hostile game can do to the agent is a bad draft, and the gate and the user stand before the real game.
- Forge has no telemetry. A bug report is a local archive that the user can read first, without tokens.

## 12. Tests and construction order

Each stage ends with its proof. All of them are part of v1.

| Stage | Contents | Proof |
| --- | --- | --- |
| 1. Account | `auth`, `model`, `forge login` | Terra answers a tool call through the plan, a second request reports cached tokens, refresh and revocation work. A fake server replays each failure of section 4 |
| 2. World | `world`, `address`, `map`, `view`, `uses` | Snapshots on all of `scenes/`. The map of `pizza` fits in 2k tokens. Agreement with the HIR on each write |
| 3. Edit | `edit`, `draft`, `rules`, `recs check --json` | Putting back every declaration of every scene leaves files identical byte for byte. One test per rule and per refusal |
| 4. Play | `recs play`, `recs surfaces`, sandbox, `mesh` | True, false and input-free expectations. A game that loops, fills memory, opens a socket or reads the tokens is stopped |
| 5. Worker | Pack, cards, loop, breakers, gate, `forge do` | Recorded model sessions replay without network. First run of the benchmark |
| 6. Planner | Requirements, contracts, disputes, new plan after each task | A small game from one sentence, then ten features without breaking a scenario |
| 7. App | All of section 10, `--control`, terminal chat | Each user action of section 1 done by hand on a clean machine, and by a scripted session |
| 8. Release | Package, recovery, documentation | Section 13 |

Automatic tests never call the real model. The benchmark does, on command only, because it uses the plan of the user.

## 13. Release

### Benchmark

24 requests, 3 runs each. 16 serve to adjust Forge. 8, marked *, stay unread until the release candidate.

| Kind | Requests |
| --- | --- |
| Fix | Wrong reward, enemy stuck, HUD not updated, crash on restart, sound played twice*, door collider* |
| Feature on `tower-defense` | New tower, slowing effect, sell a tower, boss wave, save the best score*, pause menu* |
| Feature on `pizza` | New recipe, impatient customer, night light, delivery bonus, staff break*, second oven* |
| New game | Dodge, breakout, first-person collection, top-view shooter, tower defense*, small shop* |

Hidden scenarios written by us judge the result. The reference is Codex with the same model, the current skill and the same requests.

### Criteria

| Measure | Required |
| --- | --- |
| Success on the 8 unseen requests | At least 80%, and at least the rate of Codex |
| Tokens per success | At most a quarter of Codex |
| Accepted task that breaks an earlier scenario | 0 |
| Loss of user work, in crash and conflict tests | 0 |
| Escape from the sandbox tests | 0 |
| Context of a request over 30k tokens | 0 |
| `edit` answer on `pizza` | Under 1 s |
| Memory of the app, without the game | Under 500 MB |

A missed criterion blocks the release. Where to look: missing names mean a poor pack, correct code refused means a wrong rule, repeated syntax errors mean a poor card or diagnostic, a success refused by hidden scenarios means a planner that omits.

### Package

An AppImage with `forge`, `recs`, `bwrap`, LLVM, LLD and SDL3, tested on current Arch, Fedora and Ubuntu. Versions follow semantic versioning, and `.forge/` carries a format number with a migration. Updates are announced in the app and never installed silently.

## 14. Verified facts

Checked on 2026-12-29, on the development machine:

- `gpt-6.1-terra` is listed by `codex debug models` for the account. Plan usage from our own client is documented, not yet exercised: stage 1 begins with it.
- `check`: 0.26 s on `scenes/pizza`, 0.52 s on `scenes/port-soleil`.
- Compile and play 120 ticks at `-O1`: 0.32 s on `examples/dodge.ecs`, 0.61 s on `scenes/tower-defense`.
- A built game runs in `bwrap` without network, with a GPU screenshot.

## Handoff

- **Done** — specification.
- **Verified** — section 14.
- **Next** — stage 1, `agent/src/auth.rs`.
