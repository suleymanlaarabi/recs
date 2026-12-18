# RECS Compiler Roadmap

## Goals and scope

Implement the full language in [rfc.md](rfc.md), from `.ecs` source to a Linux x86-64 AOT executable. Provide the ECS runtime, source diagnostics and optimizations that preserve observable behavior.

The Rust frontend exposes parsing, semantic checks and verified typed HIR. `recs check` has dump modes for the AST and HIR. See the [grammar](SYNTAX.md) and [frontend conformance evidence](CONFORMANCE.md). The [native implementation plan](PLAN.md) details sections 3.1 and 3.2.

The four phases are sequential. Each phase is complete when its exit criteria pass. The checklists track implementation status.

## Target architecture

```text
.ecs source
    → tokens and AST with source spans
    → verified HIR with types, loans and effects
    → ECS IR with queries, commands, scheduling and publication
    → ECS transformations and storage selection
    → verified low-level RECS IR with typed memory operations and explicit checks
    → readable C11 source with the required C runtime services
    → GCC compilation to a native object
    → GCC driver links the native executable
```

Rust implements the frontend, ECS analysis, lowering and test oracle. A private code generation interface takes a verified low-level RECS module and a target configuration. The C backend emits a standalone translation unit. The GCC driver compiles and links it. Clang is optional for LLVM IR inspection. RECS owns storage, checks, schedule, publication and specialization decisions.

The existing Rust package contains the compiler. Its `codegen` module owns C emission and the toolchain driver. The `runtime` sources provide reusable C services. Include service fragments based on program effects, so a generated file carries the implementation it needs.

Use typed IDs and compact tables in the compiler. Intern names in the frontend and carry resolved types, exact fields and operation facts through ECS lowering. Lower the facts into native constants, direct operations and compact plans for [closed-world execution](rfc.md#closed-world-compilation). Use runtime tables for actual world state, such as entity locations and table matches. Keep frontend names and declarations in the compiler and put source diagnostic details on cold paths. The interpreter may use compiler tables for the test oracle. If a separate tooling or host interface is specified, keep its descriptors at that boundary and preserve the generated fast paths.

## Phase 1 — Implémenter la spécification dans le frontend

**Résultat attendu :** analyser toute la syntaxe de la RFC, produire une représentation typée et expliquer précisément les programmes invalides.

### 1.1. Transformer le contrat en cas de conformité

The [frontend conformance matrix](CONFORMANCE.md) maps syntax and semantic rules to tests. Cases that require execution have expected native traces and a target milestone.

- [x] Transcrire la syntaxe de la RFC en grammaire du parser, avec priorités et ordre des clauses définis.
- [x] Couvrir types, conversions vérifiées, règles numériques, chaînes, interpolation, durées et comparaisons.
- [x] Couvrir blocs, instructions et points-virgules, conditions, `if let` avec `else`, boucles `while`/requêtes, `break`/`continue`, retours sur tous les chemins, commentaires, échappements et affectations composées évaluant leur cible une fois.
- [x] Couvrir portées, mutabilité, fonctions récursives annotées, paramètres `T`/`&T`/`&mut T`, copies explicites des alias et fin des emprunts après leur dernière utilisation.
- [x] Couvrir les constantes déclarées dans le désordre, les cycles de constantes, les expressions d’initialisation autorisées, les prefabs, les surcharges et les champs par défaut.
- [x] Couvrir requêtes, optionnels, exclusions, liaisons de cibles et requêtes impossibles.
- [x] Couvrir handles, réservation par `spawn`, visibilité des commandes et invalidation par suppression.
- [x] Couvrir unicité des paires, suppression des relations, contraintes `exclusive`/`acyclic` et liaisons distinctes de source, données et cible ; rejeter les redéclarations de liaisons.
- [x] Couvrir phases standard, clauses d'ordre, itérations non ordonnées et ordre des événements ; un calcul dérivé ne déplace jamais son producteur avant un lecteur explicitement antérieur.
- [x] Couvrir états, hooks, transitions contradictoires et éligibilité des événements par lot.
- [x] Couvrir pureté, dépendances dynamiques, égalité des résultats et rétroactions réactives ; projections `derive ... for (...)` et réactions `system ... for (...)` avec curseurs par ligne.
- [x] Couvrir boucle hôte, horloges initiales, période configurable, `stop`, signaux, fin du tick avant `Shutdown` et mode virtuel à nombre de ticks fixé.
- [x] Couvrir initialisation, fenêtres `changed` par invocation, regroupement des notifications et reprise après pause. Refuser le filtre de requête `changed` dans une dérivation, y compris via une fonction.
- [x] Couvrir horloges, conversion `duration.seconds()`, échéances, rattrapage, dette et contexte temporel ; priorité des phases, phases périodiques et interdiction de cadences imbriquées.
- [x] Couvrir plafond de vagues de transitions par publication et diagnostics fatals sans annulation des publications passées.
- [x] Transformer les fragments de la RFC en programmes indépendants : les redéclarations d'entités entre exemples ne forment pas un fichier unique.

### 1.2. Lexer, parser et diagnostics

- [x] Parse grouped `if let` accesses. Check arity, duplicate names, independent borrow markers and editor completion for each alias.

- [x] Construire un gestionnaire de sources et des positions conservées jusqu'à la génération de code.
- [x] Implémenter le lexer, les erreurs lexicales et les littéraux.
- [x] Resolve local `use name;` imports for check, build and run. Validate shared dependencies, cycles, per-file diagnostics and output alias protection.
- [x] Validate constant and native trigonometry, interpolation and the optional depth-clipped spot beam.
- [x] Restrict pose synchronization to possible writer tables until structural changes invalidate the plan. Coalesce GPU instance edits for large animated scenes.
- [x] Validate water and trail parameters, world-space trail sampling, ring capacity, teleport resets and expiry.
- [x] Exercise timed canal crossings, clock hands and offshore lighthouse sweeps in the city example.
- [x] Check `use engine;`, built-in scene types, constant orientation helpers and read-only window snapshots.
- [x] Check entity scopes, prefab parameters, exposed fields, static loops, scoped defaults, dotted paths and per-instance child handles.
- [x] Resolve typed constant scene bounds and constant prefab parameters before materializing the world. Check the same function body for compile-time and native calls.
- [x] Resolve relation target selectors explicitly across the frontend and editor. Keep conditional acquisitions checked when they run, even when a call supplies a known entity.
- [x] Check primitive query aliases, native mesh winding and dynamic mesh tag addition.
- [x] Implémenter toutes les constructions de la RFC dans un AST, avec récupération après erreur pour afficher plusieurs diagnostics utiles.
- [x] Afficher fichier, ligne, colonne, portion de source, message et aide ciblée.
- [x] Ajouter `recs check <fichier>` et une sortie AST de diagnostic.

### 1.3. Analyse sémantique et HIR

`recs check <file> --emit=hir` shows verified tables and residual checks. The [release measurements](PERFORMANCE.md) cover the frontend passes and the CLI.

- [x] Construire les tables de symboles et résoudre composants, entités, prefabs, requêtes, relations, systèmes, phases, événements, machines d’état et dérivations.
- [x] Inférer les types, vérifier les appels, les champs, les affectations et les initialisations.
- [x] Évaluer les constantes dans l’ordre de leurs dépendances, y compris les champs par défaut utilisés. Signaler les cycles et les calculs invalides. Pour une lecture du monde dans un initialiseur, proposer un système dans `Startup`.
- [x] Propager les effets des fonctions jusqu'au point fixe de leur graphe d'appels : lectures, écritures, commandes structurelles, émissions, transitions, lectures temporelles, arrêt normal et accès globaux.
- [x] Représenter les chemins d'accès jusqu'aux champs et distinguer accès directs, scans et cibles d'entités inconnues.
- [x] Conserver dans l’IR les faits prouvés sur les plages, la présence des composants et la provenance des handles, ainsi que les effets qui les invalident. Identifier les données potentiellement observées, y compris via des accès dynamiques.
- [x] Analyser la durée des emprunts sur le graphe de contrôle, y compris les réemprunts et l’évaluation des arguments. Signaler les conflits prouvés aux deux accès et conserver les contrôles requis pour les identités dynamiques.
- [x] Détecter requêtes impossibles, références inconnues, héritages cycliques et contraintes d'ordre cycliques.
- [x] Vérifier conditions d'état, destinations de transition, durées positives, contexte temporel, interpolation et comparabilité des résultats dérivés.
- [x] Inférer les lectures des fonctions pures, rejeter les effets interdits dans `derive` et les cycles de calcul/réaction prouvés ; conserver les obligations dynamiques.
- [x] Represent access paths, loan checks, value dependencies, triggers and ordering constraints in verifiable, backend-independent HIR.

- [x] Check the argument and result types of `print` and `println`, and propagate their immediate output effect through calls for initializer and purity checks.

### Critères de sortie

- [x] Toute la syntaxe de la RFC possède des cas valides et invalides couverts par les tests.
- [x] `recs check` accepte les exemples autonomes et rejette les erreurs attendues avec leur position.
- [x] Chaque règle de la RFC est représentée par un cas de conformité ; aucune sémantique supplémentaire n'est inventée par le backend.
- [x] Les effets transitifs, déclencheurs, dépendances réactives et obligations d'emprunt sont inspectables dans une sortie HIR ; les erreurs de cycle, pureté, transition et durée ont des diagnostics dédiés.

## Phase 2 — Produce the first native program through C

Compile and run a simple sequential ECS world end to end. See the [clean build and differential evidence](CONFORMANCE.md#phase-2-release-acceptance) and the [matched performance measurements](PERFORMANCE.md#matched-direct-rust-acceptance).

### 2.1. C code generation and native toolchain

- [x] Verify the Linux x86-64 target and GCC toolchain with a smoke program. Document the reference version, compile and link commands, and clean build procedure.
- [x] Lower the verified HIR and ECS IR to typed low-level RECS IR with explicit evaluation order, control flow, memory operations, lifetime boundaries and residual checks. Verify the lowered module before emission.
- [x] Compute sizes, alignments, field offsets and strides for the target C ABI during lowering. Verify layout agreement in generated C. Pass typed operands, bound columns or explicit sizes and alignments to helpers.
- [x] Emit readable C11 for arithmetic, branches, loops, calls, returns, fields, globals, records, strings and required checks. Include the C runtime services selected by whole-program effects. Keep compiler layout tables and type registration out of execution.
- [x] Emit standalone `.c`, `.o` and native executables. Invoke GCC with structured arguments and surface missing tools, compiler failures and linker failures distinctly.

- [x] Lower output calls to typed writes. Reuse interpolation formatting and emit the output service only for reachable calls. Compare native output bytes with the oracle and check source diagnostics for failed output.

### 2.2. Minimal ECS runtime

- [x] Validate grouped access against the oracle with a side-effecting receiver, failed probes and writes through successful bindings.

- [x] Store components in contiguous typed archetype columns. Encode tags as table presence. Precompute known table layouts and matches for named and local queries, including exclusions. Resolve optional column presence before the row loop. Create runtime tables and bind new matches in phase 3 when structural commands require them.
- [x] Use index and generation handles with a defined retirement rule. Reserve every static handle before materializing prepared defaults, prefabs and initial values. Preserve independent ownership and validate the world before hooks.
- [x] Lower `entity[Component]`, assignment, `&`, `&mut`, value and reference parameters, and `copy` to typed access and value operations. Preserve immediate writes, borrow lifetime and dynamic liveness, presence and alias checks.
- [x] Execute the compiled sequential schedule. Implement startup, an injectable monotonic host clock, configurable 16 ms tick starts without busy waiting, explicit simulation advancement, and normal shutdown on `stop` or signals. Fatal faults bypass `Shutdown`.
- [x] Run one state machine with a condition, transition and hooks, one scalar derivation with fixed global dependencies, one change reaction, and one fixed-step simulation system. Use the publication and scheduling semantics of the RFC for this subset. Diagnose valid constructs outside native phase 2 support at the source.

### 2.3. Tools, oracle and acceptance

- [x] Add `recs build`, `recs run`, `--emit=c`, `--emit=obj`, `--tick-period D` and `--ticks N`. The executable accepts the clock options. Finite runs advance virtual time without waiting.
- [x] Bake fixed scene links and world poses. Test native parent movement, rotated and scaled offsets, leaf updates, reparenting and idle propagation counts.
- [x] Build graphical executables through GCC with SDL3 and embedded Vulkan shaders. Keep the display out of virtual runs.
- [x] Keep fixed scene templates and proved finite `f32` pose expressions compact. Cull rectangular index ranges before producing root poses, upload visible cells per view, and reuse visibility until invalidated. Test lines, surfaces, volumes, and prefab children at up to one billion roots.
- [ ] Extend the proof and template coverage to additional typed expressions and hierarchies. Compare every supported form with the expanded reference and retain a bounded fallback when proof fails.
- [x] Interpret the ECS IR in a sequential Rust test oracle. Compare native snapshots by stable identities, and compare transition, reaction and deadline traces with injected time. Cover zero ticks, early stop, absent access, invalid handles and fatal diagnostics.
- [x] Measure startup, dense scans, point access and assignment against direct Rust with the same layout, data, checks and effects. Inspect generated C and optimized GCC machine code, including helper bodies. Confirm typed stores, omission of unused services and absence of per-row invariant resolution, type-property lookup and traversal allocation.

### Exit criteria

- [x] A dedicated example with components, prefabs, entities, queries, functions and systems compiles and runs. It demonstrates state, derivation, reaction and a native deadline.
- [x] Native and oracle states and traces agree for order-insensitive fixtures in `-O0` and `-O3`. Required dynamic checks and precise source diagnostics survive both modes.
- [x] Generated code passes the inspection and benchmark criteria. Correct avoidable overhead and document reproducible differences from direct Rust.
- [x] The native toolchain is reproducible in a clean GCC environment. The emitted C file recompiles independently with the documented command.

## Phase 3 — Couvrir toute la sémantique ECS de la RFC

**Résultat attendu :** exécuter entièrement le langage, avec un comportement correct avant les optimisations ECS avancées.

### 3.1. Mutations structurelles et relations

- [x] Preserve presence checks across migrations. Validate source order for immutable exclusive links and retain dynamic indexes for mutable relations.

- [x] Lower `spawn`, `add`, `remove` and `despawn` to deferred operations with their compiled payload layouts and value operations. Preserve command order across different command types. Bind the required copy, move, drop and notification work and omit unused paths. Resolve presence at publication where earlier commands can change it, including the in-place replacement and absent removal cases.
- [x] Reserve spawn handles and apply the RFC visibility and generation rules. Verify creation from inline entries, including empty entities and runtime payloads, and creation from prefab templates.
- [x] Extend the static archetype plans from phase 2 to tables created by structural commands. Compile known source and destination layouts into migration plans. For a runtime composition, bind the table's columns and query matches at creation and bind each remaining transition plan at first use. Reuse plans for repeated migrations, including last-row moves and location repair. Select cleanup for `despawn` from the actual table and the affected relation indexes. Avoid per-command heap allocation for fixed-size payloads when the command buffer already has capacity.
- [x] Garantir qu'aucun emprunt actif ne traverse une publication qui déplace ses données.
- [x] Implémenter relations simples et relations avec données, index des sources et des cibles, et requêtes sur les paires. Garder l’identité des cibles hors des signatures de table. Abaisser les accès et commandes de paire, puis vérifier valeurs par défaut, emprunts, notifications et cibles créées ou supprimées dans le même lot.
- [x] Bind the deletion, multiplicity, `exclusive` and `acyclic` paths to the relation declaration. Validate dynamic targets and required graph constraints against the preceding commands, including cycles introduced within a batch.

- [x] Prototype a regular value column with implicit slots, sparse page writes, dense materialization, and separate location exceptions. Match the dense scan with direct C and inspect the optimized kernel. Run `gcc -O3 examples/native-performance/regular-storage.c -o target/regular-storage && target/regular-storage 1000000`.
- [ ] Integrate regular blocks into native mutable queries and publication. Validate mixed regular and materialized runs, internal relations, handle recycling, and ownership and notification order against the expanded world.

The native path binds component transitions and relation indexes before their repeated use.
Pair-change windows and row subscriptions are covered in sections 3.3 and 3.5.
See [conformance](CONFORMANCE.md#native-relation-and-scheduling-acceptance)
and [release measurements](PERFORMANCE.md#native-relations-and-publication).

### 3.2. Ordonnancement et sûreté des accès

- [x] Construire l’IR ECS complète et le graphe des systèmes, phases, consommateurs et points de publication. Spécialiser les points selon les effets possibles et franchir les publications vides par un test local, omis quand la compilation prouve ce cas.
- [x] Carry transitive effects for fields, components, globals, relations and structural mutations into lowering.
- [x] Accept shared access between unordered work items. Check an allowed result in native execution and the exact result under explicit constraints.
- [x] Traiter conservativement les accès par entité dynamique, y compris au sein d'une même boucle.
- [x] Vérifier les conflits d’alias à identité dynamique avant le second emprunt. Générer les accès prouvés compatibles sans contrôle d’alias.
- [x] Respect transitive order constraints and diagnose cycles, incompatible placements and constraints that split a cadence group.

### 3.3. Événements et changements

**Native status.** Typed batches freeze eligibility after producers publish commands, transitions and hooks. Guards can traverse changed queries and issue effects. Their outgoing batches publish after the accepted batches. Changed queries track components, live relation pairs and projections with per-consumer cursors. Retained components carry their versions and pending writes across migrations. Component scans and single-relation scans can use sparse traversal. Mixed scans with relation-only filters and scans over changed projections can still traverse stable rows.

- [x] Générer les listes de destinataires et les tampons typés d’événements. Partager chaque lot par référence entre consommateurs. Pour un événement sans consommateur, conserver les effets et erreurs de ses arguments et éliminer le tampon.
- [x] Apply structural commands, state transitions and hooks before routing the producer's events. Freeze guard eligibility for each batch and acknowledge any changed queries the guard reached.
- [x] Support multiple producers and consumers. Accept producers of the same event without a relative order, including at a shared deadline. Deliver batches in publication order and retain pending batches until the consumer's next phase slot with their eligibility fixed. Release each batch after the last consumer and release remaining batches after `Shutdown`.
- [x] Capturer les lots à l’entrée du handler, exécuter chaque événement dans l’ordre avec écritures immédiatement visibles, puis publier une fois par lot ; reporter tout lot reçu après la capture. Traiter tous les événements capturés sans plafond global d’invocations.
- [x] Respecter les conflits entre événements visant une même entité ; ne pas paralléliser ces écritures par simple découpage du tampon.
- [x] Suivre uniquement les données observées. Figer la fenêtre `changed` à l’entrée du corps ou du lot et garder un curseur par consommateur et requête. Au succès, avancer les requêtes parcourues jusqu’à cette borne, en laissant les écritures de la publication courante pour le passage suivant.
- [x] Indexer au plus la dernière version publiée par ligne vivante et composant suivi. Tester le résultat vide, les fenêtres rares et denses, les migrations, la suppression et la réutilisation d’un index d’entité. Vérifier qu’un consommateur suspendu conserve les changements sans retenir les écritures intermédiaires.
- [x] Inclure mutations via fonctions, accès directs, relations, ajouts et publications dans ce suivi. Rendre les écritures immédiatement lisibles dans le corps courant, sans déclencher de réaction avant publication ; conserver la composition des requêtes jusqu'à celle-ci.

### 3.4. États et transitions

**Native status.** State waves dispatch compiled hook routes, preserve intermediate hook observations and report conflicts and wave limits. A single machine dispatches hooks directly by variant. Final-state activation routes index ordinary work, reactions, event eligibility and cadences by machine. One publication queues each affected multi-machine condition once. A guard with observable effects still runs at its original evaluation point. Accepted event batches keep their eligibility.

- [x] Implémenter plusieurs machines globales indépendantes, leurs états initiaux et les conditions composées d'activation.
- [x] Compile ordered exit and entry hook routes per machine and variant. Dispatch only the routes required by each publication wave. Preserve exit/commit/enter order, per-hook command publication and intermediate observations.
- [x] Regrouper les demandes identiques et diagnostiquer les destinations contradictoires d’une même vague, même entre hooks ordonnés ; respecter les publications de producteurs distincts explicitement ordonnés.
- [x] Regrouper les demandes de tous les hooks dans la vague suivante ; vérifier ses contradictions avant les sorties, exécuter toutes les sorties puis tous les changements d’état puis toutes les entrées. Appliquer les commandes à la fin de chaque hook, différer notifications et éligibilité des événements jusqu’aux états finaux ; couvrir aussi les hooks initiaux et la limite de 1 024 vagues par publication, configurable par `--max-transition-waves N`.
- [x] Indexer les conditions par machine d’état. Réévaluer les conditions affectées, actualiser les réactions et échéanciers concernés et préserver les lots d’événements déjà acceptés.

### 3.5. Dérivations et réactivité pour la présentation

**Native status.** Typed lazy caches stay current through aliases and shared reborrows. Compiled write routes update fixed dependencies by row and field. Fixed global sources share version words. Dynamic read logs replace their entries on refresh and reuse their buffers. Point-only projections can keep their cached values after an unrelated single write. Structural publications retire caches that lose membership. Row reactions preserve pending observations across pauses. Native checks reject feedback through point writes, changes to aggregate query membership, deferred commands, state hooks and event batches before applying the offending effect. See [native subscription and feedback checks](CONFORMANCE.md#native-subscription-and-feedback-checks).

- [x] Construire le graphe de valeurs et les caches de résultats dérivés ; invalider dès l'écriture et recalculer avant lecture, y compris dans le même corps. Comparer le résultat final au dernier résultat publié pour notifier, sans propager les résultats intermédiaires.
- [x] Generate computed components, inferred fields and filters. Keep query aliases, point aliases and shared reborrows live across writes. Reject explicit mutations and multiple-row projection queries.
- [x] Matérialiser/retirer les projections aux publications selon leurs entrées ; gérer les dépendances entre projections jusqu'à stabilisation sans exposer de résultat partiel.
- [x] Implémenter les systèmes par entité avec première exécution par correspondance, suivi `changed` par champ/ligne et réinitialisation après sortie puis retour dans la requête ; publier leurs commandes à la fin du lot.
- [x] Générer les comparaisons prévues par type et arrêter la propagation si le résultat est identique ; distinguer cela des notifications d'écriture des sources.
- [x] Implémenter `when changed` sur une ou plusieurs sources, la première exécution, le regroupement et l'acquittement des notifications après succès. Respecter phases, cadences et créneaux d'ordre ; conserver les invalidations dont le créneau est passé, y compris à l'initialisation.
- [x] Compile ranks by topological sort and use a rank-indexed ready set to skip empty slots. Check activation during a pass, deferral after a slot and one execution per pass or deadline.
- [x] Conserver l’invalidation pendant un état inactif, puis actualiser avec les valeurs courantes à la réactivation ; intégrer la prochaine échéance si la réaction est temporisée.
- [x] Compiler les dépendances fixes par type de projection et par champ. Utiliser des versions partagées pour les sources globales fixes. Instrumenter uniquement les choix dynamiques, dédupliquer leurs lectures et remplacer leurs liens obsolètes. Réutiliser les capacités des tampons.
- [x] Observer les correspondances de requêtes et les relations, avec invalidation correcte sur ajout/retrait/destruction ; un suivi conservateur reste acceptable avant optimisation.
- [x] Détacher les abonnements obsolètes et libérer les caches/chaînes lors des changements de branche, de cible et de la destruction du monde.
- [x] Run the score and title, selected entity and inventory examples. Verify that an inventory field change wakes the affected rows only.

- [x] Stabiliser les dérivations invalidées observées, même si leur réaction est temporairement inactive ; différer les valeurs sans abonné jusqu’à leur lecture sans différer la présence des projections. Vérifier les notifications en attente et les comparaisons au dernier résultat publié.

### 3.6. Horloges et systèmes périodiques

**Native status.** Cadences use the simulation timeline. Groups with multiple deadlines use a heap ordered by deadline and compiled rank. Single-timer groups and periodic phases address their timer directly. State changes update affected timers after the final transition wave.

- [x] Implement simulation accumulation, integer deadlines, `duration.seconds()` and the deadline context for `time.elapsed`.
- [x] Expose the same frame delta to runtime bodies, guards and global derivations. Publish it once per frame, invalidate dependent derivations only when the duration changes and reuse the value during catch-up. Test real and virtual frames, lifecycle boundaries and fixed-step integration.
- [x] Execute phases in order. Process deadlines chronologically and carry unprocessed deadlines across frames. Later phases see the last published state.
- [x] Répéter tout le graphe d'une phase périodique par pas avec un contexte temporel commun, places fixes et publications terminées entre pas ; refuser `every` sur ses systèmes et sur les systèmes de cycle de vie.
- [x] Use a single cadence group per ordinary phase. Index deadlines by date, break ties by compiled rank and diagnose orders that would split the group. Remove clock selection from syntax, analysis, lowering and runtime scheduling.
- [x] Indexer les cadences par machine d’état. Après stabilisation des hooks, mettre à jour les cadences concernées par une modification d’état final. Effacer la dette à la désactivation et repartir de l’heure figée au début du tick (zéro avant le premier tick) à la réactivation, y compris pendant un rattrapage.
- [x] Combiner cadence et sources `changed` : consommer l'échéance sans invocation si aucune invalidation n'est en attente, sans perdre une modification pendant l'inactivité.
- [x] Exposer la configuration du rattrapage et les diagnostics de retard ; tester débordements, avancements nuls et grands sauts sans utiliser l'horloge murale dans les tests.

### 3.7. Conformité complète

- [x] Check dynamic virtual windows, view reassignment and last-window shutdown in the native executable. Check layered viewports, resize, independent closure and per-window input routing on the desktop.
- [x] Check both keyboard call forms and primary window handoff when windows close.

The [native acceptance scenarios](CONFORMANCE.md#native-acceptance-scenarios) give inputs and expected results for the HIR handoff.
The reference executor compares state waves, event batches, change windows,
cadences, projections and row reactions with GCC at `-O0` and `-O3`.
The [differential fixtures](src/native/tests/conformance.rs) check publication boundaries,
permitted batch traces and generated ECS programs. The [frontend mutation test](tests/frontend.rs)
checks diagnostic spans after reproducible UTF-8 edits.

- [x] Run `main.ecs` end to end. Verify that the player stays at 100 health before the first attack deadline and drops to 90 at the deadline.
- [x] Étendre l'oracle à toutes les constructions, avec états attendus et traces des publications observables.
- [x] Tester les handles et cibles de relations déclarés plus bas, les valeurs de prefab indépendantes et la lecture du monde complet dans les hooks initiaux et `Startup`. Couvrir les relations initiales invalides et vérifier l’arrêt avant les hooks en cas d’erreur d’initialisation.
- [x] Tester arrêt depuis `Startup`, système, handler, hook et `Shutdown`, demandes multiples, signaux et fin des phases restantes ; vérifier les horloges du premier tick, dépassements hôtes et mode virtuel avec zéro ou plusieurs ticks.
- [x] Tester mutations pendant les itérations, création/suppression répétée, handles périmés, relations multiples et consommateurs indépendants.
- [x] Tester les compteurs et curseurs à leur limite, les lots vides et les chaînes d'événements.
- [x] Tester deux parcours `changed` dans la même invocation, via une fonction et au sein d’un lot. Couvrir requête ignorée, parcours vide, `break`, écritures visibles au second parcours et acquittement qui laisse les écritures du lot au prochain passage.
- [x] Couvrir le parcours menu → partie → pause → reprise, les hooks initiaux, transitions vers soi-même, contradictions et cascades ; vérifier l'absence de rejeu des événements reçus hors état actif.
- [x] Tester résultats dérivés inchangés, NaN/zéros signés, chaînes égales, changements de branche/cible, composants facultatifs, suppressions, appartenance de requête et abonnés multiples.
- [x] Vérifier l'UI après modifications regroupées, pendant une pause et après reprise ; compter les invocations pour détecter recalculs inutiles et notifications perdues.
- [x] Compare fixed-step physics, catch-up debt and periodic reactions under virtual time. Cover simultaneous deadlines and overflow.
- [x] Vérifier la trace accélération/intégration à 16ms puis à 32ms, suivie d’un unique rendu ; couvrir phases périodiques, cadences indépendantes, dette et diagnostics de cadences imbriquées.
- [x] Vérifier les copies indépendantes, la reprise du même composant après dernière utilisation, les branches et sorties de boucle, les réemprunts d’appel et les champs distincts. Couvrir un conflit statique, un conflit dynamique et un `if let` sur une donnée absente.
- [x] Vérifier les requêtes de dégâts avec sources/cibles distinctes et plusieurs paires, dont plusieurs sources visant la même victime.
- [x] Tester ajout tardif de `Text`, retrait/réajout d'entrées, destruction et réutilisation d'index, changements de champ dérivé, pause et retour d’une ligne ; contrôler les compteurs d’invocation par entité.
- [x] Read a projection again through the same alias, a shared parameter and a field reborrow. Verify that copies stay independent and that a result restored before publication does not notify.
- [x] Vérifier les lectures dérivées avant/après un producteur ordonné sur deux ticks ; aucun déplacement implicite du producteur.
- [x] Tester événements vers une phase ultérieure, déjà passée ou périodique sans pas ; créneau dépassé, ordre des lots, état modifié après acceptation, lecture du monde courant et libération finale après `Shutdown`.
- [x] Tester deux impacts dans un lot, suppression différée, lots distincts avec publication intermédiaire, capture des lots et auto-émission reportée ; vérifier aussi un lot de plus de 65 536 événements sans arrêt lié à son volume.
- [x] Tester une réaction invalidée avant/après sa place, plusieurs invalidations regroupées, chaîne producteur → UI → rendu et nouvelle échéance ; vérifier l’absence de rejeu et de notification perdue.
- [x] Tester transitions depuis sorties/entrées et hooks initiaux, conflits entre hooks ordonnés, plusieurs machines dans une vague, visibilité des créations entre hooks et éligibilité des événements selon les états finaux.
- [x] Check the 10 ms and 16 ms deadline trace at 32 ms, followed by the UI and batch capture. Cover tie order, a rejected split group, reactivation and the catch-up limit.
- [x] Test pause and resume in separate publications of the same frame and a return to the original state within one publication. Verify the 48 ms deadline for a 16 ms cadence resumed at 32 ms, including during catch-up. Verify that work after resume still reads the current frame delta.
- [x] Tester la limite exacte de vagues, la vague excédentaire arrêtée avant ses sorties, sa configuration, les demandes sans effet et la remise à zéro par publication, y compris au démarrage/arrêt. Vérifier qu’un grand nombre de hooks dans une vague ou de lignes réactives ne consomme pas cette limite.
- [x] Comparer les états et les traces sous le même temps virtuel. Comparer exactement les résultats et les ordres garantis. Pour les petits cas sensibles à l’ordre de parcours, comparer chaque résultat et sa trace à une permutation autorisée par l’oracle. Vérifier notamment la fidélité de l’ordre à l’intérieur de chaque lot et l’absence de doublons ou de pertes.
- [x] Fuzzer le frontend et générer de petits programmes ECS pour comparer interpréteur et code natif.
- [x] Exécuter les vérifications mémoire adaptées au runtime et à ses frontières non sûres.

### Critères de sortie

- [x] Chaque fonctionnalité de la RFC possède au moins un programme natif de conformité et ses principaux cas limites.
- [x] Les programmes invalides sont rejetés ; les obligations dynamiques donnent une erreur définie plutôt qu'un comportement mémoire indéfini.
- [x] L'oracle, le natif non optimisé et le natif optimisé respectent le même contrat observable.
- [x] Les systèmes ordinaires s’exécutent une fois par tick. Systèmes conditionnels, réactions, hooks, consommateurs et cadences respectent leurs déclencheurs, publications et phases. L’oracle valide les traces temporelles et réactives selon les ordres garantis par la RFC.
- [x] Le compilateur implémente tout le langage de la RFC, même lorsque son exécution reste séquentielle.
- [x] Inspect and measure structural operations and hook routing in release builds. Cover known and dynamic compositions, first use and repeated transitions, payloads with and without cleanup, empty and active hook routes, and observed and unobserved writes. Confirm the steady path reuses bound plans and the generated operations retain the oracle's publication order and errors.
- [x] Measure empty publications and sparse `changed` traversal in sequential execution. Count dispatched slots and bitmap reads with one ready reaction among thousands. Count `changed` candidates separately from tick timings. See [release checks](PERFORMANCE.md#phase-2-and-3-release-checks).

GCC 16.2.1 release checks covered known and dynamic migrations, owned string
cleanup, active and empty hook routes, and observed and unobserved writes.
The dynamic fixture bound two additional transitions on its first tick and
reused both on later ticks. The structural benchmark at 4,096 rows recorded
27 allocation calls on the first migration tick and zero on the second.

Feedback fixtures cover structural effects on observed entity, relation and
projection queries, stable component identities across migrations, and
effects from row-originated hooks and handlers. They compare the reference
executor and GCC builds at `-O0` and `-O3`, including source locations for
rejected effects. The native acceptance run passed 128 release tests and 83
native sanitizer tests. See [native subscription and feedback checks](CONFORMANCE.md#native-subscription-and-feedback-checks).

## Phase 4 — Optimiser, paralléliser et livrer le compilateur complet

**Résultat attendu :** réaliser les optimisations annoncées par la RFC, prouver leur correction et mesurer leur intérêt sur des workloads représentatifs.

### 4.1. Optimisations ECS et représentation mémoire

- [x] Share adjacent entity probes, specialize mixed scans, index dense immutable searches and reuse static mesh runs. Check moving ancestors and changed output offsets. Compare the [city and isolated traffic kernel](CONFORMANCE.md#traffic-and-static-scene-extraction) with release builds.

- [x] Use the typed baseline from phases 2 and 3. Specialize queries, functions and migration kernels further when proved filters, columns, effects or compositions remove work. Share typed kernels with bound parameters where variants offer little benefit.
- [x] Verify component mutation routes before C emission. Bind a source table when a publication queues one mutation per distinct scan entity. When several tables are possible, dispatch once and reuse cached edges for runtime tables. Check known and runtime-discovered transitions against the oracle and inspect GCC machine code. [Validation](CONFORMANCE.md#native-archetype-migration-acceptance)
- [x] Supprimer code, composants, champs, événements et suivi `changed` inutilisés lorsque leur absence ne change aucun effet observable.
- [x] Implémenter les représentations AoS, SoA et hybrides avec une ABI interne cohérente ; choisir la représentation à partir des accès et d'un modèle de coût mesurable.
- [x] Fusionner les boucles compatibles en préservant leurs domaines complets, dépendances, commandes, événements et observations `changed`.
- [x] Supprimer certains délais structurels uniquement lorsque la validité des itérations et les observations restent identiques.
- [x] Borner la spécialisation et la fusion pour éviter l'explosion du temps de compilation et de la taille du binaire.
- [ ] Indexer les abonnements par donnée observée et utiliser des files dédupliquées ; affiner l’invalidation par champ, présence, relation et critères de requête sans balayage global par tick. Stocker les projections par colonnes et les lignes réactives dans des ensembles compacts, sans table de noms ou allocation par notification.
- [x] Spécialiser les lectures des projections quand la validité du cache est prouvée et compter les recalculs sur des lectures répétées avant et après une écriture. Inspecter le code généré pour vérifier l’absence de contrôle d’alias sur les accès prouvés compatibles.
- [x] Éliminer les dérivations inutilisées, limiter allocations et copies de chaînes, et mesurer l'intérêt d'une évaluation différée tout en conservant les diagnostics et observations requis.
- [x] Maintenir une agrégation à partir des changements quand la transformation préserve ses résultats et erreurs, notamment lors des ajouts, retraits et débordements. Mesurer le coût de maintenance et le parcours complet.
- [x] Séparer les domaines d'états mutuellement exclusifs si leur disjonction est prouvée ; aucune fusion ne traverse une transition, une échéance ou une observation réactive incompatible.

Static projection writers with fixed row targets use a bounded publication path.
General dynamic projection subscriptions still need compact column storage and
sparse invalidation after multiple writes or structural changes.
[Validation and measurements](CONFORMANCE.md#phase-41-ecs-optimizations)

### 4.2. Parallélisme et réductions

- [ ] Run ready work on a worker pool within publication barriers. Serialize overlapping work in any order allowed by the schedule when it cannot run safely in parallel.
- [ ] Prouver la disjonction des filtres et des domaines d'entités avant d'autoriser des écritures parallèles.
- [ ] Autoriser le parallélisme par champ seulement si le stockage, les largeurs des accès machine et les opérations générées n'accèdent pas aux mêmes octets.
- [ ] Découper les grands lots en tranches contiguës. Mesurer le seuil à partir duquel l’envoi aux workers est rentable et le coût des écritures sur des lignes de cache voisines.
- [ ] Utiliser des tampons de commandes et d'événements par worker avec une fusion qui respecte l'ordre observable retenu.
- [ ] Reconnaître les réductions associatives autorisées et générer leurs accumulations locales puis leur combinaison.
- [ ] Refuser les réassociations flottantes ou les transformations de débordement qui violent les règles numériques du langage.
- [ ] Tester avec plusieurs nombres de workers, des ordonnancements variés et des collisions de cibles.
- [ ] Paralléliser les dérivations et réactions indépendantes sans double calcul, réveil perdu ou acquittement prématuré ; protéger les abonnements et respecter les barrières d'états et de temps.

- [ ] Verify that workers preserve complete output calls and that independent producers can write in either order.

### 4.3. Native optimization and observability

- [x] Bind scan fusion, state dispatch and feedback routes in the verified execution plan. Carry required native function inlining through the verified function signature.
- [ ] Configure GCC optimization flags for the supported build modes. Preserve the language's numeric and effect semantics.
- [ ] Exposer des boucles vectorisables avec des accès réguliers et traiter correctement les queues de boucles.
- [ ] Prouver et éliminer les contrôles redondants, par exemple le risque de passer sous zéro dans `hp.value -= min(hp.value, hit.damage)`. Vérifier dans l’IR ou le code machine les accès directs, les contrôles déplacés hors boucle et les cas dynamiques qui les conservent.
- [ ] Carry proved alias, alignment and range facts into C code. Emit assumptions only where their preconditions hold, and verify their effect in machine code.
- [ ] Rapporter les décisions de spécialisation, fusion, vectorisation, parallélisation et leurs motifs de refus.
- [ ] Générer les informations de débogage reliant fonctions et instructions natives aux sources ECS.
- [ ] Afficher les graphes et IR de diagnostic sans rendre leur format interne partie de l'API du langage.
- [ ] Expliquer pourquoi un système s'est réveillé ou reste suspendu : source invalidée, chemin dérivé, état courant, échéance, dette temporelle ou contrainte d'ordre. Tracer les transitions dépassant leur limite de vagues, avec activation explicite des traces détaillées.

### 4.4. Validation des performances et livraison

- [x] Lower a root scene loop once and keep the values that change between instances in columns. Expand it when the shape varies, a value needs the general evaluator, or any work can observe its entities.
- [x] Draw unobserved scene loops from one template and one pose per root. Cull instances, select tessellation by projected size and upload static data once.
- [x] Reuse a prepared `-O3` engine and unchanged executables in `recs run`.
- [x] Compile shared light and bloom data for unobserved scene loops, and omit render passes and SPIR-V variants by program effects.
- [x] Bound local lights per view and tile. Reuse cascaded sun and spot shadow maps until their projections or casters change. Composite depth-tested bloom independently per view.
- [x] Validate the lighting budgets on the 1080p example and the 100 × 100 Pine Hollow scene. Compare p95 CPU and GPU times with matched baselines. [Validation](CONFORMANCE.md#lighting-and-bloom-measurements)
- [ ] Store observed scene loops as regular columns with computed handles and parents instead of expanding every entity in the compiler.
- [x] Validate particle emitter parameters and check world-space extraction with opaque scene geometry.
- [ ] Compare engine publication, extraction and upload costs against matched direct C/SDL scenes with one and two windows. Record compiler time, binary size, CPU and GPU costs, and confirm omission of unused SDL and input services.

- [ ] Measure parsing, analysis, ECS transformations, C emission, GCC compilation and linking separately.
- [ ] Mesurer temps de tick, débit, latence, mémoire, allocations et taille des binaires à charge identique.
- [ ] Couvrir scans denses, accès ponctuels, relations, mutations structurelles, événements avec collisions et mondes mixtes, sur plusieurs tailles jusqu'aux millions d'entités.
- [ ] Separate cold table and transition creation from steady scans, point writes, replacement, insertion, removal and cleanup. Vary live entities, touched columns and unused declarations independently. Check that unused declarations add no execution work. Record time and allocations per operation, cycles, branch misses and cache misses where available. Report the impact on compilation time and executable size.
- [ ] Comparer chaque optimisation activée/désactivée, puis mono/multithread, avec le même programme, le même état et les mêmes paramètres matériels.
- [ ] Benchmark representative workloads against mature ECS implementations to identify remaining overhead. Match observable behavior and inputs, and document differences in safety checks, layout and scheduling before claiming a gain.
- [ ] Comparer systématiquement les résultats à l'exécution de référence ; publier les gains, régressions et limites réellement observés.
- [ ] Mesurer une présentation majoritairement stable, des rafales de changements, des sélections dynamiques, des agrégations de requêtes et des changements d'état : recalculs, réveils, allocations, mémoire d'abonnements et latence jusqu'à la sortie à jour.
- [ ] Mesurer, pour 1 000, 100 000 et 1 000 000 lignes, le coût par ligne et par abonnement : mémoire, allocations, invalidations, recalculs et latence p50/p95/p99. Comparer monde stable, 1 % et 100 % de lignes modifiées, changements de cible/branche et plusieurs abonnés ; vérifier qu’une dérivation sans abonné ne recalcule pas à chaque publication.
- [ ] Mesurer une requête `changed Position` après son premier passage, avec 0, 1, 1 % puis 100 % de positions modifiées sur un million. Compter les lignes examinées et produites, les allocations, le coût des écritures et la latence. Vérifier qu’un seul changement ne provoque pas de balayage des lignes stables.
- [ ] Mesurer les dérivations avec une écriture sur une ligne, puis une source globale fixe partagée. Vérifier le nombre de recalculs en activité et en pause, y compris une valeur qui change puis revient entre deux créneaux.
- [ ] Mesurer les entrées actives, la capacité et la mémoire du suivi pendant une longue session avec entités détruites et indices réutilisés. Inclure un consommateur suspendu pendant des écritures répétées sur la même ligne et comparer le suivi fin à une stratégie conservatrice correcte.
- [ ] Measure frame timing overhead, catch-up debt and deadline scheduling cost. Report simulation accuracy and host scheduling latency.
- [ ] Add CI for conformance, diagnostics, the C backend, native tests and supported memory checks.
- [ ] Livrer CLI, aide, exemples autonomes, instructions d'installation, versions compatibles et procédure de construction depuis zéro.
- [ ] Tenir une matrice reliant chaque garantie de la RFC à son implémentation, ses tests et, pour les optimisations, ses mesures.

### Critères de sortie

- [ ] Toutes les fonctionnalités et familles d'optimisation annoncées sont implémentées avec un repli correct lorsque leurs préconditions ne sont pas réunies.
- [ ] La suite de conformité passe en séquentiel et en parallèle avec et sans optimisations. Elle utilise les mêmes horloges injectées et vérifie les traces d’états, de réactivité et de temps selon les ordres garantis.
- [ ] Des exemples contrôlés démontrent effectivement spécialisation, choix de stockage, fusion, SIMD, réductions et exécution concurrente.
- [ ] Les performances sont documentées à partir de mesures reproductibles ; aucune promesse de gain universel n'est requise.
- [ ] Un utilisateur peut installer la chaîne, compiler les exemples et diagnostiquer ses erreurs sans modifier le compilateur.

## Définition finale de « terminé »

The four phases are complete when the conformance matrix covers every RFC feature, valid programs become correct native executables, invalid programs produce defined diagnostics, and optimizations preserve the language contract.
