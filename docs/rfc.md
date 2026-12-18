# RFC 0001 — Langage ECS

RECS is an ECS language compiled ahead of time to native code. This RFC defines its language and execution guarantees. The [roadmap](ROADMAP.md) describes its implementation.

Le compilateur prépare les accès mémoire, les dépendances et l’ordre des systèmes. Le programmeur décrit le comportement du monde avec des requêtes et des accès ordinaires.

## Premier programme

```ecs
struct Health(value: u32)
event Hit(target: entity, damage: u32)

player {
    Health: {100}
}

system Attack {
    emit Hit(player, 10);
}

on Hit(hit) as ApplyHit after Attack {
    if let hp = hit.target[Health] {
        hp.value -= min(hp.value, hit.damage);
        print("hp: {hp.value}");
    }
}
```

The first tick of this program leaves the player with 90 health. [main.ecs](main.ecs) demonstrates the same handler with periodic event producers. Each example below is an independent fragment.

## Types et expressions

| Type | Règle |
| --- | --- |
| `bool` | `true`, `false` ; conditions strictement booléennes. |
| `i8`…`i64`, `u8`…`u64` | Entiers signés ou non, avec vérification du débordement et de la division. |
| `f32`, `f64` | IEEE 754, arrondi au plus proche pair ; NaN et infinis conservés, sans réassociation implicite. |
| `string` | Texte UTF-8 possédé ; interpolation `"Score: {score}"`. |
| `duration` | Nanosecondes non signées sur 64 bits ; calculs vérifiés. |
| `entity` | Handle opaque, composé d'un index et d'une génération. |

- Littéraux sans contexte : entier `i32`, décimal `f64`. Un contexte typé fixe leur type ; les suffixes comme `0u32` le rendent explicite.
- Aucun changement implicite entre types numériques différents ; `value as Type` convertit avec contrôle de plage. Flottant vers entier : troncature vers zéro, NaN et infinis refusés.
- Priorités décroissantes : accès/appel, unaires `!`/`-`/`&`/`&mut`, conversion `as`, `*`/`/`/`%`, `+`/`-`, comparaisons, égalité, `&&`, `||`. Les opérateurs binaires d'un niveau s'associent à gauche ; `&&` et `||` court-circuitent.
- Arguments et opérandes évalués de gauche à droite. Les chaînes sont comparées par contenu ; l'interpolation utilise le format décimal canonique indépendant de la langue de l'hôte.
- Déclarations globales visibles dans tout le fichier ; noms uniques par portée. `let` est immuable, `mut` autorise l'affectation ; un emprunt de composant déduit sa mutabilité des accès.
- `sin(x)`, `cos(x)` and `atan2(y, x)` accept matching `f32` or `f64` operands
  and retain their type. Angles use radians. The two-argument arctangent
  returns the signed angle from +X in [−π, π]. Constant evaluation and
  native math libraries may differ in the last bits.
- `min` et `max` acceptent deux nombres du même type ; `sqrt` conserve le type flottant de son argument.
- Fonctions récursives : retour annoté par `-> Type`. Les autres retours sont inférés ; sans valeur retournée, le résultat est `unit`.
- Paramètre `T` : valeur indépendante ; `&T` : emprunt en lecture ; `&mut T` : emprunt exclusif en écriture. Aucun emprunt ne peut être retourné ou stocké au-delà de l’appel.
- Les requêtes et `entity[Component]` donnent des alias sans copie. `copy(alias)` produit une valeur indépendante. Passer un alias à un paramètre `T` exige cette copie explicite.

## Corps et contrôle du flot

```ecs
fn capped_damage(hp: u32, damage: u32) -> u32 {
    if hp == 0 { return 0; }
    return min(hp, damage);
}

system Inspect {
    mut remaining = 3;
    while remaining > 0 {
        remaining -= 1;
        if remaining == 1 { continue; }
        if remaining == 0 { break; }
    }
    if let hp = player[Health] {
        hp.value -= capped_damage(hp.value, 10);
    } else {
        // Composant absent ou entité supprimée.
    }
}
```

| Construction | Contrat |
| --- | --- |
| `{ instructions }` | Bloc avec portée locale ; accolades obligatoires. |
| `let nom[: Type] = expression;` | Valeur immuable ; `mut` remplace `let` pour une valeur modifiable. |
| `cible = expression;` | Affectation ; `+=`, `-=`, `*=`, `/=`, `%=` évaluent la cible et lisent son ancienne valeur une seule fois, avant le membre droit. |
| `expression;` | Appel ou expression dont le résultat est ignoré. |
| `if condition { ... } else if condition { ... } else { ... }` | Une seule branche ; parties `else` facultatives. |
| `if let name = access { ... }` | Optional component, pair, or query binding. The alias is scoped to the success block. An `else` branch is optional. |
| `if let a, b = e[A, B] { ... }` | Bind several components of one entity when all are present. |
| `while condition { ... }` | Condition booléenne réévaluée avant chaque tour. |
| `for liaisons in Requête { ... }` | Parcours ECS ; forme locale `for liaisons typées { ... }`. |
| `break;` / `continue;` | Quitter la boucle la plus proche / passer à son prochain tour ; erreur hors boucle. |
| `return expression;` / `return;` | Quitter une fonction avec une valeur / `unit` ; erreur hors fonction. |

- Les conditions `if` et `while` exigent un `bool`. Les blocs ne produisent pas de valeur ; toutes les sorties d'une fonction retournent le même type et aucun chemin ne peut omettre son retour de valeur.
- Les liaisons locales sont visibles après leur déclaration, dans leur bloc et ses sous-blocs. Redéclarer dans la même portée est interdit ; une portée imbriquée peut masquer un nom extérieur.
- `break`, `continue` et `return` libèrent les emprunts quittés ; ils ne publient pas les commandes. La publication reste à la fin du système ou du lot.
- Les instructions simples finissent par `;` ; aucun `;` après un bloc de contrôle. `emit`, `transition`, `despawn` et `stop` sont aussi des instructions, décrites plus bas.
- Identifiants : lettres ASCII ou `_`, puis lettres, chiffres ou `_` ; mots-clés réservés. Commentaires `//` jusqu'à la fin de ligne et `/* ... */` sans imbrication.
- Chaînes entre guillemets doubles ; échappements `\\`, `\"`, `\n`, `\r`, `\t`, `\{`, `\}`. Une interpolation `{expression}` utilise les mêmes expressions typées que le reste du langage ; booléens, nombres, durées et chaînes sont formatables, les autres types sont refusés.

### Lexical and syntactic details

- Decimal numerals start with a digit. A decimal point must be followed by a digit. An exponent uses `e` or `E`, an optional sign, and at least one digit.
- Integer type suffixes attach to whole numerals. Float and duration suffixes attach to whole or decimal numerals. Durations must represent an exact number of nanoseconds.
- Comma-separated lists allow a final comma. World entries are adjacent without commas.
- In a block header, a bare `{` starts the body. Parenthesize a record initializer used directly in the header, as in `if value == (Position {0, 0}) { ... }`.

### Standard output

```ecs
system ShowScore in Startup {
    let score = 42;
    print("Score ");
    println(score);
    println("Double score = {score * 2}");
}
```

- `print(value)` writes one value to standard output. `println(value)` also writes one LF byte. Both return `unit` and flush standard output before returning. Use `println("")` for an empty line.
- The names are reserved for global declarations. The argument follows the same type and formatting rules as interpolation. Strings are written as UTF-8 bytes. A present component field can be read directly.
- The argument is evaluated once before the call writes any bytes. A call writes its bytes together with respect to other RECS output calls. Calls in the same execution follow evaluation order. Existing scheduling constraints apply between producers. Independent producers can write in either order.
- Output happens at the call, including inside functions, systems, event handlers and hooks. Each executed call writes, including calls repeated by a loop. Initializers and pure calculations cannot perform this effect, including through a function call.
- A write or flush failure is fatal and diagnosed at the call. Bytes already written remain visible.

## Composants et tags

```ecs
struct Position(x: f32, y: f32)

struct Velocity(x: f32, y: f32)

struct Health(value: u32 = 100)

tag NoIntegrate()
tag Enemy()
tag Player()
```

## Constantes et état global

```ecs
const DELTA_TIME: f32 = 0.016;
mut count = 0;
mut gravity: f32 = 9.81;
mut selected = player;
player {}
```

- Une `const` est évaluée à la compilation. Elle peut référencer d’autres constantes déclarées n’importe où dans le fichier. Un cycle entre constantes ou champs par défaut, ou un calcul de constante invalide, est une erreur de compilation.
- Les initialiseurs de déclaration utilisent les littéraux, les constantes, les opérations intégrées et les constructions de valeurs. Ceux des globales `mut`, des entités, des prefabs et des champs par défaut peuvent aussi utiliser les handles des entités statiques.
- Initializers and field defaults can call `const fn` and the constant built-ins. World access, mutable globals, time, state, and ordinary function calls are forbidden. Use a `Startup` system to compute a value from the world.
- Les accès aux globales pendant l’exécution participent à l’analyse des dépendances.

## Entités

```ecs
player {
    Position: {0, 0}
    Velocity: {1, 1}
    Player
}

wall {
    Position: {10, 20}
    NoIntegrate
}
```

The compiler prepares defaults, prefab templates, global initializers and initial entity data. At startup, the executable reserves all static entity handles before materializing those values and installing components and relations. A relation can therefore target an entity declared later. It validates the complete world before derivations and entry hooks. An invalid initial calculation prevents startup and is diagnosed at its expression.

## Accès aux composants d'une entité

```ecs
system HealPlayer {
    if let hp = player[Health] {
        hp.value += 1;
    }
}
```

- `entity[Component]` emprunte le composant, sans copie.
- Entité supprimée ou composant absent : le bloc est ignoré.
- Lectures, écritures et conflits d'emprunt sont vérifiés automatiquement.

## Prefabs

```ecs
prefab ZeroPositioned {
    Position: {0, 0}
}

prefab Monster : ZeroPositioned {
    Health: {100}
    Enemy
}

player : ZeroPositioned {
    Velocity: {1, 1}
}

enemy : Monster {
    Health: {200}
}
```

- Héritage simple, sans cycle ; l'instance surcharge les valeurs héritées.
- Champ omis : valeur déclarée par défaut, sinon erreur. Les initialisations sont positionnelles ou nommées, sans mélange.
- Chaque déclaration liste chaque composant ou paire `(relation, cible)` au plus une fois. Après application des surcharges, les relations respectent `exclusive` et `acyclic`.
- The compiler prepares the prefab template once. Each instance receives independent values. `spawn` evaluates its overrides when it issues the command.

### Entity trees

```ecs
struct Dimensions(width: f32, height: f32)
tag Visible()

prefab Panel {
    Dimensions: {1, 2}
    expose Dimensions.width
}

prefab House(span: f32 = 3) {
    door : Panel { width: span }
    with Visible {
        for i in 0..3 {
            Panel { width: span + i }
        }
    }
}

village {
    cottage : House(span: 4) {}
}

query Parts(d: Dimensions, (ChildOf, = village.cottage))

system Inspect in Startup {
    if let d = village.cottage.door[Dimensions] { println(d.width); }
    let second = spawn House(span: 6) {};
}
```

- A nested entity declares a direct child. Each child has its own handle.
  Nesting supplies `relation ChildOf() exclusive acyclic` when needed.
  Within an engine scene an explicit declaration must have both modifiers.
  Reparenting replaces the pair. Despawning a parent detaches its children.
- `name : Prefab { ... }` names an instance. A bare prefab name followed by
  a body creates an anonymous instance. Use `_ : Prefab { ... }` for an
  explicit anonymous name. Other bare identifiers name ordinary entities.
- Names are unique among siblings. A dotted path identifies a named static
  entity at compile time. It keeps referring to the original handle after
  reparenting. Dynamic children can be selected by relation queries.
- Prefabs inherit children and exposed properties. A child template expands
  once per instance. Recursive construction and duplicate child names are
  errors. A composite `spawn` reserves the root and its descendants in
  parent-first order and returns the root handle. Normal publication rules
  apply to all the commands.
- Parameters are typed values. Supply named arguments in parentheses after
  the prefab name. Missing arguments use their declared defaults or produce
  an error. Arguments for static entities must be constant. Arguments of a
  dynamic instance are bound once in parameter order.
- A prefab parameter declared with `const`, as in `prefab Grid(const size: u32)`,
  takes a compile-time argument in both static and dynamic instances. It can
  determine the shape of the instance through a scene loop bound.
- `expose Component.field` makes the field an initializer property.
  `expose Component as alias` exposes the whole component. Both allow an
  explicit alias with `as`. A property patches the corresponding field of
  the inherited record. A full component entry replaces that record.
- `with Tag, Component: { ... } { ... }` supplies defaults to the entities
  directly in its scope. Inner defaults and explicit entries take priority
  in that order. Defaults do not cross an entity boundary.
- Scene loops declare entities at compile time. `for i in 0..size` accepts
  constant `u32` bounds and excludes the upper bound. Equal or reversed
  bounds give an empty range. `for x in [-1, 1]` iterates a list in source
  order. Each iteration has its own value binding. Names must remain unique
  after instantiation. These loops are distinct from query loops inside
  executable bodies.
- A repetition has the same initial world, identities, relation targets,
  and initializer effects as instantiating each iteration in source order.
  The compiler may describe a regular group with one template, its ranges,
  and typed expressions. It may defer an expression only when it proves
  validity across its full range and preserves the language's numeric rules.
  Check logical cardinality against the target's entity capacity. Bound
  compile-time work that requires expansion or exhaustive evaluation and
  diagnose a budget failure at its source.


## Requêtes

```ecs
query Movable(pos: Position, vel: Velocity, !NoIntegrate)
query Enemies(Enemy, hp: Health)
query Players(Player, pos: Position)
query AllPositions(pos: Position)
query OptionalHealth(pos: Position, hp: ?Health)
```

`!` exclut un composant. `?` rend sa présence facultative. Les accès en lecture et écriture sont déduits de chaque utilisation.

A loop can request a read borrow with `for &position in Positions` or allow
writes with `for &mut position in Positions`. A local query places the same
marker before the binding, as in `for &mut position: Position`. Named queries
declare their selection once and each loop chooses its access. An unmarked
binding infers access from its use. `if let &position = e[Position]` and
`if let &mut position = e[Position]` use the same markers.

In `if let &mut p, &v = e[Position, Velocity] { p.x += v.x; }`, each
binding chooses its own access. A group has at least two distinct names and
the same number of distinct component, tag or projection names, paired by
position. Projections are read-only. Pair accesses use the single-binding form.

Evaluate the entity expression once, before introducing any aliases. Check
the accesses from left to right with the rules of nested single bindings.
A dead entity or the first missing entry ends the checks and selects the
optional `else` branch. Only attempted accesses contribute dependencies.
Borrow conflicts remain errors. All aliases are scoped to the success block
and refer to the original data. No partial binding survives a failed check.

## Systèmes

```ecs
system Move {
    for &mut pos, &vel in Movable {
        pos.x += vel.x * DELTA_TIME;
        pos.y += vel.y * DELTA_TIME;
    }
}

system Gravity before Move {
    for pos, &mut vel in Movable {
        vel.y -= gravity * DELTA_TIME;
    }
}
```

- Par défaut : une exécution par passage de la phase, donc une fois par tick dans `Update`.
- `before` / `after` : ordre d'exécution.
- `when` : condition d'activation.
- `when changed` / `every` : déclenchement réactif ou périodique.

## États et transitions

```ecs
state Game {
    Menu,
    Playing,
    Paused
}

system Movement when Game.Playing {
    // Déplacer le joueur.
}

on enter Game.Menu {
    // Afficher le menu.
}

on exit Game.Menu {
    // Retirer le menu.
}

event StartGame()

on StartGame(start) when Game.Menu {
    transition Game.Playing;
}
```

- Une variante active par machine ; la première est l'état initial.
- `transition` s'applique à la fin du système ou du lot courant.
- Ordre : sortie → changement d'état → entrée → notifications.
- Les hooks d'entrée de l'état initial s'exécutent au démarrage.
- Revenir vers l'état actif ne rejoue pas les hooks.
- Demandes identiques regroupées ; destinations contradictoires pour une même machine dans une même vague refusées avant ses hooks de sortie.
- Changer d'état ne détruit aucune entité automatiquement.

Les conditions se combinent : `when Game.Playing && Connection.Online`.
Pour ordonner des hooks, on peut les nommer :

```ecs
on enter Game.Menu as BuildMenu {
    // ...
}

on enter Game.Menu as FocusMenu after BuildMenu {
    // ...
}
```

### Une transition depuis un hook

```ecs
on enter Game.Menu as SkipMenu {
    transition Game.Playing;
}

on enter Game.Playing as Begin {
    // Le menu a terminé tous ses hooks avant cette entrée.
}
```

- Une vague regroupe les demandes du système ou lot initial ; la suivante regroupe celles de tous les hooks de la vague précédente. Aucun appel récursif de hook.
- Pour chaque vague : tous les hooks de sortie → changement de toutes les machines concernées → tous les hooks d'entrée. Une sortie lit les anciens états ; une entrée lit les nouveaux.
- Chaque hook termine son corps puis applique ses commandes structurelles : un hook ordonné après lui voit ses écritures et ses entités créées. Ses demandes de transition attendent la vague suivante.
- Within the exit stage or the entry stage of a wave, `before` and `after` constrain hook execution. The relative order of hooks left unordered is unspecified, including when they write the same data.
- Deux hooks demandant des destinations différentes pour la même machine provoquent une erreur, même s'ils sont ordonnés ; aucun « dernier gagnant ». Une demande vers l'état déjà actif est ignorée.
- Les vagues se terminent avant la mise à jour des cadences, les notifications et les événements. L’activation des cadences et l’éligibilité des événements utilisent les états finaux. Les dérivations restent lisibles à jour dans les hooks, sans réveiller les réactions entre deux vagues.
- Ces règles s'appliquent aussi aux hooks initiaux. Chaque publication autorise au plus 1 024 vagues de transitions par défaut ; dépasser cette limite arrête le programme avec la chaîne de machines et de hooks. La limite se configure avec `--max-transition-waves N` à la compilation, pour un entier strictement positif.

## Gestion du temps

```ecs
system Physics every 16ms when Game.Playing {
    let step = (16ms).seconds() as f32;
    for pos, vel in Movable {
        pos.x += vel.x * step;
        pos.y += vel.y * step;
    }
}

system Autosave every 30s {
    // This system remains active while the game is paused.
}
```

- A frame is one host tick. `time.delta` is the monotonic duration between the starts of the previous and current frames. The first frame measures from the end of `Startup`.
- RECS samples the duration once at frame start. Every system, handler, hook, function and runtime derivation reads the same value throughout the frame, including every catch-up step.
- Before the first frame, `time.delta` is `0ns`. `Shutdown` reads the last frame's delta, or `0ns` if no frame ran.
- At frame start, publish any change in `time.delta` before the first scheduled work. Invalidate dependent derivations, stabilize the observed results and notify reactions as at other publications. Derivations compare their published results under the normal value equality rules.
- `time.elapsed` gives the current deadline on the simulation timeline. It is available in systems with a cadence, in periodic phases and in functions called from either context.
- Durations use `ns`, `us`, `ms` or `s`. `duration.seconds()` returns an `f64`. Convert explicitly to `f32` when needed. A fixed-step calculation uses the cadence period as its integration step.

An ordinary system can read the frame duration directly. For example, `system LogFrame { println(time.delta.seconds()); }` logs the duration in seconds on every frame.

**Cadences.** `every D` schedules the first deadline one period after activation. `D` is a positive constant duration. The simulation timeline advances by the frame delta. Periodic work catches up in deadline order. The default catch-up limit is eight steps per system or periodic phase per frame. When the earliest remaining deadline reaches that limit, later deadlines in the same phase wait. Later phases see the latest published state. Pending deadlines carry over to the next frame.

**Pause and resume.** Initialize cadences from the states settled at startup. After each publication, update the cadences that depend on a changed final state. Deactivation clears pending deadlines. Reactivation starts a full period after the simulation time frozen at frame start, even when a late step triggers the state change. Simulation time starts at zero before the first frame.

Two separate publications that pause and resume `Physics every 16ms` during a frame at simulation time `32ms` set the next deadline to `48ms`. If the same state changes occur within one publication, the final state remains active and the cadence keeps its deadline.

Each ordinary phase has one cadence group for its periodic systems. The group runs deadlines in chronological order and publishes after each invocation. Internal `before` and `after` constraints order work at the same deadline. The relative order of unconstrained work at that deadline is unspecified. The group has one slot in the phase and its order relative to ordinary systems and handlers follows the phase's ordering constraints.

Cadences combine with reactions.

```ecs
system Refresh every 100ms when Game.Playing && changed score {
    // Refresh at a deadline when the score has changed.
}
```

A deadline with no pending change passes without invoking the body. A pending change remains until the reaction handles it. Cadence clauses apply to systems and phases. Hooks run during their triggering publications. Event handlers run at their phase slots. Cadences run at frame boundaries with work due.

## Requêtes locales

```ecs
system Stop {
    for vel: Velocity, NoIntegrate {
        vel.x = 0;
        vel.y = 0;
    }
}
```

Une requête utilisée une seule fois peut être déclarée directement dans une boucle.

## Fonctions

```ecs
fn length(v: &Velocity) {
    return sqrt(v.x * v.x + v.y * v.y);
}

fn accelerate(v: &mut Velocity, amount: f32) {
    v.x += amount;
}

fn accelerated(v: Velocity, amount: f32) {
    mut result = v;
    result.x += amount;
    return result;
}

system Acceleration {
    for vel: Velocity {
        accelerate(&mut vel, 2); // Modifie le composant.
        let preview = accelerated(copy(vel), 2); // Calcule une autre valeur.
    }
}
```

- La signature fixe le passage d'argument, pour une valeur locale comme pour un composant.
- `&value` prête en lecture ; `&mut value` prête en écriture. Les champs restent accessibles avec `.`.
- Une valeur locale passée à `T` est copiée sémantiquement ; les références ne sont jamais insérées implicitement.
- `copy` copie les champs et le contenu des chaînes, sans partager de données mutables.
- Types de retour et effets des fonctions inférés, y compris à travers les emprunts.

A `const fn` takes parameters by value. It may read constants, build values,
update local variables, branch, loop, and call other constant functions. A call
in a constant initializer is evaluated during compilation. Each evaluation
permits up to 256 active calls and one million evaluated expressions and flow
steps in constant functions. An exceeded limit or an invalid calculation is
diagnosed at the operation. Calls in executable bodies use ordinary function
execution and its runtime checks.

An `inline fn` requires native inlining at direct call sites, including in
unoptimized builds. It can also be declared `inline const fn`. A function
in a recursive call group cannot require inlining.

### Durée des emprunts

```ecs
system HealTwice {
    if let hp = player[Health] {
        hp.value += 1; // Dernière utilisation de hp.
        if let again = player[Health] {
            again.value += 1; // Même composant, nouvel emprunt valide.
        }
    }
}
```

- Sur une même donnée, plusieurs emprunts en lecture ou un seul en écriture. Un emprunt du composant ou de la paire entière couvre ses champs. Les emprunts explicites de champs distincts sont disjoints.
- L’emprunt commence à la liaison d’un alias de boucle ou de `if let`, ou à l’évaluation de `&` ou `&mut`. Hors passage d’argument, il se termine dès qu’aucun chemin encore possible ne réutilise l’alias, au plus tard à la sortie de son bloc ou tour de boucle.
- `&` et `&mut` peuvent réemprunter par un alias existant. Pendant le réemprunt, les accès incompatibles par l’alias d’origine sont suspendus. Un argument emprunté reste réservé jusqu’au retour de l’appel, y compris pendant l’évaluation des autres arguments.
- Un conflit prouvé est signalé à la compilation avec les deux accès. Si le conflit dépend de l’identité à l’exécution, le contrôle précède le second emprunt. Une absence reste un `if let` non satisfait. Les accès prouvés compatibles se passent de contrôle dynamique.
- A conditional acquisition reached through a function is checked when that acquisition executes, including when the caller provides a known entity.

## Relations

```ecs
relation ChildOf()
relation Targeting()
relation Owns()

Level1 {}

enemy : Monster {
    (ChildOf, Level1)
    (Targeting, player)
}

query Children(pos: Position, (ChildOf, = Level1))
query Targets(e: entity, (Targeting, as target))

system Follow {
    for e, target in Targets {
        // Suivre la cible.
    }
}
```

- Une paire `(relation, cible)` est unique par source ; plusieurs cibles sont autorisées.
- In a query, `(Link, = entity)` filters by a static entity. `(Link, as target)` binds each matched target. `(Link, _)` matches any target without binding it. Excluded terms use `=` or `_`.
- Supprimer une entité retire ses relations entrantes et sortantes, sans supprimer les autres entités.
- Ajouter une paire existante remplace ses données ; retirer une paire absente ne fait rien.

```ecs
relation Parent() exclusive acyclic
```

`exclusive` limite à une cible par source : un ajout remplace l'ancienne paire.
`acyclic` refuse tout ajout créant un cycle, y compris une boucle vers soi, avant son application.

## Relations avec données

```ecs
relation Damages(amount: u32)

trap {
    (Damages, player): {25}
}

query DamageSources(source: entity, d: (Damages, as victim))

system ApplyDamage {
    for source, d, victim in DamageSources {
        if let hp = victim[Health] {
            hp.value -= min(hp.value, d.amount);
        }
    }
}
```

- `source: entity` lie toujours l'entité parcourue ; `victim` lie la cible de `Damages`.
- `d` emprunte les données de cette paire. Une ligne est produite par paire correspondante.
- La boucle reprend les liaisons dans l'ordre de la requête : source, données, cible.
- Une liaison cible ne peut pas être redéclarée comme source ; une collision de noms est une erreur.

Each source contributes one choice per matching pair for each pair term.
A fixed target contributes at most one choice. A required term with no choice
skips the source. An optional term with no choice contributes one absent data
and target binding. An excluded term skips the source if any pair matches.
When several pair terms contribute choices, the query emits one row for each
combination. Component terms apply to the source for every combination.

### Lire et modifier une paire

```ecs
system ConfigureTrap {
    trap.add((Damages, player), {amount: 25});
    trap.add((Targeting, player));
    trap.remove((Targeting, player));
}

system WeakenTrap after ConfigureTrap {
    if let damage = trap[(Damages, player)] {
        damage.amount = 10;
    }
}
```

- `source[(Relation, cible)]` emprunte une paire précise, comme `source[Component]` ; cible ou source supprimée, paire absente : échec de `if let`. Les accès participent aux emprunts, conflits et dépendances réactives.
- `source.add((Relation, cible), {champs})` ajoute ou remplace les données complètes. Champs positionnels ou nommés, sans mélange ; champs omis selon leurs valeurs par défaut. Sans données explicites, tous les champs doivent avoir un défaut ; une relation sans données utilise simplement `add((Relation, cible))`.
- `source.remove((Relation, cible))` retire uniquement cette paire ; paire absente, source ou cible déjà supprimée : sans effet.
- `add` et `remove` sont différés à la publication. Modifier un champ emprunté est immédiat et notifie à la publication, comme un composant ; aucune création implicite lors d'une lecture.
- À l'application d'un ajout, source et cible doivent exister, y compris si elles proviennent d'un `spawn` antérieur du même lot. Les contraintes `exclusive` et `acyclic` sont vérifiées contre le résultat des commandes précédentes ; un remplacement exclusif est validé avant de retirer l'ancienne cible.

## Création dynamique

```ecs
system Spawn {
    let e = spawn {
        Position: {20, 30}
        Velocity: {1, 0}
    };
    let enemy = spawn Monster { Position: {20, 30} };
}
```

- `spawn { ... }` takes a list of component, tag and relation pair entries. These entries define the entity's initial composition. `spawn {}` creates an entity with no components, tags or pairs.
- `spawn Prefab { ... }` starts with the named prefab and applies the entries as overrides. Both forms return an `entity`. Entry values and relation targets are evaluated when the command is issued.
- A spawn site fixes its component, tag and relation types at compilation. A loop or branch can determine how many times a site runs. Later structural commands can change the entity's composition.

## Modifications structurelles

```ecs
system Freeze {
    for e: entity, hp: Health {
        if hp.value == 0 {
            e.add(NoIntegrate);
            e.remove(Velocity);
        }
    }
}

system Cleanup after Freeze {
    for e: entity, hp: Health {
        if hp.value == 0 {
            despawn e;
        }
    }
}
```

- Commandes structurelles appliquées dans leur ordre d'émission à la fin du système ou du lot ; la composition des requêtes reste celle précédant cette publication.
- `spawn` réserve un handle immédiatement ; ses composants deviennent visibles à la publication. Les commandes suivantes peuvent utiliser ce handle.
- `add` remplace un composant déjà présent ; `remove` absent et `despawn` répété sont sans effet. Les autres mutations sur une entité supprimée sont des erreurs.
- Un handle périmé ne désigne jamais une nouvelle entité ; une génération épuisée retire définitivement son emplacement.
- Un délai n'est supprimé que si toutes les observations restent identiques.

### Écrire, puis publier

```ecs
mut health: u32 = 100;
derive alive = health > 0;

system Defeat {
    health = 0;
    let remaining = health; // 0, immédiatement.
    let stillAlive = alive; // false, recalculé à la lecture.
    // Les réactions attendent la fin du système.
}
```

- Une affectation modifie immédiatement la valeur : les lectures suivantes du système ou du lot voient cette écriture, y compris via une fonction ou un alias valide.
- Une dérivation invalidée est recalculée si elle est lue dans ce même corps. Ses lectures pures peuvent réemprunter temporairement en lecture les sources déjà empruntées en écriture dans la chaîne d’appels courante. Ces lectures se terminent avec le calcul, avant la reprise du corps.
- À la publication : commandes structurelles → transitions et hooks → mise à jour des cadences → stabilisation des dérivations → mise à disposition des notifications et événements.
- Plusieurs écritures dans un même corps produisent une notification regroupée. Les sources notifient même si elles retrouvent leur valeur initiale ; les dérivations comparent leur résultat final au dernier résultat publié, sans exposer les résultats intermédiaires aux abonnés.
- Les autres systèmes observent le résultat après publication, selon leur ordre. La publication ne constitue pas une transaction : une erreur n'annule aucune écriture déjà effectuée.
- Une publication sans effet en attente franchit son point d’ordre par un test local. Le compilateur supprime ce test quand les effets du corps prouvent que le point est vide. Une publication avec travail ne consulte que les commandes, transitions, cadences, dérivations et lots concernés.

## Détection des changements

```ecs
query ChangedPositions(pos: changed Position)

system Sync {
    for pos in ChangedPositions {
        // Synchroniser uniquement les positions modifiées.
    }
}
```

- Chaque système, handler ou hook garde un curseur par requête nommée ou déclaration de requête locale. Les parcours via une fonction partagent le curseur du consommateur. Un `derive` refuse ce filtre, car il dépend de l’historique d’exécution d’un consommateur.
- Une invocation fige la fenêtre de changements jusqu’à sa publication. Dans un handler ou un système par entité, cette fenêtre reste la même pour tout le lot. Deux parcours de `ChangedPositions` dans cette fenêtre sélectionnent les mêmes lignes. Leurs valeurs restent lisibles à jour après une écriture.
- Au succès de l’invocation, chaque requête parcourue acquitte les publications visibles à l’entrée, y compris si le parcours est vide ou interrompu par `break`. Une requête ignorée garde son curseur. Les écritures publiées par l’invocation restent éligibles au prochain passage.
- Au premier parcours, toutes les lignes correspondant aux filtres sont éligibles. Un composant ajouté compte comme modifié, un composant retiré sort de la requête. Toute écriture publiée au composant observé compte, même si sa valeur reste identique.
- L’index garde la dernière version publiée par entité vivante et composant suivi. Réécrire le composant remplace cette entrée, quel que soit le retard des consommateurs. Un retrait supprime l’entrée, une migration qui conserve le composant garde sa version et un ajout reçoit une nouvelle version.
- Après le premier parcours, un curseur à jour donne un résultat vide directement. Pour une fenêtre clairsemée, la requête part des entrées plus récentes que le curseur et applique ses filtres sur ces candidats. Le premier parcours et les fenêtres denses disposent d’un parcours contigu.

## Réactivité automatique

```ecs
mut health: u32 = 100;
mut score: u32 = 0;

derive alive = health > 0;

struct Title(text: string = "")
mut title = Title { text: "" };

system UpdateTitle when changed score {
    title.text = "Score: {score}";
}
```

**`derive` calcule une valeur.**

- Lecture seule, type inféré, dépendances suivies automatiquement.
- Calcul pur : aucun effet sur le monde ; les calculs locaux restent autorisés.
- Recalcul avant observation si une dépendance est invalidée.
- Résultat identique : les abonnés ne sont pas réveillés. `health` passe de 100 à 99 ? `alive` reste vrai.
- Résultat possédé et comparable ; chaînes comparées par contenu, structures par champs, flottants par bits.
- Dérivations globales ou par entité ; cycles de calcul refusés. Types sans comparaison définie et résultats empruntés refusés.

**`when changed` déclenche une action.**

- Une première exécution initialise la sortie.
- Seules les sources après `changed` déclenchent le système.
- Plusieurs sources : `when changed (score, alive)`.
- Les notifications en attente sont regroupées ; une réaction s’exécute au plus une fois par passage de sa phase, ou par échéance si elle est périodique. Une modification après son exécution attend le passage suivant.
- Une condition d'état inactive conserve le besoin d'actualisation pour la reprise.
- Une réaction ne peut pas modifier directement ou indirectement ses propres sources.

Une lecture dérivée reflète les écritures déjà effectuées ; elle ne fait jamais avancer un système producteur.
Une réaction attend un créneau compatible avec sa phase, sa cadence et ses contraintes d'ordre. Si ce créneau est passé, son invalidation attend le prochain passage.
Une notification est acquittée après exécution réussie.
Pour conserver chaque occurrence plutôt que la dernière valeur, utiliser un événement.

### L'ordre explicite prime

```ecs
mut score: u32 = 0;
mut seenBefore: u32 = 0;
mut seenAfter: u32 = 0;
derive doubled = score * 2;

system ReadBefore before Increase { seenBefore = doubled; }
system Increase { score += 1; }
system ReadAfter after Increase { seenAfter = doubled; }
```

Premier tick : `seenBefore = 0`, puis `score = 1`, puis `seenAfter = 2`.
Le calcul de `doubled` ne déplace pas `Increase` avant `ReadBefore`. Au deuxième tick, les lectures donnent respectivement 2 et 4.
The read of `doubled` follows the schedule. Without a constraint placing a reader relative to `Increase`, it may observe either the previous value or the value published by `Increase`.

### Une UI qui suit la sélection

```ecs
mut selected = player;
mut inspector = Title { text: "" };

fn selected_health() {
    if let hp = selected[Health] {
        return hp.value;
    }
    return 0u32;
}

derive selectedHealth = selected_health();

system UpdateInspector when changed (selected, selectedHealth) {
    inspector.text = "Health: {selectedHealth}";
}
```

- Le calcul suit la sélection, la présence de `Health` et son champ `value`.
- Changer de cible remplace les anciens abonnements ; supprimer la cible invalide le calcul.
- Observer aussi `selected` actualise l'UI même si deux cibles ont les mêmes points de vie.
- Ici, un composant absent donne zéro ; on peut dériver sa présence pour distinguer les cas.

Les dérivations suivent aussi les branches actives, les relations et les changements de composition des requêtes.
Une agrégation peut encore reparcourir sa requête lors du recalcul.

Les chaînes et l'interpolation font partie du langage. Le formatage s'exécute seulement lors de l'actualisation ; les widgets et le rendu restent à la charge de l'application.

### Une UI avec plusieurs éléments

```ecs
struct Item(name: string, count: u32)
struct Text(value: string = "")

derive ItemView for (item: Item) {
    label = "{item.name} ×{item.count}";
    empty = item.count == 0;
}

system UpdateRow for (view: ItemView, text: Text) when changed view {
    text.value = view.label;
}
```

- `derive ... for (...)` crée un composant calculé en lecture seule sur chaque entité correspondante ; ses champs sont inférés.
- Filtres, tags, exclusions et optionnels sont ceux des requêtes locales. Une projection n'accepte pas de parcours de relations produisant plusieurs lignes par entité ; elle peut lire une cible depuis une fonction pure.
- Chaque entité possède son résultat et ses abonnements. Les champs inchangés ne notifient pas leurs lecteurs.
- Une entrée ajoutée initialise la projection ; perdre un composant requis retire la projection ; détruire l'entité libère son suivi. Les changements se stabilisent avant les observateurs de la publication.
- Les alias de requête et `entity[ItemView]` désignent la projection de cette entité. Chaque lecture récupère la valeur courante, même via un paramètre `&` déjà emprunté. `copy(view)` capture la valeur courante dans une copie indépendante. `&mut`, `add` et `remove` sont refusés sur une projection.
- `system ... for (...)` exécute son corps pour chaque ligne éligible. `changed view` suit uniquement cette ligne ; `changed view.label` observe un champ précis.
- Une nouvelle ligne s'exécute une première fois, y compris si `Text` est ajouté après `ItemView`. Quitter la requête supprime son suivi ; y revenir réinitialise la réaction.
- Les modifications sont regroupées par ligne. Les lignes inactives gardent leur invalidation jusqu’à la reprise ; les écritures dans `Text` ne déclenchent pas cette réaction.
- Les lignes traitées forment un lot : commandes et événements sont publiés à sa fin. Avec `every`, un même échéancier déclenche le système et seules ses lignes invalidées sont traitées.

```ecs
system Restock for (item: Item, view: ItemView) before UpdateRow {
    if view.empty {
        item.count = 1;
        let stillEmpty = view.empty; // false via le même alias.
    }
}
```

Une écriture sur une dépendance invalide la valeur de la ligne. La prochaine lecture la recalcule à la demande, puis les lectures suivantes réutilisent le cache jusqu’à une nouvelle invalidation. La composition de la projection et ses notifications évoluent à la publication. Le compilateur peut lire le cache directement tant qu’il prouve qu’aucune écriture ne l’a invalidé.

## Événements

Le [premier programme](#premier-programme) émet un `Hit` et le traite avec `on Hit(hit)`.

- `emit` met en tampon ; chaque publication productrice forme un lot par type d’événement. `on` exécute son corps une fois par événement de ce lot.
- Several producers may emit the same event without an ordering constraint between them. The relative order of their batches is unspecified whenever the schedule leaves those publications unordered, including when periodic systems share a deadline. Use `before` or `after` to order those producers when the order matters.
- Publication après les commandes structurelles et les transitions du producteur.
- Chaque consommateur éligible reçoit chaque événement une fois ; la lecture ne prive pas les autres.
- `when` fixe l'éligibilité à la publication, pour tout le lot. Un consommateur inactif à cet instant ne reçoit pas ce lot ; un changement d'état ultérieur ne retire pas un lot déjà accepté.
- A reached guard acknowledges its changed queries even when it returns false. Batches for the current publication are captured before guard evaluation. Guards run in event declaration order and then handler declaration order. Their ordinary writes are immediately visible. Their commands, transitions, notifications and emissions publish together after all captured batches have been routed.
- Dans un lot, les événements sont traités dans leur ordre : les écritures du premier sont lisibles par le suivant. Commandes structurelles, transitions, notifications et nouvelles émissions attendent la fin du lot. Aucun autre système ne s’intercale.
- Les émissions depuis un handler forment un nouveau lot, sans appel récursif immédiat. Le nombre d’événements ne déclenche aucune limite d’invocations ; les lots capturés sont traités entièrement.
- Les files des consommateurs référencent un lot typé commun, libéré après sa dernière lecture. La liste des destinataires possibles est compilée par type d’événement. Un type sans consommateur n’a pas de tampon ; ses arguments gardent leurs effets et erreurs observables.
- Des impacts sur une même entité ne sont pas parallélisés sans preuve de sûreté.

Comme les hooks, les handlers acceptent un nom avec `as` et des contraintes `before` / `after`. Ils acceptent aussi `in Phase` et `when Condition`.

Deux `Hit(player, 10)` dans un même lot retirent successivement 10 points de vie. Si le premier événement demande `despawn player`, le second peut encore lire `Health` : la suppression arrive à la fin du lot. Pour rendre les effets structurels d’un événement visibles au suivant, les émettre depuis deux systèmes ordonnés : ils créent deux publications distinctes.

### Un événement entre deux phases

```ecs
phase Rendering after Update
event RefreshTitle(value: u32)

system Produce in Update { emit RefreshTitle(10); }
on RefreshTitle(message) as ApplyTitle in Rendering {
    // Traité pendant Rendering, après la publication de Produce.
}
```

- Le handler sans `in` appartient à `Update`. Un lot attend le prochain créneau du handler dans sa propre phase, en respectant `before`/`after`.
- Phase ultérieure : traitement lors de son prochain passage. Phase déjà passée, créneau dépassé ou phase périodique sans pas disponible : attente jusqu'au prochain passage compatible, même au tick suivant.
- Les lots en attente conservent leurs valeurs et leur éligibilité ; le handler lit le monde courant au moment du traitement, sans instantané du monde d'émission.
- Chaque consommateur conserve les lots acceptés dans l'ordre de publication. Une attente entre phases ne fusionne ni ne perd les occurrences.
- À la fin de `Shutdown`, les lots encore en attente sont libérés : aucune phase déjà terminée n'est rejouée.


## Exécution et arrêt

```ecs
event Quit()
on Quit(message) { stop; }
```

- L'exécutable crée un monde unique et exécute son initialisation puis `Startup`, sans tick préalable. Il lance ensuite les ticks ; chaque tick parcourt toutes les phases ordinaires et les pas périodiques dus dans leur ordre.
- The host targets a tick every 16 ms. Executables that can open a
  native window use the engine's default period. `--tick-period D`
  sets a positive period. The host sleeps until the next deadline.
  If a tick overruns, the next starts as soon as possible and sets
  its own deadline one period later. The first deadline is one
  period after startup completes.
- Simulation time starts at zero and advances once per frame by `time.delta`. Due periodic work catches up on that timeline.
- Simulation time keeps advancing during a pause. A guard such as `when Game.Playing` controls the systems that declare it.
- `stop;` demande un arrêt normal, sans interrompre le corps, le lot ni le tick courant. Leurs publications et phases restantes se terminent, puis `Shutdown` s'exécute une fois et le monde est libéré. Plusieurs demandes sont regroupées ; depuis `Startup`, aucun tick ne démarre ; depuis `Shutdown`, la demande est sans effet.
- `stop` est un effet interdit dans `derive`. Un signal d'interruption ou de terminaison de l'exécutable demande le même arrêt normal ; une erreur fatale arrête sans exécuter `Shutdown`.
- `recs run file.ecs --ticks N --tick-period D` runs up to `N` frames on a virtual clock without waiting. Each frame sets `time.delta` to `D` and advances simulation time by `D`. Initialization and body execution take no virtual time. Zero frames run initialization, `Startup` and `Shutdown`. The generated executable accepts the same options.
- `recs run` compiles with `-O1` by default and `recs build` with `-O3`. Both accept `-O0`, `-O1` and `-O3`. The level never changes program behavior. `recs run` can reuse a previous executable when the generated program, GCC and options are the same.
- À paramètres identiques, ce mode fixe les avances d’horloge. Les résultats et l’ordre des effets sont reproductibles si le programme est insensible aux ordres que la [section Garanties](#garanties) laisse libres.

## Phases

```ecs
phase Physics every 16ms after Update
phase Rendering after Physics

const physics_step = 16ms;

system Accelerate in Physics before Integrate {
    let dt = physics_step.seconds() as f32;
    for vel: Velocity {
        vel.y -= gravity * dt;
    }
}

system Integrate in Physics {
    let dt = physics_step.seconds() as f32;
    for pos, vel in Movable {
        pos.x += vel.x * dt;
        pos.y += vel.y * dt;
    }
}

system Render in Rendering {
    for pos in AllPositions {
        // Afficher l'entité.
    }
}
```

- Phases standard : `Startup` → `Update` → `Shutdown`. `Startup` et `Shutdown` s'exécutent une seule fois, au démarrage et à l'arrêt normal ; `Update` à chaque tick.
- Sans `in` ni contrainte visant une phase, les systèmes appartiennent à `Update`. `before`/`after` une phase place le système dans un créneau adjacent ; un placement contradictoire est refusé.
- Une phase ordinaire s'exécute une fois par tick, dans l'ordre du graphe. Chaque groupe de cadence y traite ses échéances à sa place.
- A periodic phase repeats its entire graph at each due deadline. Acceleration and integration run together at 16 ms and again at 32 ms before rendering. Both steps read the current frame's delta. Each step exposes its own deadline through `time.elapsed`.
- Dans une phase périodique, les systèmes héritent de sa cadence : une clause `every` supplémentaire est refusée. Les conditions d'état et réactions restent autorisées ; les handlers et réactions passent à leur place une fois par pas. Les lots reçus ou invalidations survenus après cette place attendent un prochain pas ; les travaux destinés à une autre phase restent en attente.
- A periodic phase starts one period after activation and applies the catch-up limit to complete steps.
- `Startup` et `Shutdown` ne sont pas périodiques ; une cadence sur un de leurs systèmes est refusée. Les phases personnalisées sont exécutées entre ces deux phases de cycle de vie.
- Optional clauses appear in this order. Handlers can use `as`, followed by `in`, the system row query `for (...)`, the system cadence `every D`, `when`, and repeatable `before` or `after` constraints.

### Des places fixes dans chaque phase

- The schedule respects `before` and `after`, their transitive constraints, and the ordering rules for phases, deadlines and publications. Work left unordered by those rules may run in either order. Source position and shared access create no ordering constraint, even when both bodies write the same value.
- Overlapping accesses must preserve the behavior of a valid serial order. Work may run in parallel when this preserves the required order, effects and memory safety.
- Chaque système sans cadence, handler ou groupe de cadence possède une place dans cet ordre. Un système ordinaire y passe une fois ; une réaction s'y exécute si elle est invalidée et active. Une place sans travail est franchie sans exécuter de corps.
- Un handler capture les lots en attente à son arrivée, puis les traite dans l'ordre, avec une publication après chaque lot. Un lot reçu pendant son traitement attend son prochain passage ; les lots capturés ne sont ni fusionnés ni abandonnés si l'état change.
- Une publication peut activer une réaction ou alimenter un handler situé plus loin dans l’ordre, pendant ce même passage. Le passage reprend à la place suivante. Les systèmes sans cadence propre évaluent leur condition d’état à leur place. Une cadence propre suit les états aux publications et teste son éventuel `changed` à l’échéance. L’éligibilité des événements reste celle de leur publication.
- Une phase périodique ouvre un nouveau passage à chaque pas ; un système périodique dans une phase ordinaire est invoqué dans son groupe à chaque échéance autorisée. La chronologie et les limites de rattrapage restent prioritaires.
- Ainsi, `Produce → UpdateTitle → Render` actualise et affiche le titre dans le même passage. Une modification après `UpdateTitle` attend son prochain passage : aucune boucle de stabilisation ne rejoue l'UI.

### Cadences avant une UI

```ecs
system Sample every 10ms before UpdateTitle { /* ... */ }
system Simulate every 16ms before UpdateTitle { /* ... */ }
system UpdateTitle when changed score { /* ... */ }
```

À 32ms, sans retard antérieur : `Sample@10 → Simulate@16 → Sample@20 → Sample@30 → Simulate@32 → UpdateTitle`. Si `score` est invalidé, le titre est actualisé une seule fois, avec le résultat final ; un handler placé après ce groupe capture tous ses lots disponibles.

The compiler rejects `Sample → UpdateTitle → Simulate` because the order would split the cadence group. Place the UI after the group or put it in a periodic phase to run it at each step. External constraints apply to the entire group. Internal constraints break deadline ties.

### Coût des déclenchements

- Les créneaux et leurs rangs sont précalculés. L’ordonnanceur avance parmi les créneaux prêts et indexe les échéances par date. Un changement d’état ne réévalue que les conditions qui en dépendent. Les lots déjà acceptés gardent leur créneau.
- Une dépendance fixe partage sa description entre les lignes d’une projection, par exemple `Item.count → ItemView.empty` sur la même entité. Les choix dynamiques, comme `selected[Health]`, entretiennent des liens par cible. Les notifications sont dédupliquées et utilisent des IDs et des tampons réutilisés, sans allocation individuelle.
- À la publication, seuls les calculs à la fois invalidés et observés sont stabilisés, y compris pour une réaction en pause. Une valeur sans abonné attend sa prochaine lecture ; la présence des projections reste à jour. Une notification déjà acquise reste en attente même si une publication suivante ramène la valeur à son état initial.
- Une écriture dans `Item.count` invalide les calculs concernés de cet item. Une dépendance globale fixe utilise une version partagée : l’écriture avance cette version, puis la publication traite les lignes abonnées qui en dépendent. Une agrégation peut reparcourir sa requête si le compilateur ne peut pas maintenir son résultat à partir des seules modifications.

### Order constraints

- Add `UpdateTitle after Increase` to display the value published by `Increase` in the same pass, or `before Increase` to display the preceding value.
- The compiler reports cyclic constraints and constraints that split a cadence group.

## Parallélisme automatique

```ecs
system MoveX {
    for pos, vel in Movable {
        pos.x += vel.x;
    }
}

system MoveY {
    for pos, vel in Movable {
        pos.y += vel.y;
    }
}
```

Le compilateur analyse les accès jusqu’aux champs et tient compte des effets de publication. Ces systèmes peuvent être parallélisés si leurs accès machine sont disjoints et si les publications gardent leurs effets et leur ordre observables.

```ecs
system MovePlayers {
    for pos: Position, Player {
        pos.x += 1;
    }
}

system MoveOthers {
    for pos: Position, !Player {
        pos.x -= 1;
    }
}
```

Les requêtes disjointes peuvent aussi permettre des écritures parallèles sur un même composant.

## Réductions

```ecs
mut total: u64 = 0;

system CountHealth {
    total = 0;
    for hp: Health {
        total += hp.value as u64;
    }
}
```

Le compilateur peut répartir l’accumulation entre des tranches contiguës et combiner les résultats locaux. Il prouve que les valeurs intermédiaires, les contrôles de débordement et les effets observables autorisent ce regroupement. L’associativité mathématique seule ne suffit pas.

## Fusion automatique

```ecs
system Accelerate {
    for vel: Velocity {
        vel.x += 1;
    }
}

system Integrate after Accelerate {
    for pos, vel in Movable {
        pos.x += vel.x;
    }
}
```

Le compilateur peut fusionner les parcours sur les tables communes si la dépendance reste locale à chaque ligne et si la publication intermédiaire est sans observation. Il traite aussi les tables qui ne correspondent qu’à l’une des requêtes. Une erreur ou un effet dont l’ordre changerait empêche la fusion.

## Local imports

Write `use traffic_light;` before the first declaration to load
`traffic_light.ecs` beside the importing file. A local module name is a
single identifier. The name `engine` selects the built-in engine. The
compiler resolves imports while loading the entry file.

The entry file comes first. The compiler visits files in discovery order,
reading each file's leading directives from left to right. A canonical path
contributes declarations once, including when a cycle or several imports
reach the same file. Each file must contain complete declarations. All
files share one scope and the usual duplicate declaration rules apply.
An unresolved local import reports `E208` at its name. Source locations
refer to the file containing the declaration.

## Native game engine

`use engine;` brings the built-in engine declarations into file scope. Write it
at most once per file. All imports share the same engine declarations. The engine is part of the native executable and uses the same
entities, queries, commands and publication boundaries as the game.

```ecs
use engine;

camera {
    Transform3d: {position: Vec3 {0, 0, 4}}
    Camera3d: {}
}

screen {
    Window: {title: "Cube Demo"}
    (View, camera)
}

cube : Cube { Color: {255, 115, 64} }
light { Transform3d: {} DirectionalLight: {} }
```

### Scene data

```ecs
use engine;

screen : Window {
    size: {960, 540}
    camera : Camera3d { position: {0, 1, 6} look_at: {0, 0, 0} }
}
model : Spatial {
    rotation: {0, 30deg, 0}
    Cube { position: {1, 0, 0} scale: 0.5 color: #ff8040 }
}
```

- `Spatial` exposes the three fields of `Transform3d`. `Mesh3d` extends
  it with `Color` exposed as `color`. All primitive prefabs extend `Mesh3d`.
  A scalar scale supplies all three axes. A positional rotation triple
  calls `rotation_euler`. The `deg` suffix converts a literal to radians
  as an `f32`. A six-digit RGB literal such as `#ff8040` builds a `Color`.
- `Window`, `Camera3d`, `DirectionalLight`, `PointLight`, `SpotLight`, `Water`, `ParticleEmitter` and `Trail` in the base position construct
  entities with the corresponding component and expose its fields.
  Window `size` sets width and height. Direct camera children create a
  full-window `View` each. Cameras, lights, water and trails also have spatial properties.
  The `look_at` property sets the initial local rotation using the local
  position, the supplied target and +Y as up.
- A transform is local to its parent. Rendering combines each parent world
  pose with its child local pose. Scale multiplies component by component.
  Rotation is the parent quaternion times the local quaternion. The child
  offset is scaled, rotated and then translated by the parent. This model
  uses translation, rotation and scale with no shear. A grouping node
  without a transform passes its parent pose through. Detaching a child
  keeps its local values. Queries read and write those local values.

- `Vec3` holds three `f32` coordinates with zero defaults. `Quat` holds
  `x, y, z, w` with the identity as its default. In `Transform3d`, the
  fields are `position`, `rotation` and `scale`. Scale defaults to one
  on every axis. Axes form a right-handed frame with +Y up and cameras
  looking down local -Z.
- `rotation_euler(pitch, yaw, roll)` uses radians and applies roll, pitch,
  then yaw to a vector. `look_at(eye, target, up)` creates an orientation
  facing the target. It returns the identity when the direction or up
  vector cannot define the orientation. Both functions support constant
  evaluation.
- The engine provides `sin_cos(angle)` returning `SinCos(s, c)`,
  `lerp(a, b, t)` returning `a + (b - a) * t`, and `smoothstep(a, b, x)`
  returning `t * t * (3 - 2 * t)` with `t = min(1, max(0, (x - a) / (b - a)))`.
  These constant functions use `f32`. The `f64` versions are `sin_cos64`
  (returning `SinCos64`), `lerp64` and `smoothstep64`.
- Each primitive prefab adds its mesh tag, `Transform3d` and `Color`.
  In a query, the prefab name selects its mesh tag.

  | Prefab | Mesh tag | Local geometry |
  | --- | --- | --- |
  | `Cube` | `BoxMesh` | Side length 1 |
  | `Cylinder` | `CylinderMesh` | Radius 0.5 and height 1 along Y, with flat caps |
  | `Sphere` | `SphereMesh` | Radius 0.5 |
  | `Torus` | `TorusMesh` | Ring radius 0.375 and tube radius 0.125, with its axis along Y |
  | `Cone` | `ConeMesh` | Base radius 0.5 at Y = -0.5 and tip at Y = 0.5 |
  | `TriangularPrism` | `TriangularPrismMesh` | XZ triangle with vertices (-0.5, -0.5), (0.5, -0.5) and (0, 0.5), extruded from Y = -0.5 to Y = 0.5 |

  Each mesh tag on an entity with `Transform3d` draws its own shape.
  `Transform3d.scale` sets its dimensions from the local geometry.
  Curved surfaces use smooth shading. The engine chooses their tessellation
  from the projected size so the silhouette stays within about half a pixel
  of the finest shape. It can skip a mesh whose projected radius is below
  half a pixel. These choices never change components or query results.
  Shapes are white when `Color` is absent.
  `Color(r, g, b)` holds opaque sRGB bytes, all 255 by default.
### Lighting and bloom

- `DirectionalLight(color, intensity, priority, shadows, ambient, shadow_distance)`
  defaults to white, one, zero, false, 0.25 and 64. It shines down local -Z. A view chooses
  the light with the highest priority on its layers and breaks ties by
  ascending entity handle. The selected light supplies diffuse lighting
  and uniform ambient light scaled by `ambient` in linear RGB. The ambient
  level is independent of intensity and must be between zero and one.
  With an empty selection, ambient light equals the base color.
- `PointLight(color, intensity, range, priority)` defaults to white, one,
  six world units and zero. `SpotLight` adds `outer_angle_degrees`,
  `shadows` and `volumetric`, which default to 60, false and zero. Point lights emit in all
  directions and spots emit toward local -Z. Both use the world position
  and ignore transform scale. Diffuse contribution falls to zero at
  `range` using `(1 - distance² / range²)²` inside the range. Spot
  falloff interpolates between the cosines of the inner and outer
  half-angles. The inner angle is 80% of the outer angle.
- `SpotLight.volumetric` is a finite scattering strength from zero to one.
  Zero disables the beam. A view draws the first four enabled beams in
  local light selection order. Each beam adds light along the camera ray
  inside the finite cone up to the nearest opaque surface. The scattering
  approximation uses the segment midpoint and does not sample shadow maps.
  Surface lighting and shadow selection remain independent.
- `Water` draws a rectangular sheet in local XZ. Its extents are the
  absolute world X and Z scales. Displacement follows world Y.
  `shallow_color`, `deep_color` and `foam_color` default to `#48dad2`,
  `#1588b3` and `#d8fffa`. The finite fields `wave_height`, `wave_length`,
  `wave_speed` and `foam_width` default to 0.04, 2, 1 and 0.08.
  Length is positive. Height and foam width are nonnegative. Distances
  use world units. Speed advances the base phase in radians per simulation
  second. Zero foam width disables contact foam. The renderer estimates
  shallows from visible opaque depth. The same world-space wave field
  drives all views. Projected pixel size filters fine detail. Geometric
  displacement fades smoothly between four and eight wavelengths from
  the eye in the horizontal plane.
- `ParticleEmitter` draws a plume of camera-facing soft particles.
  The source follows the current world position. Absolute world Y scale
  multiplies all distances. Rotation does not change the world axes.
  `color` defaults to white. `lifetime` defaults to 4 seconds and must be
  positive. World velocities `drift_x`, `rise`, `drift_z` default to 0, 0.6,
  0 units per second. Horizontal `spread` defaults to 0.25. Initial and
  final diameters `size` and `end_size` default to 0.16 and 1. Spread and
  diameters are nonnegative. Peak `opacity` defaults to 0.45 in [0, 1].
  `duty` in [0, 1] controls emission at birth. Zero disables emission,
  one (default) is continuous and intermediate values give intermittent
  bursts. Lower values shorten bursts. Existing puffs fade during pauses.
  All numeric fields must be finite. Age depends on simulation time and
  entity identity. Current parameters apply to the entire plume. Particles
  fade in and out, respect opaque depth and render layers, and cast no
  shadows. Views may reduce density or omit subpixel particles.
- `Trail` follows the world position of its entity. It defaults to white
  `color`, 2 seconds of `lifetime`, 0.12 world units of `spacing`, and
  widths from `width` 0.1 to `end_width` 0.7. These values must be finite.
  Lifetime and spacing are positive and widths are nonnegative.
  Sampling retains up to 32 distance-spaced points per entity. A jump
  of 32 spacings or more resets the history. Points fade with age and
  expire in simulation time. A plain ribbon faces the camera. Setting
  `foam` to true spreads the ribbon horizontally and adds speed-dependent
  froth. A nearby matching sheet supplies wave displacement.
- Surfaces use `RenderLayers` and the opaque depth of each view. They
  do not write opaque depth or cast shadows. Sheets draw in ascending
  order of world center height, followed by trails. Intersecting sheets
  do not perform per-pixel sorting.

- `RenderLayers(mask: u64 = 1)` controls matching between a view and an
  object or light. A local light and a mesh must share a layer in the view.
  The renderer retains up to 256 local lights per view and up to eight
  per 32 × 32 physical-pixel tile. It orders candidates by descending
  priority, then by maximum linear light color channel times the smaller
  of one and squared range divided by squared camera distance. Stored
  entities break ties by ascending handle and precede compact copies,
  which break ties by template leaf and then by loop index.
- A view can draw shadows from the selected directional light and at most
  two shadow-enabled spots, in local light selection order. The sun
  draws shadows up to `shadow_distance` world units from the camera,
  clipped to the far distance. Two cascades end at one quarter of this
  range and at its full length. Both use the distance to the camera, so
  turning it keeps the same surfaces in range. A shorter range gives
  sharper shadows. They fade across its last 10%. A shadow
  caster shares a layer with the light and view, and may be outside the
  view. The `NoShadowCast` tag lets a mesh receive shadows while excluding
  it from all maps.
- `Bloom(color, intensity)` defaults to white and one. Put it on the same
  entity as a mesh tag to give its visible surface a halo of the specified
  color. The mesh color sets the core, which retains at least its base
  brightness multiplied by intensity clamped to one. Intensity zero
  disables the effect. The halo is filtered within each view after depth
  testing. Use a local light with bloom to illuminate surrounding objects.

```ecs
use engine;

lamp : Spatial {
    Sphere {
        position: {0, 3, 0}
        color: #ffffff
        Bloom: {color: #79ffe8, intensity: 1.5}
    }
    SpotLight {
        position: {0, 2.7, 0}
        rotation: {-90deg, 0, 0}
        color: #79ffe8
        range: 7
    }
}
```

### Windows and views

- `Window(title, width, height, clear, close_on_request)` defaults to a
  resizable window titled `RECS` at 960 × 540 logical units, RGB
  `{18, 22, 32}`, and automatic closing enabled. Width and height must be
  positive and fit in `i32`. The host applies title and size changes at
  window synchronization. A title must contain no null bytes.
- `Camera3d(fov_y_degrees, near, far)` defaults to 60°, 0.1 and 1000.
  The vertical field of view is between zero and 180 degrees, and the
  clip distances satisfy `0 < near < far`. Projection uses the physical
  pixel dimensions of its view and ignores camera scale.
- `View(x, y, width, height, order, layers, enabled)` relates a window to a
  camera. Defaults are the full window, order zero, layer mask one and
  enabled. The rectangle must fit in the normalized window with origin
  at the top left. The host rounds its bounds down to pixel coordinates
  and skips empty pixel rectangles. A higher order draws later, with an
  independent depth test and the window background in its rectangle.
  Equal orders draw by ascending camera handle.
- One camera may serve several windows. A window may have several views
  with distinct camera targets. Removing a required component keeps a
  view dormant until the component returns. Removing an endpoint entity
  removes its relation pairs through the ordinary ECS despawn rule.
- The engine validates active render parameters and reports invalid data
  as a native engine error. Mesh positions and scales must be finite.
  A mesh with a zero scale axis draws nothing. Rendered rotations must be
  finite nonzero quaternions. Light intensity must be finite and
  nonnegative. A `shadow_distance` must be finite and positive. A local light needs a finite position and a finite positive
  range. A spot angle is strictly between zero and 180 degrees. Bloom
  intensity must be between zero and sixteen, inclusive.

### Input and host boundaries

- `WindowInput` provides `focused`, `x`, `y`, `dx` and `dy` per window.
  Coordinates are logical client units. `WindowSize` provides `width`,
  `height`, `pixel_width` and `pixel_height`. These components are
  read-only in the world. The engine maintains observed snapshots.
- `key_down`, `key_pressed` and `key_released` take a physical key code
  such as `Key.Up` or `Key.Escape`. Pass a window first to read that
  window, as in `key_down(screen, Key.Up)`. With one argument, as in
  `key_down(Key.Up)`, the call reads the primary window.
- The primary window is the earliest opened window that is still open.
  Windows opened in the same synchronization follow the window query's
  traversal order. The next open window becomes primary when the host
  synchronizes the removal of the primary window.
- `mouse_down`, `mouse_pressed` and `mouse_released` take a window
  entity and a button code such as `MouseButton.Left`.
  Key and button reads return false when the selected window is absent.
  A press and a release during one host tick can both be true.
  Repeated key-down events do not produce new press edges.
- Poll the host and publish input before the tick's systems. The same
  edges and motion are visible in every periodic step of that host tick.
  Losing keyboard focus releases the window's held keys and buttons.
  `window_input(window)` and `window_size(window)` return snapshot values,
  with zeroed values for absent windows. Derivations can read the
  components to subscribe to changes.
- Synchronize native windows after `Startup` and after the tick's
  publications. Executables that can open a native window default to an
  8 ms tick period. `--tick-period` overrides this default in both real
  and virtual runs. The engine submits the resulting scene when a
  swapchain image is available, at most once per window per tick.
  Presentation is synchronized to the display. Uncovered pixels show the
  window background. Minimized windows skip presentation.
- A close request emits `WindowCloseRequested(window)` before the tick's
  scheduled work. At the end of the tick, the engine removes `Window`
  from the requesting entity if `close_on_request` still holds. A request
  can be handled in `Update` to change this flag. The last window closes
  the application normally unless a live entity has `KeepAlive`. The
  rule starts after the program has opened its first window. Several
  requests for the same window in a tick produce one event.
- A finite `--ticks` run uses virtual windows, requested sizes and neutral
  input. It initializes no display or GPU. On Linux, building an
  executable with native windows requires development files for SDL3
  3.2 or newer. Real presentation uses SDL GPU with Vulkan.

## Compilation

```text
RECS source → typed IR → ECS analysis and lowering → native code
```

### Closed-world compilation

The executable's set of component, tag and relation types is fixed at compilation. The compiler resolves their identities, sizes, alignments, field offsets and value operations for the selected target and storage layout. Generated code uses typed loads and stores, constants and calls to known routines. An internal type ID is emitted only where a lookup or dispatch needs it. Initialization and execution require no component registration or runtime type registry. Internal IDs and layouts are specific to the executable.

| Operation | Generated work | Runtime facts when needed |
| --- | --- | --- |
| `entity[Health]` | A typed alias into the resolved column and row. | Handle liveness and location, column presence and any alias check that depends on runtime identities. |
| `hp.value = value` | A typed store through the existing alias. Emit only the change tracking required by observers. Bind value cleanup to the field type. | The new value and any affected rows or dynamic subscriptions. A tracked write still counts when the value stays equal. |
| `spawn` | A known component insertion path, typed entries and a compiled template when a prefab is named. | A reserved handle, entry values, relation targets and table capacity. |
| `add` and `remove` | Typed insertion, replacement or removal. Emit only the copy, move, drop and notification work required by the affected types and observers. | Handle liveness and composition at publication, unless proven after accounting for earlier commands. Replacement writes in place. An absent removal stops after the required checks. |
| `despawn` | Use the cleanup plan for the entity's actual table and the compiled relation operations. | Handle liveness, the current row and the relations attached to the entity. |
| State transitions | Compile the hook lists and their ranks per machine and variant. | The active and requested variants, any conflicts and the number of waves. Execute the selected exit and entry lists at their defined stages. |

Pair operations bind the relation type and its constraints at compilation. Target identity, liveness and the graph check for an `acyclic` addition can depend on the current world. Runtime checks for presence, arithmetic or aliases are emitted where proof leaves an obligation. For example, `hp.value -= min(hp.value, hit.damage)` needs no underflow check because the minimum cannot exceed the value being reduced.

Omit initialization, buffers and execution code for services that whole-program effects prove unused. For example, a program that never emits an event needs no event routing or queues. Preserve argument effects and errors when removing emission of an event with no consumer.

### Tables and hot loops

Entity compositions can change during execution. A table describes a composition and its column locations. Compile known layouts and transitions ahead of time and allocate their storage as needed. For a newly encountered composition, bind its column locations and query matches once. Use compiled column construction code with fixed layouts and operations for the types present. Prepare any still-unknown migration plan once for the relevant transition and reuse it. Plans describe only the columns and value operations needed by the table or transition. A repeated migration reuses the bound plan without rediscovering type properties or comparing signatures. Relation targets are indexed world data outside table signatures.

`Movable` binds its `Position` and `Velocity` columns before the row loop. Optional column presence and other table-invariant filters are resolved at the same boundary. The loop walks contiguous slices with no per-row column lookup or allocation for traversal. Where composition is proven, the executable can address the column directly. A dynamic handle can require its table's column map. That map answers where the component is stored in the current table.

Bound the number of generated variants. Share typed kernels that accept bound columns when cloning a loop would cost more in code size or compilation time. RECS can split fields when access patterns benefit and preserve full-value and migration semantics. Use proved alignment, alias and range facts during native code generation. Apply fusion, SIMD and parallel execution when they preserve effects, errors and numerical rules. Small batches use a local path when worker dispatch would cost more.

For a compact mutable group, derive initial handles and internal relation
targets from the group's slot range and template offsets. An intact slot
requires no location entry. When an entity moves or is destroyed, record
its exceptional location or generation at publication. Resolve commands
against the state produced by preceding commands. Reuse prepared transition
plans and preserve ownership, hooks, and notifications.

Bind query columns and block representations before passing slices to typed
kernels. A read can use a constant, evaluate a proved expression, or read
a materialized column. Allocate sparse pages only for the columns touched
by mutation. Bind dense writable scans to contiguous columns. Keep location
and generation exceptions separate from component data and use them to
split scans into runs. Compute handles only when the query needs them.

## Garanties

```ecs
system A after B {}
system B after A {}
// Erreur : ordre cyclique.

query Impossible(Position, !Position)
// Erreur : requête impossible.
```

- Programs may omit ordering constraints between work items that access the same data. The result can vary with the chosen schedule. Borrow validity and publication rules apply in every schedule.
- Vérifications statiques quand possible, dynamiques sinon.
- Emprunts de composants valides, sans copie implicite ni accès à une entité périmée.
- Cycles de dérivations et rétroactions réactives refusés.
- Les réactions et handlers ne reviennent pas en arrière dans un passage ; une chaîne d’événements qui se prolonge attend donc un passage suivant. Seules les vagues de transitions sont plafonnées par publication : aucun compteur par événement, ligne réactive, dérivation ou hook.
- Le compteur de vagues repart à zéro pour chaque publication, y compris celle des hooks initiaux et celles de `Startup` / `Shutdown`. Les entrées initiales comptent pour une première vague. Une vague concerne toutes ses machines et tous ses hooks ; une demande sans changement ne crée pas de vague. La limite est vérifiée avant les sorties de la vague excédentaire. Elle borne les transitions, pas le temps total d’un tick ni les boucles écrites par le programmeur.
- La stabilisation d’une publication termine les vagues de transitions et les dérivations ; elle ne rejoue aucun système ni handler. Ceux-ci suivent leurs places fixes, phases et cadences. Un travail reporté conserve son lot ou son invalidation pour le prochain passage compatible.
- L’ordre de parcours des entités ou paires est libre, y compris en horloge virtuelle. Si le résultat dépend de cet ordre, il peut varier avec le stockage ou les optimisations. Une réduction parallèle exige le même résultat pour toutes les permutations.
- Entre producteurs ordonnés, les événements suivent les publications. Dans chaque lot, ils suivent l’ordre d’émission du parcours choisi. Par exemple, changer l’ordre d’une requête qui émet un `Hit` par ligne peut changer l’ordre des impacts.
- Toute erreur d'exécution arrête le programme avec diagnostic ; les écritures effectuées et les effets déjà publiés ne sont pas annulés.

Au démarrage : monde initial → dérivations → hooks d’entrée → `Startup`. Les réactions initiales attendent leur premier créneau dans leur phase ; celles de `Startup` s’exécutent pendant `Startup`. Les ticks passent ensuite par `Update` et les phases personnalisées ; l’arrêt normal exécute `Shutdown`.

## Objectif

Décrire le comportement du monde ; le compilateur choisit le stockage et l'exécution sans modifier ces règles.
