# Plan d’implémentation du frontend RECS

Ce plan décompose en quatre phases de travail la totalité de la [phase 1 de ROADMAP.md](ROADMAP.md#phase-1--implémenter-la-spécification-dans-le-frontend). La [RFC](rfc.md) fixe le contrat du langage. Le dépôt contient aujourd’hui un package Rust sans dépendance, un `main` de démonstration et le programme `main.ecs`.

**Livraison attendue.** Un frontend qui accepte tout programme conforme, rejette les erreurs statiquement démontrables avec des diagnostics précis et produit une HIR typée, vérifiée et exploitable par les étapes suivantes. Les vérifications qui exigent un monde ou un historique d’exécution deviennent des obligations explicites dans la HIR. Leurs scénarios et résultats attendus figurent dans la matrice de conformité, avec leur phase de validation native.

## Phase 1 — Grammaire, sources, analyse syntaxique et CLI

### 1.1. Établir la grammaire et la matrice de conformité

- [x] Rédiger la grammaire de travail à partir des formes de la RFC. Fixer les points d’entrée, terminaux, listes, délimiteurs, associativités, clauses et possibilités de récupération.
- [x] Distinguer les contraintes de forme des contraintes de sens. Le parser reconnaît par exemple `source[(Relation, cible)]` et `source[Composant]`. La résolution détermine ensuite la nature et le type des noms.
- [x] Recenser chaque règle normative dans la matrice ci-dessous. Pendant l’implémentation, ajouter pour chacune l’ancre RFC précise, l’identifiant du cas, le test et le résultat attendu. Examiner aussi les règles exprimées dans les exemples.
- [x] Extraire les fragments en programmes indépendants. Ajouter leurs seules déclarations de contexte indispensables et conserver la forme illustrée. Tester `main.ecs` tel quel. Pour les fragments illustrant un seul mécanisme, fournir le contexte sémantique nécessaire, notamment les ordres requis.
- [x] Traiter les formes limites avant d’écrire leurs productions. Prendre en compte le `if let` sans `else` montré par la RFC et la forme avec `else`, ainsi que la distinction `changed` filtre et `when changed` déclencheur. Faire remonter toute divergence réelle entre règles et exemples au contrat de référence avant de figer des tests contradictoires.

### 1.2. Construire le socle Rust

- [x] Introduire `src/lib.rs` et les modules `source`, `syntax`, `semantic` et `ir` au moment où ils sont utilisés. Garder `main.rs` centré sur les arguments, l’entrée/sortie et les codes de sortie. L’API de bibliothèque accepte le nom et le contenu d’une source et renvoie une représentation valide ou des diagnostics structurés.
- [x] Conserver le texte UTF-8 une fois par fichier. Stocker les positions en offsets d’octets avec un ID de fichier et un intervalle demi-ouvert. Documenter la capacité du type d’offset, contrôler la taille à l’entrée et calculer les lignes et colonnes au rendu à partir des débuts de ligne.
- [x] Centraliser les diagnostics avec code stable, position principale, notes secondaires et aide ciblée. Traiter entrée illisible, UTF-8 invalide, EOF, CRLF, onglets et texte Unicode. Trier les diagnostics de manière déterministe.
- [x] Utiliser des IDs typés et des tables contiguës pour l’AST et les listes à longueur variable. Interner les identifiants une fois par compilation, en réutilisant les tranches de source durant le lexing. Décoder les chaînes lorsqu’il faut produire leur valeur. Garder le détail destiné aux diagnostics hors du chemin sans erreur.

### 1.3. Implémenter lexer et parser

- [x] Scanner mots-clés, identifiants ASCII, ponctuation, opérateurs simples et composés, nombres, suffixes et unités de durée. Vérifier les octets et délimiteurs invalides, les commentaires non imbriqués, les séquences incomplètes et les frontières de tokens. Conserver les plages des littéraux pour la conversion typée.
- [x] Lexer les chaînes et les interpolations en morceaux. Traiter échappements, accolades, expressions imbriquées et chaînes dans les expressions avec les mêmes règles que le code ordinaire. Garder les positions d’origine sans recopier ni reparser le contenu.
- [x] Utiliser une descente récursive pour les déclarations et instructions et une table de précédence pour les expressions. Couvrir les accès postfixés, les réemprunts, les conversions, les courts-circuits et l’associativité complète. Lever les ambiguïtés par le contexte et un nombre borné de tokens d’avance.
- [x] Implémenter les déclarations de types, composants, tags, relations, événements, globales, constantes, entités, prefabs, fonctions, requêtes, états et phases. Couvrir systèmes, hooks, handlers, dérivations scalaires, projections et systèmes par entité.
- [x] Implémenter blocs, boucles nommées et locales, `if`, `if let`, `else if`, affectations, retours et instructions structurelles. Couvrir constructions de valeurs, surcharges, paires, `spawn`, appels de commandes, `emit`, `transition` et `stop`.
- [x] Appliquer l’ordre des clauses de la RFC. Couvrir `as`, `in`, `for (...)`, `every ... using ...`, `when` et les contraintes répétables `before`/`after`, suivant la déclaration. Tester clauses dupliquées, déplacées ou interdites.
- [x] Récupérer aux limites de déclaration, de bloc, d’instruction et de liste. Consommer un token ou sortir de la production à chaque reprise. Limiter les diagnostics en cascade et traiter proprement les imbrications extrêmes pour éviter un débordement de pile.
- [x] Installer `recs check <fichier>` et `recs check <fichier> --emit=ast`. Utiliser le code 0 sur succès, 1 sur entrée ou programme invalide et 2 sur erreur d’usage. Réserver stdout aux sorties demandées et stderr aux diagnostics. Le succès de la commande sans option exigera la HIR validée à la fin du plan.

**Sortie de phase.** Toutes les familles syntaxiques ont des cas de parsing valides et invalides. `main.ecs` donne un AST complet. Les erreurs récupérées pointent les tokens concernés, avec des sorties reproductibles. Mesurer le premier profil lexer/parser sur les jeux de la phase 4.

**Implementation status.** The parser and syntax diagnostics are available. The [syntax matrix and first release measurements](SYNTAX.md) cover this phase. Phase 2 adds name resolution and type checking.

## Phase 2 — Résolution, types, constantes et construction de la HIR

### 2.1. Résoudre les déclarations et les portées

- [x] Collecter déclarations, signatures et membres avec leurs positions avant de résoudre les corps. Installer types intégrés, opérations intégrées et phases standard. Résoudre les références vers l’avant par ID. Vérifier la catégorie attendue et signaler les collisions à leurs deux déclarations.
- [x] Respecter la visibilité après déclaration, le masquage dans un sous-bloc et l’unicité par portée. Traiter paramètres, alias de boucle et de `if let`, champs et variantes. Distinguer le nom global de cible qui filtre une paire du nouveau nom qui lie sa cible. Vérifier l’ordre, l’arité et l’unicité des liaisons source, données et cible.
- [x] Résoudre fonctions, types de retour et champs de projection dans l’ordre de leurs dépendances. Grouper les composantes fortement connexes du graphe d’appels. Exiger les annotations des fonctions récursives, y compris en récursion mutuelle, et expliquer les cycles qui empêchent le typage ou le calcul.
- [x] Utiliser des tables de noms par portée ou catégorie lorsque nécessaire. Résoudre chaque occurrence une fois. Les passes suivantes manipulent des IDs de type, champ, déclaration, requête et variable.

### 2.2. Typer les expressions et les corps

- [x] Vérifier les entiers signés et non signés, les flottants, `bool`, `string`, `duration`, `entity`, `unit` et les valeurs structurées. Appliquer le contexte aux littéraux, le défaut `i32`/`f64` et les suffixes explicites. Tester la borne négative minimum, les débordements, les conversions flottant-entier et les durées exactes en nanosecondes.
- [x] Encoder précisément les opérations numériques et comparaisons, `as`, `min`, `max`, `sqrt`, `duration.seconds()` et `copy`. Respecter l’arrondi IEEE, les NaN et infinis, la troncature vers zéro et la vérification des divisions et plages. Partager les règles entre typage, évaluation constante et obligations dynamiques.
- [x] Vérifier formatabilité et ordre d’évaluation des interpolations, égalité par contenu des chaînes et format canonique indépendant de la locale. Distinguer l’égalité d’expression du comparateur de résultats dérivés, qui compare les flottants par bits et les structures par champs.
- [x] Vérifier appels, champs, valeurs possédées, paramètres `T`, `&T`, `&mut T`, mutabilité et copie explicite d’un alias sur un passage par valeur. Rejeter les références implicites, stockées ou retournées. Marquer les origines d’alias pour l’analyse d’emprunts.
- [x] Construire des blocs et des arêtes de contrôle par corps. Représenter branches, courts-circuits, boucles, fins de portée, `break`, `continue` et `return`. Vérifier conditions booléennes, contrôles hors contexte et retours de valeur sur tous les chemins. Abaisser chaque affectation composée en préparation de la cible, lecture unique, calcul du membre droit, opération vérifiée et écriture.
- [x] Vérifier `if let` sur un accès de composant, de paire ou une liaison optionnelle. Représenter séparément succès avec alias et absence du composant, de la paire ou du handle. Typer les accès en lecture seule des champs dérivés et les arguments de `emit`, `transition` et commandes.

### 2.3. Préparer les données initiales et les requêtes

- [x] Construire le graphe des constantes et des valeurs par défaut effectivement utilisées. Évaluer chaque nœud dans l’ordre des dépendances, avec un chemin source sur un cycle. Respecter les courts-circuits et la sémantique numérique vérifiée. Identifier chaque accès interdit dans un initialiseur et proposer `system ... in Startup` quand il dépend du monde.
- [x] Représenter les handles d’entités statiques par identités symboliques résolues avant les valeurs. Réserver leur matérialisation au démarrage natif. Autoriser leur usage là où la RFC le permet, y compris les cibles déclarées plus bas.
- [x] Valider champs en trop, dupliqués ou inconnus, champs manquants, formes positionnelle et nommée et valeurs par défaut. Résoudre l’héritage simple des prefabs, détecter les cycles et appliquer les surcharges par composant ou paire. Préserver l’indépendance des valeurs et distinguer les valeurs préparées des surcharges de `spawn` évaluées à l’émission.
- [x] Calculer les compositions initiales. Vérifier doublons et contraintes `exclusive`/`acyclic` sur le graphe initial effectivement résolu, surcharges incluses. Pour les ajouts différés, conserver l’obligation de vérifier la source, la cible et la composition après les commandes précédentes, avant tout remplacement exclusif.
- [x] Normaliser les requêtes nommées, locales, projections et systèmes par ligne en descripteurs partagés. Conserver ordre de liaison, filtres requis, exclus, facultatifs et `changed`, donnée de paire et type de cible. Détecter les contradictions prouvées, vérifier l’usage des options et interdire les projections susceptibles de produire plusieurs lignes par entité. Garder l’identité de cible distincte de la signature de composition.

**Sortie de phase.** Les exemples autonomes ont des arbres typés, un flot explicite et des descripteurs de données inspectables. Les erreurs de nom, de type, d’initialisation et de requête ont chacune un test et une position. Les vérifications d’emprunts et d’effets de la phase suivante conditionnent encore le succès public de `check`.

**Implementation status.** `recs check <file>` runs the phase 2 checks. `--emit=ast` emits the syntax tables. The library exposes `lower(&Source)` and `analyze(&Source, &Ast)`. The HIR holds typed values, control-flow successors and scope exits, normalized query descriptors, prepared data, and the operation checks consumed by later analyses.

| Contract | Coverage |
| --- | --- |
| [Types and control flow](rfc.md#types-et-expressions) | `infers_forward_projection_fields_and_contextual_returns`, `keeps_expression_and_derived_float_equality_distinct`, `rejects_semantic_errors_at_the_relevant_source` |
| [Initializers and prefabs](rfc.md#constantes-et-état-global) | `prepares_dependency_order_defaults_and_symbolic_targets`, `rejects_semantic_errors_at_the_relevant_source` |
| [Queries and pairs](rfc.md#relations-avec-données) | `prepares_dependency_order_defaults_and_symbolic_targets`, `rejects_semantic_errors_at_the_relevant_source` |
| Standalone examples and depth | `lowers_the_rfc_examples_and_example_program`, `lowers_long_flat_chains_and_forward_dependencies` |

### Release measurements

The HIR uses contiguous operand, field, local, and flow tables. Ordered dependency walks use explicit stacks and flat adjacency slices. Type dependencies first discovered during lowering have a bounded diagnostic fallback. The constant evaluator memoizes values and shares prepared record fields by ID. Scope exits refer to existing local chains, so an exit does not copy the list of active locals. The initializer pass reuses its composition map and uses indexed stamps for exclusive relations.

The measurements use Rust 1.98.0-nightly (3daae5e42) on an Intel Core Ultra 9 185H, pinned to logical CPU 8. Each process parses once, warms up twice, and times nine runs of `analyze`. The times exclude parsing, input generation, and destruction of the returned HIR. Peak RSS includes both syntax and semantic tables and the benchmark process. Hardware cycles, branch misses, and cache misses were unavailable.

| Input | Declarations or entities | Integrated median and range | Integrated peak RSS |
| --- | ---: | ---: | ---: |
| `main.ecs` | 5 declarations | 3.96 µs (3.51–5.61) | 9,788 KiB |
| Forward constants | 1,000 | 0.41 ms (0.38–0.50) | 9,788 KiB |
| Forward constants | 10,000 | 4.73 ms (4.67–4.84) | 12,332 KiB |
| Forward constants | 100,000 | 53.17 ms (52.47–53.78) | 101,888 KiB |
| Forward calls | 1,000 | 0.36 ms (0.36–0.39) | 9,788 KiB |
| Forward calls | 10,000 | 3.68 ms (3.62–3.71) | 11,148 KiB |
| Forward calls | 100,000 | 43.45 ms (43.21–43.97) | 107,084 KiB |
| Prefab instances with an acyclic relation | 1,000 | 0.55 ms (0.54–0.56) | 9,964 KiB |
| Prefab instances with an acyclic relation | 10,000 | 5.06 ms (5.01–5.34) | 13,472 KiB |
| Prefab instances with an acyclic relation | 100,000 | 61.07 ms (59.44–62.27) | 107,940 KiB |

The first working phase 2 build took 77.72 ms and 117,048 KiB on the 100,000-entity world. The integrated build took 61.07 ms and 107,940 KiB on the same input. At 100,000 entries, the constant and call workloads took 4.3% and 2.8% longer in this comparison. Call peak RSS fell by 3.3% and constant peak RSS rose by 2.5%. These builds include both validation changes and data layout changes. The measurements cover their combined effect.

To reproduce the workload, save the driver below as `/tmp/recs-phase2-bench.rs` and run it from the repository root. Use an available logical CPU consistently across builds. The driver prints the minimum, median, and maximum in nanoseconds.

```sh
cargo build --release --lib
rustc --edition=2024 -O /tmp/recs-phase2-bench.rs \
    --extern recs=target/release/librecs.rlib -o /tmp/recs-phase2-bench
taskset -c 8 /tmp/recs-phase2-bench world 100000
```


```rust
use recs::{
    analyze, parse,
    source::{FileId, Source},
};
use std::{fmt::Write, hint::black_box, time::Instant};
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let count: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let mut text = String::new();
    match mode.as_str() {
        "constants" => {
            for i in 0..count - 1 {
                writeln!(text, "const C{i} = C{} + 1;", i + 1).unwrap();
            }
            writeln!(text, "const C{} = 0;", count - 1).unwrap();
        }
        "functions" => {
            for i in 0..count - 1 {
                writeln!(text, "fn F{i}() {{ return F{}(); }}", i + 1).unwrap();
            }
            writeln!(text, "fn F{}() {{ return 0; }}", count - 1).unwrap();
        }
        "world" => {
            text.push_str("struct Position(x: f32, y: f32)\nrelation Parent() exclusive acyclic\nprefab Origin { Position: {0, 0} }\n");
            for i in 0..count - 1 {
                writeln!(text, "E{i}: Origin {{ (Parent, E{}) }}", i + 1).unwrap();
            }
            writeln!(text, "E{}: Origin {{}}", count - 1).unwrap();
        }
        "main" => text = std::fs::read_to_string("main.ecs").unwrap(),
        _ => unreachable!(),
    }
    let source = Source::new(FileId(0), "bench", &text).unwrap();
    let ast = parse(&source).unwrap();
    for _ in 0..2 {
        black_box(analyze(&source, &ast).unwrap());
    }
    let mut runs = Vec::new();
    for _ in 0..9 {
        let start = Instant::now();
        let hir = analyze(black_box(&source), black_box(&ast)).unwrap();
        runs.push(start.elapsed().as_nanos());
        black_box(hir);
    }
    runs.sort_unstable();
    println!("{mode} {count} {} {} {}", runs[0], runs[4], runs[8]);
}
```

## Phase 3 — Emprunts, effets, dépendances et ordonnancement

### 3.1. Calculer les accès et obligations de sûreté

- [x] Décrire un accès par sa racine et son chemin de champs, sa provenance et son mode lecture/écriture. Distinguer globales, locaux, paramètres, ligne de requête, entités statiques ou dynamiques, source et cible de paire, projection et présence. Conserver l’origine de l’accès jusqu’au diagnostic.
- [x] Déduire le mode des alias de boucle et de `if let` à partir de leurs usages. Calculer la vivacité sur le graphe de contrôle par propagation arrière et liste de travail. Terminer le prêt à la dernière utilisation possible sur chaque chemin, au plus tard à la sortie de sa portée ou du tour.
- [x] Modéliser réemprunts et suspension des accès incompatibles par le parent. Garder chaque prêt d’argument actif depuis son évaluation jusqu’au retour de l’appel, pendant l’évaluation gauche à droite des arguments suivants. Couvrir champs distincts, prêt entier couvrant ses champs, jonctions, boucles et accès par projections.
- [x] Classer chaque concurrence d’accès en disjonction prouvée, conflit prouvé ou identité dynamique. Relier les deux accès dans l’erreur statique. Placer le contrôle dynamique avant le second emprunt et le conditionner à la présence. Tester plusieurs lignes visant la même cible et la réutilisation légitime d’un alias après sa dernière utilisation.
- [x] Propager plages, relations de valeurs, présences et provenance des handles sur le flot. Traiter récursion et boucles avec un domaine fini et des faits conservateurs aux jonctions. Invalider les faits au point où une écriture, un alias, un appel ou une publication peut les changer. Prouver la sûreté de `hp.value -= min(hp.value, hit.damage)` en liant le minimum à la même valeur lue et conserver le contrôle si cette identité est perdue.

### 3.2. Résumer puis propager les effets

- [x] Collecter les effets directs par corps. Suivre lectures, écritures, scans et filtres `changed`, globales, commandes structurelles, émissions par type, transitions par machine, lectures temporelles et arrêt. Différencier effets immédiats et effets de publication ainsi que les erreurs observables.
- [x] Propager les effets sur le graphe condensé des appels et itérer au point fixe dans les groupes récursifs. Reporter les accès sur les chemins réels des arguments empruntés. Utiliser des descriptions d’accès finies et un résumé conservateur lorsque la provenance se perd. Conserver une chaîne d’appels témoin pour les diagnostics.
- [x] Déduire les contextes d’appel requis. Une fonction qui lit `time.delta` ou `time.elapsed` exige un contexte périodique à chaque appel accessible. Une lecture de requête `changed` exige un consommateur et s’attache à son ID de requête nommé ou local. Interdire cette lecture et tout autre effet interdit dans un `derive`, même derrière plusieurs appels.
- [x] Représenter la réservation immédiate de `spawn` et la visibilité différée des compositions. Garder les actions de `add`, `remove` et `despawn` avec leurs règles d’absence et d’invalidation. Conserver l’évaluation et les erreurs des arguments de `emit` même pour un événement sans destinataire.
- [x] Représenter les frontières d’invocation, de ligne et de lot. Distinguer les écritures immédiatement visibles du moment de publication des commandes, transitions et événements. Identifier les écritures et présences potentiellement observées ainsi que les publications prouvées vides, sans supprimer de contrôle avant que la preuve soit disponible.

### 3.3. Analyser états, réactivité et temps

- [x] Vérifier variantes et destinations, conditions booléennes d’état et placement des hooks, handlers et systèmes. Préparer état initial, listes de hooks et destinataires par type d’événement. Représenter l’éligibilité par lot après stabilisation des états, avec le créneau de consommation propre au handler. Appliquer aussi les contraintes d’ordre aux hooks qui peuvent se retrouver dans la même vague, en distinguant sorties et entrées.
- [x] Décrire demandes de transition, regroupement des destinations identiques, demande sans effet vers l’état actif et contradictions entre corps ou hooks. Rejeter les contradictions démontrées lorsqu’elles se produisent dans une même vague effective. Encoder le contrôle des destinations dynamiques et de la limite par publication, avec la séquence de machines et hooks nécessaire au diagnostic.
- [x] Décrire séparément dépendances de calcul, déclencheurs et appartenances aux requêtes. Pour les projections, conserver champ et identité de ligne. Pour les lectures conditionnelles, sélections de cibles et agrégations, garder les sites effectivement observables et les chemins dynamiques. Propager les lectures pures via les appels.
- [x] Vérifier la pureté et les résultats possédés et comparables de `derive`. Calculer les cycles prouvés de dérivation et les rétroactions transitives vers une source observée. Conserver une obligation pour les cycles dépendant des identités ou chemins lus en exécution. Vérifier la lecture seule des projections, y compris par appel, et l’actualité requise à chaque lecture, avec réemprunt temporaire en lecture des sources autorisées.
- [x] Distinguer le curseur de filtre de requête `changed` du déclenchement `when changed`. Encoder la fenêtre figée par invocation ou lot, l’identité du consommateur et de la requête, l’acquittement des parcours effectués et la reprise après pause. Décrire l’initialisation et les notifications par ligne, la perte et le retour d’une appartenance et les invalidations en attente.
- [x] Constater les périodes positives, exactes et constantes et la validité des horloges et contextes. Préparer les métadonnées de simulation et de `real_time`, première échéance, limite de rattrapage, dette, réactivation selon l’heure de début de tick et valeur du premier delta réel. Décrire les paramètres de transition et de temps à transmettre à la compilation ou à l’exécutable selon la roadmap.
- [x] Encoder `stop` comme effet d’arrêt normal différé. Lier les obligations de cycle de vie à l’initialisation, `Startup`, aux ticks et à `Shutdown`. Enregistrer les scénarios de conformité de la matrice pour les signaux, l’arrêt fatal et le temps virtuel.

### 3.4. Vérifier l’ordre explicite et préparer les créneaux

- [x] Résoudre placements et arêtes d’ordre entre phases et travaux. Vérifier les contraintes incompatibles, la cadence imbriquée, la cadence interdite durant le cycle de vie et les cycles. Donner le chemin d’un cycle et l’emplacement des clauses.
- [x] Contracter les systèmes périodiques d’une même horloge dans chaque phase ordinaire en un groupe ordonnable. Valider ses contraintes externes et internes. Refuser une chaîne qui coupe le groupe et expliquer les placements compatibles. Garder les arêtes internes pour les seules échéances simultanées.
- [x] Préparer des rangs topologiques stables, avec départage par déclaration entre créneaux prêts indépendants. Reconnaître les ordres transitifs existants. Une lecture de dérivation conserve sa dépendance de valeur et le rang explicite du lecteur, même s’il précède le producteur.
- [x] Indexer les candidats aux conflits par données et phases compatibles. Examiner les chemins de champs, les filtres disjoints, les conditions d’état, les accès inconnus et les effets de publication. Distinguer conflit mémoire, ambiguïté observable exigeant un ordre et sûreté à décider selon les identités dynamiques. Diagnostiquer les ambiguïtés établies avec les accès et les ordres valides proposés. Transmettre à la phase 3 de la roadmap les informations requises pour l’ordonnancement et ses contrôles restants.
- [x] Éviter la fermeture transitive dense par défaut. Utiliser les rangs comme filtre et vérifier l’accessibilité sur les candidats pertinents, avec réutilisation bornée des résultats lorsque les mesures le justifient. Un grand nombre de systèmes indépendants doit rester proche du coût de construction du graphe.

**Sortie de phase.** La HIR expose des faits et obligations typés pour les emprunts, l’ordre, les effets transitifs, les déclencheurs et le temps. Les cycles et conflits établis ont un témoin sourcé. Un handle dynamique ou une présence inconnue garde les contrôles requis.

**Implementation status.** The frontend runs the phase 3 analyses from `analyze` and `recs check`. The resulting `Hir.analysis` contains access paths, loan entry and last-use facts, call effects, calculation dependencies, subscriptions, hook and event routes, and the phase schedule. `analyze` verifies the HIR before returning it, and `recs check --emit=hir` uses the verified result.

| Contract | Frontend evidence |
| --- | --- |
| [Loans and argument order](rfc.md#durée-des-emprunts) | `loans_follow_paths_and_argument_evaluation_order`, `dynamic_loan_check_is_conditioned_on_the_second_binding`, `per_entity_system_binds_loans_before_its_guard_and_body` |
| [Immediate writes and checked arithmetic](rfc.md#écrire-puis-publier) | `arithmetic_check_uses_reaching_values_and_keeps_calls_observable`, `arithmetic_guard_proof_stops_after_a_write`. `Hir::flow_check` consumes the proof table. |
| [Query filters, time and transitive purity](rfc.md#détection-des-changements) | `call_effects_preserve_consumer_requirements_and_witnesses` |
| [Derivation dependencies](rfc.md#réactivité-automatique) | `cycle_checks_distinguish_membership_from_conditional_reads` |
| [Hooks and transitions](rfc.md#une-transition-depuis-un-hook) | `transition_waves_coalesce_noops_and_check_initial_hooks`, `transition_conflicts_follow_known_cascades_from_initial_hooks` |
| [Phase order and cadence groups](rfc.md#phases) | `schedule_contracts_groups_and_respects_transitive_orders`, `adjacent_slots_constrain_unrelated_phases`, `conflict_index_keeps_whole_record_and_matching_field_reads` |

The numeric pass joins reaching ranges for owned locals and recognizes same-value subtraction and ordering guards. It keeps checked arithmetic when the walk reaches its budget, a borrow can invalidate a range, or a call can change the value. Handle provenance keeps static entities, stable bindings and row identities. Assignable handles whose identity can change keep a dynamic check. Transition validation catches mandatory contradictory requests when the active variant or the destinations prove a conflict. The pass follows known hook cascades. Conditional requests and unknown waves retain their checks. Publication effects reached through eligible hooks remain conservative order candidates when the selected wave is unknown.

### Backend handoff

- Query change windows are keyed by `(consumer, QueryId)`. Freeze the window at invocation or batch entry. On success, acknowledge each reached scan even when it was empty or interrupted. Reactions use separate subscriptions keyed by consumer and, for row systems, row identity. Process a new or rejoined row once, preserve pending invalidation while paused, and acknowledge after successful execution.
- An event type uses the sorted event routes to select recipients after states stabilize. Each handler captures its batches at its own slot. It executes rows in a batch in order and publishes once per batch. With no recipient, argument evaluation and checks still execute. Drop pending batches at the end of `Shutdown`.
- Apply the stages in `PUBLICATION_STAGES`. Group equal transitions after discarding the active variant. Check contradictory destinations before running exit hooks. Apply all changed states before enter hooks and retain the machine and hook sequence for the per-publication wave limit. The hook route rank is shared across machines within each stage.
- A cadence uses an integer nanosecond period and a clock. Schedule its first deadline one period after activation. On reactivation, use the clock at tick entry and clear old debt. The first real-time delta starts at activation. Keep simulation debt at the catch-up limit and coalesce real-time expirations. A periodic phase supplies time to all its slots. Compile or configure the three values in `ExecutionDefaults` through the native driver.
- Native conformance includes startup with initial hooks and no ticks, signal and `stop` requests during a tick, successful completion of that tick before `Shutdown`, and fatal errors bypassing normal shutdown. Drive the 10/16 ms ordering and 32→48 ms resume scenarios with the virtual clock. Validate conditional loans, hook waves, event batches and projection subscriptions in the [roadmap conformance matrix](ROADMAP.md#37-conformité-complète).

### Release measurements

The analysis stores flow traces, path IDs, graph edges and schedule members in flat tables. Empty work slots take the declaration-order fast path. Candidate collection deduplicates repeated uses and partitions large buckets by first field. Whole-record accesses still meet every field. Reachability uses topological ranks, indexed visit stamps and a cache capped at 4,096 results. Paths with zero or one field fit inline. Calls propagate facts once across component boundaries and use a worklist only while effects can grow inside a recursive component.

The comparison uses an earlier working phase 3 build and the integrated layout on the same inputs. Rust 1.98.0-nightly (3daae5e42), Intel Core Ultra 9 185H, CPU 8. The driver parses once, warms up twice and times nine runs of `analyze`. RSS is the whole process peak from `wait4`. The table reports median and min–max. Hardware cycles, branch misses and cache misses were unavailable.

| Input | Count | Earlier time | Integrated time | Earlier → integrated RSS |
| --- | ---: | ---: | ---: | ---: |
| `main.ecs` | 5 | 15.62 µs (13.99–19.75) | 6.97 µs (5.89–9.88) | 6,024 → 6,224 KiB |
| Independent systems | 1,000 | 0.273 ms (0.271–0.277) | 0.176 ms (0.173–0.177) | 6,032 → 6,224 KiB |
| Independent systems | 10,000 | 2.87 ms (2.84–2.92) | 2.34 ms (2.32–2.37) | 12,172 → 10,544 KiB |
| Independent systems | 100,000 | 43.79 ms (43.37–44.37) | 32.82 ms (32.47–33.38) | 90,220 → 80,196 KiB |
| Disjoint global fields | 100,000 | 147.46 ms (142.44–198.15) | 121.46 ms (115.18–125.00) | 299,172 → 279,140 KiB |
| Repeated writes in one body | 100,000 | 46.72 ms (43.13–53.27) | 38.53 ms (37.72–41.38) | 107,620 → 94,148 KiB |
| Forward calls | 100,000 | 43.77 ms (41.93–49.23) | 45.14 ms (42.46–46.88) | 137,520 → 123,572 KiB |
| Distinct fields of one record | 1,000 | 4.23 ms (4.19–4.31) | 0.588 ms (0.574–0.593) | — |
| Distinct fields of one record | 10,000 | 369.74 ms (368.00–371.58) | 6.31 ms (6.28–8.69) | — |
| Distinct fields of one record | 100,000 | — | 96.61 ms (91.14–103.11) | — |

The first three synthetic workload types took 25%, 18% and 18% less time at 100,000 entries. The forward-call median increased by 3.1% within overlapping ranges, with a 10% drop in peak RSS. The first-field index cuts a 10,000-writer shared-record workload by about 59×. The measurements include all frontend semantic passes and the combined analysis changes.

To reproduce, use the phase 2 release driver with four additional input modes. For `independent`, generate `system S{i} {}` for each index. For `disjoint`, declare `struct Data(x: i32)`, then emit `mut G{i} = Data { x: 1 }; system S{i} { G{i}.x = 2; }` per index. For `repeated`, declare a mutable record `g` with two `i32` fields, then repeat `g.x = g.y;` in one system. For `fields`, declare one record type with `f{i}: i32 = 0` per index, initialize `mut g = Data {};`, and generate `system S{i} { g.f{i} = 1; }` per index. Use the same CPU, flags, inputs and run counts for both builds.


## Phase 4 — Intégration, conformité exhaustive et budget de performance

### 4.1. Fermer le contrat de la HIR

- [x] Stabilize the typed HIR boundary. Keep resolved component and relation IDs, field paths, initial values, effects, hook routes and residual obligations available to ECS lowering. Preserve one representation per fact. Target layouts, storage choices and machine access proofs belong to the native passes in the [roadmap](ROADMAP.md#architecture-cible).
- [x] Verify the HIR verifier's coverage and linear cost in the size of the representation and its stored relations. Cover IDs, types, blocks, signatures, loans, call contracts, effects, obligations, references and source provenance. Report failures as internal compiler errors.
- [x] Verify that `recs check <file> --emit=hir` prints stable tables, types, access paths, facts, ordering, transitive effects, observed sources and residual checks. Keep the on-demand dump format internal to diagnostics.
- [x] Tester l’API, les erreurs de fichier ou d’arguments, stdout/stderr et les codes de sortie. Vérifier que `check` fonctionne depuis un checkout propre, sans dépendance LLVM, et qu’un programme invalide ne livre aucune HIR exploitable.

**Implementation status.** The library and CLI return verified HIR. The AST borrows its original source bytes. The HIR owns its typed tables, and `--emit=hir` writes the diagnostic view on demand. [Frontend API and checks](CONFORMANCE.md)

### 4.2. Achever la matrice de conformité

Chaque ligne ci-dessous devient un ensemble de cas indépendants. Pour chaque règle statique, tester une acceptation et un refus ciblé lorsque la règle permet les deux. Pour chaque règle dynamique, tester la donnée HIR ou l’obligation produite et enregistrer l’entrée, la trace ou l’erreur native attendue. Les propriétés qui concernent uniquement l’exécution ont un scénario d’acceptation référencé en phase 2 ou 3 de la roadmap. Les optimisations avancées conservent leur validation en phase 4 de la roadmap.

| Famille RFC | Cas à fermer dans la suite de conformité |
| --- | --- |
| Lexique, expressions, corps | UTF-8, commentaires, échappements, interpolation, toutes les priorités, évaluation gauche à droite, courts-circuits, corps et points-virgules, conditions, deux formes de `if let`, boucles et sorties, affectations composées à cible unique. |
| Types et calculs | Contexte des littéraux, suffixes, bornes de chaque taille, division et conversion invalides, flottants et zéros signés, égalité des chaînes, formatage, durées, secondes et conversions, valeur ignorée et `unit`. |
| Portées et fonctions | Noms en avance, masquage et doublons, arité, champs, récursion directe et mutuelle, annotations, retours incomplets, typage des arguments, copies sans alias, réemprunts et fuite interdite. |
| Emprunts | Dernière utilisation sur branches et boucles, sorties par `break`/`continue`/`return`, arguments évalués successivement, champs distincts et emprunt entier, absence, alias prouvé et alias conditionné au monde. |
| Constantes et démarrage | Graphe en désordre, cycle via défaut, calcul invalide, lecture du monde interdite, proposition `Startup`, handles réservés avant initialisation, défauts et formes de champs, héritage et surcharges, indépendance des instances, monde validé avant les hooks. |
| Requêtes et relations | Nommées et locales, exclusions, optionnels, impossibilité, pairage source/données/cible, filtre vers une entité statique, collision de liaisons, paires à données, ajout/remplacement/retrait, cible supprimée, cycles et exclusivité, contraintes évaluées sur l’ordre du lot. |
| Handles et publications | Réservation par `spawn`, visibilité différée, commandes utilisant un handle réservé, invalidation, génération épuisée, suppression répétée, retrait absent, écritures immédiates, publication vide prouvée et absence d’annulation des effets précédents. |
| Événements | Émission et ordre des arguments, lots par type et par publication, lecture successive des écritures, publications par lot, éligibilité figée, consommateurs indépendants, absence de consommateur, créneau dépassé, phase périodique, auto-émission reportée, libération après `Shutdown` et lot de plus de 65 536 événements. |
| États et hooks | État initial, conditions combinées, demande sans effet et regroupement, conflit avant les sorties, changements simultanés de machines, visibilité entre hooks, cascades, limite exacte et personnalisée de vagues, compteur par publication, diagnostics et effets déjà publiés. |
| Détection de changements | Curseur par consommateur et requête, appels via fonction, premier passage, deux parcours dans une fenêtre, parcours vide, interrompu ou ignoré, notification du passage suivant, retrait/réajout et interdiction transitive en dérivation. |
| Dérivations et réactions | Pureté et rétroactions transitives, dépendances de présence/branche/cible, changement d’un champ projeté, résultat inchangé, lecture après écriture via le même alias ou via `&`, `copy`, appartenance et réintégration, regroupement, pause/reprise et ordre explicite avant/après le producteur. |
| Phases et temps | Contraintes transitives et cycliques, cadences imbriquées et groupes coupés, unités et contexte temporel transitif, échéances simultanées, trace 10/16ms à 32ms, pas de phase, temps réel regroupé, rattrapage et dette, pause et reprise à 48ms après activation à 32ms, premier delta réel. |
| Boucle hôte et arrêt | Horloges initiales, période par défaut et configurable, avances monotones, dépassements sans ticks hôtes rejoués, signaux, demandes multiples, zéro tick, arrêt anticipé et fin du tick avant `Shutdown`, erreur fatale. |
| Garanties pour les optimisations | Ordre de parcours libre, ordre à l’intérieur d’un lot, faits de plage invalidés, disjonction d’accès de haut niveau, risques d’alias et d’erreurs, réduction sûre et fusion sur domaines partiellement communs. |

- [x] Vérifier chaque exemple autonome, `main.ecs`, les combinaisons qui traversent plusieurs passes et les diagnostics des cas négatifs. Vérifier codes, plages principales, notes de conflits et aides. Tester qu’un ordre explicite valide et les écritures immédiatement visibles survivent à la HIR.
- [x] Générer des entrées valides et invalides reproductibles, avec chaînes/interpolations imbriquées, graphes profonds, appels mutuellement récursifs et erreurs répétées. Tester la terminaison, l’absence de panique et la validité des positions. Conserver les entrées minimales qui mettent en évidence une régression.
- [x] Relire la matrice contre chaque case de 1.1 à 1.3 de la roadmap. Chaque règle a une preuve de couverture et chaque comportement d’exécution a une donnée HIR ou un contrat de transmission identifié.

**Conformance evidence.** The [frontend matrix and native acceptance scenarios](CONFORMANCE.md) link rule families to tests, source diagnostics, HIR contracts, and the expected backend trace. The native scenarios are tracked in the roadmap.

### 4.3. Mesurer et corriger les coûts réels

- [x] Créer un banc de mesure du frontend en mode release. Générer des entrées déterministes de plusieurs tailles. Séparer chargement, lexer, parser, résolution/typage, constantes, emprunts/effets/graphes et rendu des diagnostics. Mesurer aussi `check` de bout en bout sans dump.
- [x] Inclure `main.ecs` et des jeux de 10³, 10⁴ et 10⁵ déclarations ou instructions selon le scénario. Couvrir beaucoup de noms uniques et répétés, longues chaînes de dépendances, appels récursifs en groupes, blocs branchés, requêtes et accès disjoints, nombreux conflits candidats et source riche en diagnostics.
- [x] Relever temps médian et dispersion, débit en octets et tokens, mémoire maximale, nombre et volume des allocations. Relever aussi taille des tables, nœuds visités, arêtes traitées, candidats de conflit et recalculs de résumés. Distinguer coût par entrée et coût qui dépend du nombre réel de dépendances ou conflits.
- [x] Utiliser les mêmes sources, options Rust, machine et affinité CPU pour chaque comparaison. Construire hors chronométrage, faire un échauffement, répéter les mesures et garder la révision, le générateur et les paramètres. Comparer la première mesure exploitable de chaque lot à la version intégrée.
- [x] Vérifier un parcours linéaire du texte et des structures sur les cas clairsemés à taille croissante. Éviter copies du texte ou de sous-arbres, sommets revisités à vide, produits cartésiens de systèmes indépendants, tables de noms après résolution et allocations par token. Pour les graphes denses, expliquer le coût par rapport à leurs arêtes et aux candidats réellement examinés.
- [x] Profiler les cas coûteux avant d’optimiser. Comparer une modification isolée sur des jeux petits et grands et refaire tourner les cas de conformité. Conserver les compromis mesurés, y compris les effets sur mémoire et temps de compilation du compilateur. Documenter les chiffres observés et toute régression résiduelle expliquée.

**Release evidence.** The [measurement guide](PERFORMANCE.md) records matched runs at all three sizes, allocator and hardware counters, stage metrics, and the end-to-end cost of verification.

### Critères de livraison

- [x] Les quatre phases de ce plan et les critères de sortie de la phase 1 de la roadmap sont vérifiés.
- [x] `cargo fmt --check`, `cargo check --all-targets`, `cargo clippy --all-targets -- -D warnings` et les tests debug et release passent.
- [x] `recs check main.ecs` réussit, les dumps AST et HIR sont stables, et la suite d’erreurs vérifie emplacement et code de sortie.
- [x] Chaque règle de la RFC est traçable depuis sa matrice jusqu’à son test frontend ou son scénario d’exécution, avec les obligations transmises au backend. Aucun écart de contrat n’est masqué par une hypothèse de représentation ou d’ordre.
- [x] Les mesures release sont reproductibles et les surcoûts importants sont corrigés ou expliqués par des résultats chiffrés. Les performances mesurées portent sur le frontend.
