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
| Interface | GPUI with [GPUI Kit](https://gpui-kit.com/docs/) | One Rust process, no web stack. Draws only when something changes |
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
| `forge trace GAME [N]` | Where the time of the last request went, or of the Nth from the end. `--json`: one line per request |
| `forge replay GAME [N]` | The same request again on a copy, with its recorded answers: no model, no cost |
| `forge bench [CASE...] [--runs N] [--against results.json]` | The cases of `agent/bench/` with the real model, from the root of the repository |
| `forge draw "a sheet" FILE.png` | One picture with the plan of ChatGPT |
| `forge account [NAME]` | The accounts of this computer, or use another one |
| `forge login`, `forge logout` | The ChatGPT account of Forge |

The three interfaces drive the same `Session` and receive the same events.

### Out of scope by decision

Other models and providers, parallel writers, plugins, MCP, vector search, fine-tuning, generated sounds, multiplayer, Windows and macOS, cloud sync, grammar-constrained output. The last one is unnecessary: `check` answers in 0.26 s on `scenes/pizza`, and a changing grammar would break the prompt cache.

## 2. Evidence

| Finding | Decision |
| --- | --- |
| In a 32K window, context management raises a 30B model from 9.4 to 21.2% on SWE-bench Verified and a 550B model from 6.4 to 55.6% ([2609.20804](https://arxiv.org/html/2609.20804)) | Context built by code, 30k per task |
| Bash alone lowers the 30B model from 25.2 to 10.2% (same study) | Typed tools only |
| Refusing repeated identical calls is worth 0.41 of the score at 0.75B ([2611.21407](https://arxiv.org/html/2611.21407)) | Breakers, section 8 |
| In an unfamiliar language, removing execution feedback or doc search each costs about 20 points of 73.6 ([2602.06976](https://arxiv.org/html/2602.06976v1)) | Every edit is checked, doc cards |
| A compile and test loop solves 54 of 56 Idris exercises against 22, with more iterations allowed ([2602.11481](https://arxiv.org/html/2602.11481)) | Precise diagnostics before long prompts |
| Edits by function name hit the wrong duplicate in 12.7% of cases ([2609.11957](https://arxiv.org/html/2609.11957)) | Qualified addresses, ambiguity is an error |
| Asked for one idea, a model gives the most common one. Asking for several with their probability raises diversity 1.6 to 2.1 times ([2510.01171](https://arxiv.org/html/2510.01171v2)) | Four takes with their odds, and Forge draws which one is developed |
| Feedback from an agent that plays finds dead controls and ends that never come, which reading the code misses ([2605.28258](https://arxiv.org/html/2605.28258)) | The finished game is played before it is given |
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
  src/plan.rs          Planner, art director, and the director that plays the game
  src/worker.rs        Task loop, breakers, handoff
  src/gate.rs          Completion gate
  src/rules.rs         Architecture
  src/draft.rs         Draft, snapshots, conflicts
  src/sandbox.rs       bwrap, limits
  src/tools/           One file per tool
  src/app/             GPUI: home, conversation, side panels, design system
  fonts/               Fonts inside the binary, with their licenses
  cards/               Doc cards
  template/            The start of a game: a window, a camera, a light
  bench/               Requests, hidden scenarios, the small game they change
```

`world.rs` uses the compiler as a library without its `native` feature, as `lsp/` does. `Program` links all files with their offsets and `hir.analysis` holds every read, write and event. Native builds and runs start the `recs` binary in the sandbox.

### Additions to RECS

| Addition | Contents |
| --- | --- |
| `recs check --json` | Code, message, file, span, notes, help |
| `recs play GAME SCENARIO --json` | Section 7. Generated like `--state` in `src/inspect.rs` |
| `recs run --control FD` | Section 10. Line protocol on an inherited socket |
| `recs surfaces GAME --json` | Overlapping surfaces, visible and hidden: parts, count, position and facing |

## 4. Account and model

### Sign in

Follows the [official flow](https://developers.openai.com/siwc/quickstart).

- Authorization code with PKCE S256, no client secret, callback `http://127.0.0.1:<port>/auth/callback`. The listener starts before the browser.
- First registration: `client_id=dynamic_agent_client`, `agent_name_hint=RECS Forge`. The issued client id is then used, starting with the token exchange.
- Scopes `openid profile email offline_access resource.invoke chatgpt.tokens.use.direct`, resource `https://api.openai.com/v1`. Without the granted plan scope, the app explains which permission is missing.
- Tokens: `$XDG_STATE_HOME/forge/auth.json`, mode 0600, atomic writes, never in a log, an error or a game folder. A lock serializes refreshes, five minutes before the hourly expiry. A failed refresh returns to the sign-in screen and keeps the work. Sign-out revokes.
- Default: the session of Codex in `$CODEX_HOME` (`~/.codex`), so that a user of Codex has nothing to do. Without it, sign in with ChatGPT.
- Accounts: the account button of the bar lists the sessions of this computer: Codex, its other folders `.codex-name` beside the first, and the one of Forge. A click changes the account at any time, a sign-in adds one, and a pause for the limit of a plan or a dead session offers the same list. `$XDG_STATE_HOME/forge/account` keeps the choice. The current request keeps its account, because another one cannot read its encrypted reasoning; the next request, or Resume, takes the new one. A chosen account that is gone is never replaced by another without the user.
- Sessions of Codex are only read, before each request. Forge never writes, renews or revokes them, because a renewal outside of Codex would sign Codex out: an expired one asks to use Codex once. These requests go to `https://chatgpt.com/backend-api/codex`, the only address that accepts them.

### Requests

- `POST https://api.openai.com/v1/responses`, `store: false`, `stream: true`, encrypted reasoning items sent back within a task. Tools are grouped in one namespace, `game`. The system text is the first message of the input, with the role `developer`: the service never caches its field `instructions` (measured on 2026-12-30: 55 % of a second request was cached with the field, 99.8 % with the message, which other conversations share too).
- `GET /v1/models` gives the models that the user can choose, beside the request. Without a choice, Forge uses `gpt-6.1-terra`, else `gpt-6.1-sol`, else the first of the list. The choice is for every game, stays in `app.json` and applies from the next request.
- Effort: the user chooses `low`, `medium`, `high` or Auto. Auto is `low` for work, `medium` for planning, visual checks and the restart after a failed attempt. The choice replaces `low`. What asks for more keeps at least what it asks: a design is short and decides of the whole game.
- Cache: one `session-id` header for the life of the client, also sent as `prompt_cache_key`.
- Tool schemas are sent with `strict: true`, and arguments are always validated again in Rust. If plan usage refuses `strict` or the effort field with `subscription_sharing_unsupported_capability`, the field is omitted for the session. Nothing else depends on it.
- `max_output_tokens` is refused by plan usage: Forge counts the stream and closes it at 16k tokens per response.

| Failure | Behavior |
| --- | --- |
| Broken connection or stream | Retry after 0.2, 0.5, 1, 2, 4, 8 and 15 s, then pause the task. A connection has 10 s, the headers 30 s, a silent stream 120 s |
| `503`, overload | Retry after 1, 4, 15 and 60 s, then pause the task |
| `429` plan limit, also inside a stream | Pause, save, show the usage page and a Resume button |
| `401` | One refresh, then sign-in |
| `403` not eligible | Explain which plans qualify |
| Two attempts in a row end on the same error | Pause with this error. A third attempt or a new plan would meet it again |
| The RECS compiler panics | Pause at once, with the place of the panic, and no other call to the model: it would rewrite a good game around a bug that it cannot repair |
| Anything else | Pause with the message. Never drop the draft |

Forge never switches to another payment path. The game source, the request and the images are sent to OpenAI; the first launch says so.

### Traces

Each request leaves a folder in `.forge/traces/`, the latest 30 are kept. It never holds a token.

- `trace.jsonl` — every call to the model, every try on the network (token, headers, first text, longest silence, reason of the failure, wait), every tool, every run of `recs`, the gate.
- `NNN-request.json`, `NNN-answer.json` — what was sent and answered, with the pictures as files beside.
- `start/` — the game before the request, without its assets.

A bench judges a new game with scenarios that the model never sees. Its games, traces and `results.json` stay in `target/forge-bench/`. It uses the plan of the account. A change of a tool or of the gate is measured with `forge replay`, a change of a prompt with `forge bench --against`.

## 5. Context

### Budgets

| Block | Contents | Maximum |
| --- | --- | --- |
| Prefix | Instructions, core language, architecture, tools, `kit`, `arcade` and scenario cards, the structure of a game. Identical for all tasks and games | 9k tokens |
| Map | Public interface of the game | 2k |
| Pack | Task, design, scenarios, whole modules to change, signatures, cards | 10k |
| Work | Calls and results | up to 60k in total |

Tokens are estimated at 3 bytes each, then corrected by the `usage` of each response. The order goes from stable to variable, and a task only appends, so the cached prefix grows. Each task starts a new conversation from a new pack: carrying the attempts and the pictures of the earlier ones to the last made each call of a whole game grow from 12k to 60k tokens. Only a step that the art director sends back continues its conversation. Old results are not masked: that would invalidate the cache. Short tasks replace masking.

The edit that completes a task carries `done`, and the gate runs at once. An edit that does not compile comes back with the page about its error, and with the faults of architecture of the declarations that do compile. `finish` has a field `left`, what the task asks and the game does not do: it is asked for once, then the task can end and the user reads it as a warning. Beside the model, a ring shows how full the conversation that writes the code is, out of 60k. Under the pointer it opens the detail of the request: tokens read from the cache, new and written, and the part of the plan that is used, with what this request took, when the service tells it (`x-codex-*-used-percent` headers, kept in the trace as `quota`).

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

1. Task, design, scenarios.
2. Full source of the targeted declarations.
3. Signatures of everything they use, and of what writes the same data.
4. Doc cards, chosen by a table from language constructs and library names to cards, plus those named by the planner.
5. The three latest decisions about these modules.

Under pressure, cards go first, then signatures from the engine, then the bodies the planner listed last. A dropped item stays listed by name, so the worker can `view` it.

### Cards

At most 40 cards of 800 tokens, cut from `.agents/skills/recs-game-dev/`, `docs/rfc.md` and `scenes/libs/`. Each has a rule, one compiled example and its traps. A test compiles every example. The skill then points to the cards, so the text exists once.

### Design

No genre has a recipe: the same fields hold a puzzle, a shop or a shooter.

- For a whole game the planner first writes four takes with the odds that another designer has the same idea, and develops the one that Forge draws, never the most expected one. The design has eight short fields: promise, controls, rules that act on each other, tension, moments, look, signature objects, interface. Each moment says what is new to see and what is new to do. Code only refuses an empty field and fewer than four moments.
- The plan of a whole game holds five tasks, one per step below.
- The design is in the pack of every task and stays in `design.md` of the game. Later requests read it.
- `scenes/libs/kit` holds the rules to combine, `scenes/libs/arcade` the camera, the effects and the panels. `skin` gives the panels the style of the game. No library, card, prompt or start aims at a genre: what an example shows ends up in every game.

### Build, look, play, repair

One edit that writes a whole game gives a poor place, a poor interface and rules piled on them. A place made first costs a lot before anyone knows whether the game is good. A whole game is built in steps (`STAGES` of `src/plan.rs`), each with its own page in `src/prompt/stages/`, for any kind of game:

| Step | What it does | Who judges it |
| --- | --- | --- |
| `play` | The space, every rule from the start to an end, the first two moments, with simple shapes | Scenarios |
| `moments` | The other moments, by hand | |
| `early` | Repairs of the rules, once, before anything is built round them | Director |
| `world` | The place through the camera, and the real drawing of what moves in it | Art director |
| `mood` | Light, air, colors, sounds | Art director |
| `interface` | Signs on the things, over them, in the corners, painted icons. Few words | Art director, measured faults |
| `finish` | Repairs of what playing the game shows, twice at most | Director |

- The art director (`Planner::criticize`) is a separate call that sees large pictures and the look of the design, never the code. It gives five marks. One under 7 sends the step back once, with at most four things to change.
- The director (`Planner::direct`) plays the game once its rules are complete, and again when it is finished. `src/tools/film.rs` runs it with a scripted input and gives a few pictures and the course of every public variable, state and query count. It receives a run of 45 s without a player and the constants, then sends several players at once, three times at most. A run can start just before a later moment, with statements that prepare it (`given`). The director names the moments that no run has shown, and Forge asks for them before it accepts a judgement. The speed of the systems is measured in the run that it marks as the busiest. After two repairs it plays a last time, and the user reads what is still weak.
- The interface is measured: `recs play` reports at each picture the texts over each other, cut by the window, out of their panel or too small, and counts the words shown (`src/inspect/interface.rs`). `look` tells them, the gate refuses new ones. What the interface hides in the scene is left to the eye.

The worker sees the game the same way: `look` plays an input for a while and gives three pictures with the course of the values.

### Painted icons

The worker of the interface calls `draw` once with up to nine icons. `src/tools/icons.rs` asks the service for one sheet, cuts it between the drawings and saves each icon in `assets/`. Nine icons cost one picture of the plan, in low quality, which looks the same at the size of an icon. Three pictures moved the 5 h window by about one percent. A picture takes about a minute. `forge draw "a sheet" FILE.png` tries a sentence.

### Fewer answers

An answer of the model costs more than any check, so code repairs or groups what it can.

- `edit` reads `game.score` as `score`, adds a missing last `;`, ignores white space in `replace_in` and creates a module that does not exist.
- The errors of one stage of the compiler hide those of the next one. `World::load` leaves the wrong declarations out and compiles the rest again, so all errors come in one answer.
- `rules::idle` finds what the player never meets: an event that nothing emits or handles, a variant that nothing produces, a value that nothing reads, a declaration that nothing uses. An edit mentions it, and the gate refuses it once.

### Scenarios of earlier work

A task may change or delete an earlier scenario that it contradicts. A scenario that no longer compiles with the game is removed by the gate, with a warning outside the building of a whole game: it must not bring old code back.

### Settings

`src/tuning.rs` lists the constants that hold plain values. The comment above a constant is its name for the user. In a table, the row takes the first text of the row, else the variant of the `enum` that indexes it, and the field takes the comment at the end of its line in the `struct`. Constants without a short comment go under Details, calculations are not listed.

### Interface

- `src/app/theme.json` holds every color, `src/app/theme.rs` the fonts, the spacing and the shared pieces. Screens take colors from the theme and use the components of GPUI Kit. A new color goes in the theme, never in a screen.
- Palette: neutral graphite surfaces, a white main action, blue only for selection, focus and links. Green, red and yellow only mean done, failed and paused. Text in Instrument Sans, code in JetBrains Mono.
- An action is an icon with its name and shortcut in a tooltip. Only the main action of a place has a text.
- Files and folders are chosen in the dialog of the desktop.
- `src/app/steps.rs` shows the work while it happens: the plan only in the status line, with the titles of its tasks as they arrive, then one phase for each task, with a row for each thought and each action, its result and its time. A click opens the code, the answer or the picture. Good work folds, failed work stays open. The thoughts are the reasoning summaries of the service (`summary: auto`), often only titles, and an account without them works too. `Event::Live` carries them and never goes in the journal.
- A task has a `title` for the user and a `goal` for the worker. The panel and the conversation show the title, the running task unfolds its requirements, and only the plan that waits for approval opens the goal, to edit it.
- A game leaves by the menu of its card, or a right click: out of the list, or in the trash of the desktop (`src/trash.rs`) with an Undo for 10 s. Forge never deletes a game for good.
- `App` receives the messages of the other threads through one bell, so many answers cost one frame. The conversation and the history draw only their visible rows.

### Handoff

- **Works** — sign-in, planner, worker, gate, director, app, player, export, `scenes/libs/arcade`.
- **Next** — a first `forge bench` as a reference, then one call for the plan and the work of a small request if the numbers ask for it. AppImage, license.
