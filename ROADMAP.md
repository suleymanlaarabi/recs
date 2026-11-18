# Roadmap — Compilateur RECS avec LLVM

## Objectif et périmètre

Implémenter entièrement le langage décrit dans [rfc.md](rfc.md), depuis les fichiers `.ecs` jusqu'à un exécutable natif produit avec LLVM, avec un runtime ECS, des diagnostics exploitables et des optimisations qui préservent la sémantique.

The Rust frontend exposes parsing, semantic checks and verified typed HIR. `recs check` has dump modes for the AST and HIR. See the [parser grammar and syntax checks](SYNTAX.md) and the [frontend plan](PLAN.md). Native code generation and execution are pending.

La cible de compilation est Linux x86-64 en compilation anticipée (AOT). Le contrat du langage est fixé dans la RFC ; les quatre phases réalisent sa totalité, y compris contraintes de relations, états, réactivité, chaînes et temps.

Les quatre phases sont séquentielles. Une phase est terminée lorsque ses critères de sortie sont vérifiés ; les cases suivantes constituent le suivi d'implémentation, pas des fonctionnalités déjà présentes.

## Architecture cible

```text
Source .ecs
    → tokens et AST avec positions source
    → HIR : noms résolus, types, emprunts et effets
    → IR ECS : requêtes, relations, commandes, événements, états, réactivité et temps
    → transformations ECS et choix de représentation mémoire
    → low-level IR with typed memory operations, branches and explicit runtime calls
    → LLVM IR vérifiée
    → optimisations LLVM
    → objet natif
    → édition de liens avec le runtime
    → exécutable
```

Le frontend et les analyses ECS sont écrits en Rust. LLVM assure les optimisations de bas niveau et la génération machine ; les preuves de disjonction des requêtes, les publications d'événements et les dépendances ECS restent à la charge de RECS. La génération d'IR et celle des objets suivent les mécanismes documentés dans les tutoriels officiels [LLVM IR](https://llvm.org/docs/tutorial/MyFirstLanguageFrontend/LangImpl03.html) et [code objet](https://llvm.org/docs/tutorial/MyFirstLanguageFrontend/LangImpl08.html).

Organisation du compilateur dans le package existant :

```text
src/
  main.rs                 CLI et codes de sortie
  lib.rs                  API du compilateur pour les tests
  source/                 fichiers, positions et diagnostics
  syntax/                 lexer, parser et AST
  semantic/               résolution, types, emprunts et effets
  ir/                     HIR, IR ECS et IR bas niveau
  passes/                 analyses et transformations
  codegen/                génération LLVM et édition de liens
  runtime/                monde ECS, commandes, états, abonnements, horloges et ordonnanceur
 tests/                   conformité, diagnostics et exécution native
 benches/                 compilation et workloads ECS
```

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

- [x] Construire un gestionnaire de sources et des positions conservées jusqu'à la génération de code.
- [x] Implémenter le lexer, les erreurs lexicales et les littéraux.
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
- [x] Représenter séparément les conflits mémoire, les dépendances de valeurs, les déclencheurs et les contraintes temporelles dans une HIR vérifiable, indépendante de LLVM.

### Critères de sortie

- [x] Toute la syntaxe de la RFC possède des cas valides et invalides couverts par les tests.
- [x] `recs check` accepte les exemples autonomes et rejette les erreurs attendues avec leur position.
- [x] Chaque règle de la RFC est représentée par un cas de conformité ; aucune sémantique supplémentaire n'est inventée par le backend.
- [x] Les effets transitifs, déclencheurs, dépendances réactives et obligations d'emprunt sont inspectables dans une sortie HIR ; les erreurs de cycle, pureté, transition et durée ont des diagnostics dédiés.

## Phase 2 — Produire un premier programme natif avec LLVM

**Résultat attendu :** compiler et exécuter un monde ECS simple de bout en bout, avec une exécution séquentielle de référence.

### 2.1. Intégration LLVM et chaîne native

- [ ] Choisir et verrouiller une version LLVM prise en charge et l'interface Rust correspondante. Vérifier sa compatibilité réelle par un petit programme ; ne pas supposer qu'un binding prend en charge la version locale.
- [ ] Isoler l'intégration LLVM dans `codegen` ; encapsuler la propriété des contextes, modules et builders ainsi que les appels non sûrs.
- [ ] Define the target, `DataLayout` and calling convention. Compute sizes, alignments, field offsets and strides during lowering for the chosen layout. Keep the compiler's layout tables out of the executable's operation paths.
- [ ] Abaisser la HIR et l'IR ECS vers des blocs explicites, puis générer l'IR LLVM.
- [ ] Générer opérations arithmétiques, branches, boucles, appels, retours, accès aux champs et vérifications requises par le langage.
- [ ] Vérifier les modules LLVM avant et après les transformations, et remonter les erreurs comme défauts du compilateur.
- [ ] Émettre `.ll`, `.o` et exécutable ; lancer le linker avec des arguments structurés et transmettre ses diagnostics.
- [ ] Define an explicit ABI between generated code and Rust runtime services with guaranteed memory layouts. Pass typed operands, bound columns or explicit byte counts and alignments to helpers. Keep helpers independent of a component registry and bind type-specific operations before lowering to LLVM.
- [ ] Link runtime services by program need. Use whole-program effects to omit unused subsystem code, startup work and state. Check the linked binary and startup of a minimal program as features are added.

### 2.2. Runtime ECS minimal

- [ ] Store components in contiguous typed archetype columns and encode tags as presence without per-row payload. Emit descriptors for known table layouts. Keep runtime descriptors focused on actual table membership and column storage.
- [ ] Gérer les entités par index et génération, avec une règle explicite pour l'épuisement ou le débordement des générations.
- [ ] Lower prepared defaults, prefabs and initial values to native data and typed initialization. Reserve all static handles before materializing those values. Preserve independent owned values and validate the initial world before hooks.
- [ ] Implémenter variables globales, structures valeurs, constantes et chaînes avec les règles de la phase 1 ; générer interpolation et libération des chaînes sans fuite.
- [ ] Compile named and local query plans. Bind columns, exclusions and optional presence for new tables once, update the matched table lists, and generate contiguous loops over bound columns. Reuse the compiled matches for known tables.
- [ ] Implement `entity[Component]`, assignment, `&`, `&mut`, value and reference parameters, and `copy`. Generate direct typed field access and value handling. Preserve independent copies, immediate writes and borrow lifetimes. Check liveness, presence and aliasing only where those facts remain dynamic.
- [ ] Exécuter les systèmes et fonctions dans un ordre séquentiel valide ; respecter les premières contraintes de phases et d'ordre.
- [ ] Implémenter initialisation, boucle hôte sans attente active, départs ciblés à `16ms` configurables, avance monotone de simulation, `stop` et signaux demandant un arrêt après le tick ; exécuter `Shutdown` une fois et libérer le monde. Une erreur fatale ne passe pas par `Shutdown`.
- [ ] Prévoir dès cette ABI l'avance explicite de simulation et l'injection d'une horloge réelle de test, sans exposer de lecture temporelle implicite dans les calculs.
- [ ] Exécuter un premier état avec condition, transition et hooks, une dérivation scalaire et une réaction, ainsi qu'un système périodique à pas fixe ; garder le suivi simple et séquentiel avant la couverture complète de phase 3.

### 2.3. Outils et oracle de conformité

- [ ] Ajouter `recs build`, `recs run`, `--emit=llvm-ir`, `--emit=obj`, `--tick-period D` et `--ticks N` ; transmettre ces deux dernières options aux exécutables. Le mode fini avance les deux horloges virtuelles sans attente ; couvrir zéro tick et arrêt anticipé.
- [ ] Fournir un mode de test qui extrait l'état du monde par identifiants stables, sans dépendre de l'ordre physique des lignes.
- [ ] Construire un interpréteur séquentiel minimal de l'IR ECS pour les tests ; l'étendre avec chaque fonctionnalité de la phase 3.
- [ ] Comparer les états produits par l'interpréteur et les exécutables natifs, indépendamment de leur disposition mémoire.
- [ ] Measure dense scans, point access and assignment from the first native runtime. Compare with direct native Rust using the same layout, data, checks and observable effects. Inspect release LLVM IR and machine code, including helpers. Confirm typed stores, no runtime lookup of type properties, and no invariant resolution or traversal allocation in the row loop. Compare proved and dynamic paths to confirm required checks survive.
- [ ] Ajouter une horloge virtuelle et des traces de transitions, réactions et échéances à l'oracle ; les tests temporels ne doivent pas dépendre de délais d'attente réels.
- [ ] Couvrir les erreurs d'exécution et l'indisponibilité de LLVM ou du linker par des diagnostics et codes de sortie définis.

### Critères de sortie

- [ ] Un programme autonome avec composants, prefab, entités, requête, fonction et systèmes devient un exécutable natif.
- [ ] Pour les programmes de test insensibles à l’ordre de parcours, un nombre fixé de ticks et des avances temporelles identiques donnent le même état que l’oracle. Un exemple minimal démontre aussi état, dérivation, réaction et échéance native.
- [ ] Les accès absents et les handles invalides respectent le contrat défini.
- [ ] Native initialization, access and assignment pass the generated-code checks in phase 2.3. Their execution requires no component registration or type registry.
- [ ] L'IR LLVM passe le vérificateur et les exécutables fonctionnent en modes non optimisé et optimisé.
- [ ] La chaîne est reproductible depuis un environnement propre avec les versions requises documentées.

## Phase 3 — Couvrir toute la sémantique ECS de la RFC

**Résultat attendu :** exécuter entièrement le langage, avec un comportement correct avant les optimisations ECS avancées.

### 3.1. Mutations structurelles et relations

- [ ] Lower `spawn`, `add`, `remove` and `despawn` to deferred operations with their compiled payload layouts and value operations. Preserve command order across different command types. Bind the required copy, move, drop and notification work and omit unused paths. Resolve presence at publication where earlier commands can change it, including the in-place replacement and absent removal cases.
- [ ] Réserver les handles de `spawn` et appliquer la visibilité des entités définie par la RFC.
- [ ] Compile known source and destination layouts into migration plans. For a runtime composition, bind the table's columns and query matches at creation and bind each remaining transition plan at first use. Reuse plans for repeated migrations, including last-row moves and location repair. Select cleanup for `despawn` from the actual table and the affected relation indexes. Avoid per-command heap allocation for fixed-size payloads when the command buffer already has capacity.
- [ ] Garantir qu'aucun emprunt actif ne traverse une publication qui déplace ses données.
- [ ] Implémenter relations simples et relations avec données, index des sources et des cibles, et requêtes sur les paires. Garder l’identité des cibles hors des signatures de table. Abaisser les accès et commandes de paire, puis vérifier valeurs par défaut, emprunts, notifications et cibles créées ou supprimées dans le même lot.
- [ ] Bind the deletion, multiplicity, `exclusive` and `acyclic` paths to the relation declaration. Validate dynamic targets and required graph constraints against the preceding commands, including cycles introduced within a batch.

### 3.2. Ordonnancement et sûreté des accès

- [ ] Construire l’IR ECS complète et le graphe des systèmes, phases, consommateurs et points de publication. Spécialiser les points selon les effets possibles et franchir les publications vides par un test local, omis quand la compilation prouve ce cas.
- [ ] Analyser les conflits transitifs sur champs, composants, globals, relations et mutations structurelles.
- [ ] Distinguer un conflit à sérialiser d'une ambiguïté observable exigeant une contrainte utilisateur ; ne pas inventer silencieusement cet ordre.
- [ ] Traiter conservativement les accès par entité dynamique, y compris au sein d'une même boucle.
- [ ] Vérifier les conflits d’alias à identité dynamique avant le second emprunt. Générer les accès prouvés compatibles sans contrôle d’alias.
- [ ] Produire des diagnostics avec les deux sources, la donnée, les effets transitifs et les ordres possibles avec leurs conséquences ; reconnaître les ordres transitifs existants et montrer les chemins de cycle ou les contraintes coupant un groupe de cadence. Garder ces explications hors du chemin d’exécution normal.

### 3.3. Événements et changements

- [ ] Générer les listes de destinataires et les tampons typés d’événements. Partager chaque lot par référence entre consommateurs. Pour un événement sans consommateur, conserver les effets et erreurs de ses arguments et éliminer le tampon.
- [ ] Appliquer les commandes structurelles puis les transitions/hooks avant publication des événements du producteur ; figer l'éligibilité des consommateurs pour chaque lot, conformément à la RFC.
- [ ] Gérer plusieurs producteurs et consommateurs, l'ordre des lots, les événements sans consommateur et leur libération après les dernières lectures. Conserver les lots par consommateur jusqu'au prochain créneau de sa phase, sans changer leur éligibilité ; libérer les attentes restantes après `Shutdown`.
- [ ] Capturer les lots à l’entrée du handler, exécuter chaque événement dans l’ordre avec écritures immédiatement visibles, puis publier une fois par lot ; reporter tout lot reçu après la capture. Traiter tous les événements capturés sans plafond global d’invocations.
- [ ] Respecter les conflits entre événements visant une même entité ; ne pas paralléliser ces écritures par simple découpage du tampon.
- [ ] Suivre uniquement les données observées. Figer la fenêtre `changed` à l’entrée du corps ou du lot et garder un curseur par consommateur et requête. Au succès, avancer les requêtes parcourues jusqu’à cette borne, en laissant les écritures de la publication courante pour le passage suivant.
- [ ] Indexer au plus la dernière version publiée par ligne vivante et composant suivi. Tester le résultat vide, les fenêtres rares et denses, les migrations, la suppression et la réutilisation d’un index d’entité. Vérifier qu’un consommateur suspendu conserve les changements sans retenir les écritures intermédiaires.
- [ ] Inclure mutations via fonctions, accès directs, relations, ajouts et publications dans ce suivi. Rendre les écritures immédiatement lisibles dans le corps courant, sans déclencher de réaction avant publication ; conserver la composition des requêtes jusqu'à celle-ci.

### 3.4. États et transitions

- [ ] Implémenter plusieurs machines globales indépendantes, leurs états initiaux et les conditions composées d'activation.
- [ ] Compile ordered exit and entry hook routes per machine and variant. Dispatch only the routes required by each publication wave. Preserve exit/commit/enter order, per-hook command publication and intermediate observations.
- [ ] Regrouper les demandes identiques et diagnostiquer les destinations contradictoires d’une même vague, même entre hooks ordonnés ; respecter les publications de producteurs distincts explicitement ordonnés.
- [ ] Regrouper les demandes de tous les hooks dans la vague suivante ; vérifier ses contradictions avant les sorties, exécuter toutes les sorties puis tous les changements d’état puis toutes les entrées. Appliquer les commandes à la fin de chaque hook, différer notifications et éligibilité des événements jusqu’aux états finaux ; couvrir aussi les hooks initiaux et la limite de 1 024 vagues par publication, configurable par `--max-transition-waves N`.
- [ ] Indexer les conditions par machine d’état. Réévaluer les conditions affectées, actualiser les réactions et échéanciers concernés et préserver les lots d’événements déjà acceptés.

### 3.5. Dérivations et réactivité pour la présentation

- [ ] Construire le graphe de valeurs et les caches de résultats dérivés ; invalider dès l'écriture et recalculer avant lecture, y compris dans le même corps. Comparer le résultat final au dernier résultat publié pour notifier, sans propager les résultats intermédiaires.
- [ ] Générer les composants calculés de `derive ... for (...)`, leurs champs inférés et leurs filtres. Les alias et paramètres en lecture désignent la projection et relisent son cache à jour. Générer au besoin un réemprunt temporaire en lecture des sources actives. Refuser les mutations explicites et les projections relationnelles à plusieurs lignes par entité.
- [ ] Matérialiser/retirer les projections aux publications selon leurs entrées ; gérer les dépendances entre projections jusqu'à stabilisation sans exposer de résultat partiel.
- [ ] Implémenter les systèmes par entité avec première exécution par correspondance, suivi `changed` par champ/ligne et réinitialisation après sortie puis retour dans la requête ; publier leurs commandes à la fin du lot.
- [ ] Générer les comparaisons prévues par type et arrêter la propagation si le résultat est identique ; distinguer cela des notifications d'écriture des sources.
- [ ] Implémenter `when changed` sur une ou plusieurs sources, la première exécution, le regroupement et l'acquittement des notifications après succès. Respecter phases, cadences et créneaux d'ordre ; conserver les invalidations dont le créneau est passé, y compris à l'initialisation.
- [ ] Compiler les rangs par tri topologique, avec départage par déclaration. Utiliser un ensemble de travaux prêts indexé par rang pour sauter les créneaux vides. Vérifier les activations en cours de passage, le report après un créneau passé et l’exécution unique par passage ou échéance.
- [ ] Conserver l’invalidation pendant un état inactif, puis actualiser avec les valeurs courantes à la réactivation ; intégrer la prochaine échéance si la réaction est temporisée.
- [ ] Compiler les dépendances fixes par type de projection et par champ. Utiliser des versions partagées pour les sources globales fixes. Instrumenter uniquement les choix dynamiques, dédupliquer leurs lectures et remplacer leurs liens obsolètes. Réutiliser les capacités des tampons.
- [ ] Observer les correspondances de requêtes et les relations, avec invalidation correcte sur ajout/retrait/destruction ; un suivi conservateur reste acceptable avant optimisation.
- [ ] Détacher les abonnements obsolètes et libérer les caches/chaînes lors des changements de branche, de cible et de la destruction du monde.
- [ ] Détecter les cycles dynamiques avant leur activation ; contrôler les rétroactions de réactions sans exécution spéculative de leurs effets.
- [ ] Fournir les exemples score/titre, sélection d’entité et inventaire à projections par entité ; vérifier qu’une modification ne réveille que les lignes concernées, sans ajouter de framework UI au compilateur.

- [ ] Stabiliser les dérivations invalidées observées, même si leur réaction est temporairement inactive ; différer les valeurs sans abonné jusqu’à leur lecture sans différer la présence des projections. Vérifier les notifications en attente et les comparaisons au dernier résultat publié.

### 3.6. Horloges et systèmes périodiques

- [ ] Implémenter les accumulateurs de simulation, les échéances en durées entières, `duration.seconds()` et le contexte `time.delta`/`time.elapsed` transmis aux fonctions ; comparer une intégration physique en `f32` à son résultat attendu.
- [ ] Exécuter les phases dans leur ordre, puis leurs échéances chronologiquement par horloge ; les phases suivantes voient le dernier état publié même si une dette reste dans une phase précédente.
- [ ] Répéter tout le graphe d'une phase périodique par pas avec un contexte temporel commun, places fixes et publications terminées entre pas ; refuser `every` sur ses systèmes et sur les systèmes de cycle de vie.
- [ ] Contracter les systèmes périodiques en un groupe par horloge dans chaque phase ordinaire. Indexer les échéances par date et départager les dates égales par le rang interne compilé. Appliquer les contraintes externes au groupe entier, diagnostiquer tout entrelacement impossible et reporter les échéances bloquées par le plafond de rattrapage.
- [ ] Implémenter l'horloge monotone réelle, le regroupement des échéances manquées, le delta réel et la cadence sans dérive cumulative.
- [ ] Indexer les cadences par machine d’état. Après stabilisation des hooks, mettre à jour les cadences concernées par une modification d’état final. Effacer la dette à la désactivation et repartir de l’heure figée au début du tick (zéro avant le premier tick) à la réactivation, y compris pendant un rattrapage.
- [ ] Combiner cadence et sources `changed` : consommer l'échéance sans invocation si aucune invalidation n'est en attente, sans perdre une modification pendant l'inactivité.
- [ ] Exposer la configuration du rattrapage et les diagnostics de retard ; tester débordements, avancements nuls et grands sauts sans utiliser l'horloge murale dans les tests.

### 3.7. Conformité complète

The [native acceptance scenarios](CONFORMANCE.md#native-acceptance-scenarios) give inputs and expected results for the HIR handoff.

- [ ] Exécuter `main.ecs` de bout en bout et vérifier que le joueur passe de 100 à 90 points de vie après un tick.
- [ ] Étendre l'oracle à toutes les constructions, avec états attendus et traces des publications observables.
- [ ] Tester les handles et cibles de relations déclarés plus bas, les valeurs de prefab indépendantes et la lecture du monde complet dans les hooks initiaux et `Startup`. Couvrir les relations initiales invalides et vérifier l’arrêt avant les hooks en cas d’erreur d’initialisation.
- [ ] Tester arrêt depuis `Startup`, système, handler, hook et `Shutdown`, demandes multiples, signaux et fin des phases restantes ; vérifier les horloges du premier tick, dépassements hôtes et mode virtuel avec zéro ou plusieurs ticks.
- [ ] Tester mutations pendant les itérations, création/suppression répétée, handles périmés, relations multiples et consommateurs indépendants.
- [ ] Tester les compteurs et curseurs à leur limite, les lots vides et les chaînes d'événements.
- [ ] Tester deux parcours `changed` dans la même invocation, via une fonction et au sein d’un lot. Couvrir requête ignorée, parcours vide, `break`, écritures visibles au second parcours et acquittement qui laisse les écritures du lot au prochain passage.
- [ ] Couvrir le parcours menu → partie → pause → reprise, les hooks initiaux, transitions vers soi-même, contradictions et cascades ; vérifier l'absence de rejeu des événements reçus hors état actif.
- [ ] Tester résultats dérivés inchangés, NaN/zéros signés, chaînes égales, changements de branche/cible, composants facultatifs, suppressions, appartenance de requête et abonnés multiples.
- [ ] Vérifier l'UI après modifications regroupées, pendant une pause et après reprise ; compter les invocations pour détecter recalculs inutiles et notifications perdues.
- [ ] Comparer physique à pas fixe, dette de rattrapage, sauvegarde réelle regroupée et réactions temporisées avec une horloge virtuelle ; couvrir échéances simultanées et débordements.
- [ ] Vérifier la trace accélération/intégration à 16ms puis à 32ms, suivie d’un unique rendu ; couvrir phases périodiques, cadences indépendantes, dette et diagnostics de cadences imbriquées.
- [ ] Vérifier les copies indépendantes, la reprise du même composant après dernière utilisation, les branches et sorties de boucle, les réemprunts d’appel et les champs distincts. Couvrir un conflit statique, un conflit dynamique et un `if let` sur une donnée absente.
- [ ] Vérifier les requêtes de dégâts avec sources/cibles distinctes et plusieurs paires, dont plusieurs sources visant la même victime.
- [ ] Tester ajout tardif de `Text`, retrait/réajout d'entrées, destruction et réutilisation d'index, changements de champ dérivé, pause et retour d’une ligne ; contrôler les compteurs d’invocation par entité.
- [ ] Tester une projection relue via le même alias après écriture, via un paramètre en lecture et après retour à la valeur initiale. Vérifier que `copy` conserve son résultat et que seule la valeur finale peut notifier les abonnés à la publication.
- [ ] Vérifier les lectures dérivées avant/après un producteur ordonné sur deux ticks ; aucun déplacement implicite du producteur.
- [ ] Tester événements vers une phase ultérieure, déjà passée ou périodique sans pas ; créneau dépassé, ordre des lots, état modifié après acceptation, lecture du monde courant et libération finale après `Shutdown`.
- [ ] Tester deux impacts dans un lot, suppression différée, lots distincts avec publication intermédiaire, capture des lots et auto-émission reportée ; vérifier aussi un lot de plus de 65 536 événements sans arrêt lié à son volume.
- [ ] Tester une réaction invalidée avant/après sa place, plusieurs invalidations regroupées, chaîne producteur → UI → rendu et nouvelle échéance ; vérifier l’absence de rejeu et de notification perdue.
- [ ] Tester transitions depuis sorties/entrées et hooks initiaux, conflits entre hooks ordonnés, plusieurs machines dans une vague, visibilité des créations entre hooks et éligibilité des événements selon les états finaux.
- [ ] Vérifier la trace `10/16ms` à `32ms`, puis l’UI et la capture des lots ; tester contraintes internes simultanées, groupe coupé refusé, horloges distinctes, réactivation et plafond de rattrapage.
- [ ] Tester pause puis reprise dans deux publications du même tick, avant ou après le créneau, et retour à l’état initial dans une seule publication. Vérifier le redépart à `48ms` pour une cadence de `16ms` réactivée à `32ms`, même depuis un pas en retard. Couvrir aussi le premier delta après reprise en `real_time`.
- [ ] Tester la limite exacte de vagues, la vague excédentaire arrêtée avant ses sorties, sa configuration, les demandes sans effet et la remise à zéro par publication, y compris au démarrage/arrêt. Vérifier qu’un grand nombre de hooks dans une vague ou de lignes réactives ne consomme pas cette limite.
- [ ] Comparer les états et les traces sous le même temps virtuel. Comparer exactement les résultats et les ordres garantis. Pour les petits cas sensibles à l’ordre de parcours, comparer chaque résultat et sa trace à une permutation autorisée par l’oracle. Vérifier notamment la fidélité de l’ordre à l’intérieur de chaque lot et l’absence de doublons ou de pertes.
- [ ] Fuzzer le frontend et générer de petits programmes ECS pour comparer interpréteur et code natif.
- [ ] Exécuter les vérifications mémoire adaptées au runtime et à ses frontières non sûres.

### Critères de sortie

- [ ] Chaque fonctionnalité de la RFC possède au moins un programme natif de conformité et ses principaux cas limites.
- [ ] Les programmes invalides sont rejetés ; les obligations dynamiques donnent une erreur définie plutôt qu'un comportement mémoire indéfini.
- [ ] L'oracle, le natif non optimisé et le natif optimisé respectent le même contrat observable.
- [ ] Les systèmes ordinaires s’exécutent une fois par tick. Systèmes conditionnels, réactions, hooks, consommateurs et cadences respectent leurs déclencheurs, publications et phases. L’oracle valide les traces temporelles et réactives selon les ordres garantis par la RFC.
- [ ] Le compilateur implémente tout le langage de la RFC, même lorsque son exécution reste séquentielle.
- [ ] Inspect and measure structural operations and hook routing in release builds. Cover known and dynamic compositions, first use and repeated transitions, payloads with and without cleanup, empty and active hook routes, and observed and unobserved writes. Confirm the steady path reuses bound plans and the generated operations retain the oracle's publication order and errors.
- [ ] Mesurer les publications à vide et `changed` rare dès l’exécution séquentielle. Dans une phase avec une seule réaction prête parmi des milliers, compter les créneaux visités. Compter aussi les candidats `changed` parcourus, indépendamment du temps de tick.

## Phase 4 — Optimiser, paralléliser et livrer le compilateur complet

**Résultat attendu :** réaliser les optimisations annoncées par la RFC, prouver leur correction et mesurer leur intérêt sur des workloads représentatifs.

### 4.1. Optimisations ECS et représentation mémoire

- [ ] Use the typed baseline from phases 2 and 3. Specialize queries, functions and migration kernels further when proved filters, columns, effects or compositions remove work. Share typed kernels with bound parameters where variants offer little benefit.
- [ ] Supprimer code, composants, champs, événements et suivi `changed` inutilisés lorsque leur absence ne change aucun effet observable.
- [ ] Implémenter les représentations AoS, SoA et hybrides avec une ABI interne cohérente ; choisir la représentation à partir des accès et d'un modèle de coût mesurable.
- [ ] Fusionner les boucles compatibles en préservant leurs domaines complets, dépendances, commandes, événements et observations `changed`.
- [ ] Supprimer certains délais structurels uniquement lorsque la validité des itérations et les observations restent identiques.
- [ ] Borner la spécialisation et la fusion pour éviter l'explosion du temps de compilation et de la taille du binaire.
- [ ] Indexer les abonnements par donnée observée et utiliser des files dédupliquées ; affiner l’invalidation par champ, présence, relation et critères de requête sans balayage global par tick. Stocker les projections par colonnes et les lignes réactives dans des ensembles compacts, sans table de noms ou allocation par notification.
- [ ] Spécialiser les lectures des projections quand la validité du cache est prouvée et compter les recalculs sur des lectures répétées avant et après une écriture. Inspecter le code généré pour vérifier l’absence de contrôle d’alias sur les accès prouvés compatibles.
- [ ] Éliminer les dérivations inutilisées, limiter allocations et copies de chaînes, et mesurer l'intérêt d'une évaluation différée tout en conservant les diagnostics et observations requis.
- [ ] Maintenir une agrégation à partir des changements quand la transformation préserve ses résultats et erreurs, notamment lors des ajouts, retraits et débordements. Mesurer le coût de maintenance et le parcours complet.
- [ ] Séparer les domaines d'états mutuellement exclusifs si leur disjonction est prouvée ; aucune fusion ne traverse une transition, une échéance ou une observation réactive incompatible.

### 4.2. Parallélisme et réductions

- [ ] Ajouter un pool de workers et exécuter les nœuds indépendants du graphe sans franchir les barrières de publication.
- [ ] Prouver la disjonction des filtres et des domaines d'entités avant d'autoriser des écritures parallèles.
- [ ] Autoriser le parallélisme par champ seulement si le stockage, les largeurs des accès machine et les opérations générées n'accèdent pas aux mêmes octets.
- [ ] Découper les grands lots en tranches contiguës. Mesurer le seuil à partir duquel l’envoi aux workers est rentable et le coût des écritures sur des lignes de cache voisines.
- [ ] Utiliser des tampons de commandes et d'événements par worker avec une fusion qui respecte l'ordre observable retenu.
- [ ] Reconnaître les réductions associatives autorisées et générer leurs accumulations locales puis leur combinaison.
- [ ] Refuser les réassociations flottantes ou les transformations de débordement qui violent les règles numériques du langage.
- [ ] Tester avec plusieurs nombres de workers, des ordonnancements variés et des collisions de cibles.
- [ ] Paralléliser les dérivations et réactions indépendantes sans double calcul, réveil perdu ou acquittement prématuré ; protéger les abonnements et respecter les barrières d'états et de temps.

### 4.3. Optimisations LLVM et observabilité

- [ ] Configurer les pipelines de passes LLVM selon les niveaux d'optimisation du compilateur.
- [ ] Exposer des boucles vectorisables avec des accès réguliers et traiter correctement les queues de boucles.
- [ ] Prouver et éliminer les contrôles redondants, par exemple le risque de passer sous zéro dans `hp.value -= min(hp.value, hit.damage)`. Vérifier dans l’IR ou le code machine les accès directs, les contrôles déplacés hors boucle et les cas dynamiques qui les conservent.
- [ ] N'émettre les attributs d'alias, d'alignement et arithmétiques que lorsque leurs préconditions sont prouvées ; une annotation incorrecte peut invalider le programme. Voir le [manuel LLVM IR](https://llvm.org/docs/LangRef.html).
- [ ] Rapporter les décisions de spécialisation, fusion, vectorisation, parallélisation et leurs motifs de refus.
- [ ] Générer les informations de débogage reliant fonctions et instructions natives aux sources ECS.
- [ ] Afficher les graphes et IR de diagnostic sans rendre leur format interne partie de l'API du langage.
- [ ] Expliquer pourquoi un système s'est réveillé ou reste suspendu : source invalidée, chemin dérivé, état courant, échéance, dette temporelle ou contrainte d'ordre. Tracer les transitions dépassant leur limite de vagues, avec activation explicite des traces détaillées.

### 4.4. Validation des performances et livraison

- [ ] Mesurer séparément parsing, analyse, transformations ECS, génération LLVM, passes et édition de liens.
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
- [ ] Mesurer surcharge temporelle, dette, coût des échéanciers et sauvegardes regroupées ; distinguer exactitude du temps simulé et latence réelle de l'hôte.
- [ ] Ajouter une CI pour la conformité, les diagnostics, le backend LLVM, les tests natifs et les vérifications mémoire prises en charge.
- [ ] Livrer CLI, aide, exemples autonomes, instructions d'installation, versions compatibles et procédure de construction depuis zéro.
- [ ] Tenir une matrice reliant chaque garantie de la RFC à son implémentation, ses tests et, pour les optimisations, ses mesures.

### Critères de sortie

- [ ] Toutes les fonctionnalités et familles d'optimisation annoncées sont implémentées avec un repli correct lorsque leurs préconditions ne sont pas réunies.
- [ ] La suite de conformité passe en séquentiel et en parallèle avec et sans optimisations. Elle utilise les mêmes horloges injectées et vérifie les traces d’états, de réactivité et de temps selon les ordres garantis.
- [ ] Des exemples contrôlés démontrent effectivement spécialisation, choix de stockage, fusion, SIMD, réductions et exécution concurrente.
- [ ] Les performances sont documentées à partir de mesures reproductibles ; aucune promesse de gain universel n'est requise.
- [ ] Un utilisateur peut installer la chaîne, compiler les exemples et diagnostiquer ses erreurs sans modifier le compilateur.

## Définition finale de « terminé »

Les quatre phases sont achevées lorsque la matrice de conformité couvre toute la RFC, que les programmes valides deviennent des exécutables LLVM corrects, que les programmes invalides obtiennent des diagnostics définis et que les optimisations préservent le contrat du langage. Aucune fonctionnalité décrite dans la RFC ne peut être reportée pour déclarer le compilateur terminé.
