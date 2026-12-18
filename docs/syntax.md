# RECS frontend syntax

The [RFC](rfc.md) defines the language. This grammar defines the parser entry points and precedence. Name resolution, types, effects, and ordering are checked after parsing.

## Lexical grammar

- Identifiers follow `[A-Za-z_][A-Za-z0-9_]*`. The other words shown as terminals below are reserved. Built-in types, operations and phases have ordinary identifier syntax.
- The scanner skips spaces, tabs, LF, and CRLF. A line comment starts with `//`. A non-nesting block comment starts with `/*` and ends at the first `*/`.
- A number starts with decimal digits. It can continue with a dot and more digits or with an exponent `e` or `E` followed by an optional sign and digits. The lexer preserves the source spelling for conversion.
- Suffixes attach directly. Whole numerals accept `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, and `u64`. Whole and decimal numerals accept `f32`, `f64`, `ns`, `us`, `ms`, and `s`.
- A string starts and ends with `"`. The characters after a backslash can be a backslash, quote, brace, `n`, `r`, or `t`. An unescaped `{` starts a full expression. Its matching `}` resumes string text. A literal closing brace must be escaped.

## Productions

Quoted words and characters are terminals. `[x]` is optional, `{x}` is repetition, and `list(x)` is a comma-separated list with an optional final comma. `list+(x)` requires at least one item.

```text
source       = { declaration | engine-use } EOF
engine-use   = "use" "engine" ";"
declaration  = "struct" id "(" list(field) ")"
             | "tag" id "(" ")"
             | "relation" id "(" list(field) ")" { "exclusive" | "acyclic" }
             | "event" id "(" list(typed-name) ")"
             | ("const" | "mut") binding
             | ["prefab"] id [":" id] world
             | ["inline"] ["const"] "fn" id "(" list(parameter) ")" ["->" id] block
             | "query" id query
             | "state" id "{" list+(id) "}"
             | "phase" id [cadence] orders
             | "system" id ["in" id] ["for" query] [cadence] ["when" system-condition] orders block
             | "on" id "(" id ")" ["as" id] ["in" id] ["when" header-expr] orders block
             | "on" ("enter" | "exit") variant ["as" id] orders block
             | "derive" id "=" expr ";"
             | "derive" id "for" query "{" { id "=" expr ";" } "}"
field        = typed-name ["=" expr]
typed-name   = id ":" id
parameter    = id ":" ["&" ["mut"]] id
binding      = id [":" id] "=" expr ";"
world        = "{" { key [":" record] } "}"
key          = id | pair
pair         = "(" id "," expr ")"
query        = "(" list(term) ")"
term         = [[["&" ["mut"]] id] ":"] ["!" | "?" | "changed"] (id | "(" id "," target ")")
target       = "=" path | "as" id | "_"
cadence      = "every" header-expr
orders       = { ("before" | "after") id }
variant      = id "." id

block        = "{" { statement } "}"
statement    = block | if
             | "while" header-expr block
             | "for" list+(loop-binding) "in" id block
             | "for" list+(term) block
             | ("let" | "mut") binding
             | expr [("=" | "+=" | "-=" | "*=" | "/=" | "%=") expr] ";"
             | "return" [expr] ";"
             | ("break" | "continue" | "stop") ";"
             | "emit" id "(" list(expr) ")" ";"
             | "transition" variant ";"
             | "despawn" expr ";"
loop-binding = ["&" ["mut"]] id
if           = "if" condition block ["else" (if | block)]
condition    = header-expr | "let" loop-binding "=" header-expr
             | "let" loop-binding "," loop-binding { "," loop-binding } "="
               receiver "[" id "," id { "," id } "]"
receiver     = atom { "." id | "(" list(expr) ")" }

atom         = id | number | string | "true" | "false" | "(" expr ")" | pair
             | [id] record | "spawn" [id] world
record       = "{" (list(expr) | list(id ":" expr)) "}"
postfix      = atom { "." id | "(" list(expr) ")" | "[" key "]" }
unary        = postfix | ("!" | "-" | "&" ["mut"]) unary
cast         = unary { "as" id }

change       = "changed" (path | "(" list+(path) ")")
path         = id { "." id }
```

Expression precedence, highest first, is postfix, unary, cast, `* / %`, `+ -`, `< <= > >=`, `== !=`, `&&`, and `||`. Binary operators associate left. Prefix operators nest right. The AST preserves short-circuit operators and the order of arguments.

A header expression uses the same operators. A bare `{` ends the header. Parenthesize a record used directly there. A system condition adds `change` as an atom. A `changed` query term is a filter with a separate AST representation.

The grouped receiver follows the header rule for records. The first unparenthesized access bracket starts the group. The parser requires one component name per binding and no trailing comma in either list.

Each scheduling clause appears at most once, except for `before` and `after`. A relation modifier appears at most once. A record uses a single field style. The parser retains `add` and `remove` as member calls so that resolution can check the receiver, component or pair, and arguments.

## Source and error handling

- The frontend borrows one UTF-8 source per parse. A position uses a file ID and a half-open byte range. The maximum source length is `u32::MAX` bytes.
- Only the error renderer indexes lines. Displayed columns count Unicode scalar values from one. Excerpts expand tabs to four spaces and bound the amount of source printed.
- Parsing uses current and next tokens. Successful syntax nodes, interned spellings, and variable-length lists use indexed tables. Literal fragments point into the original source.
- After an error, parsing resumes at a list, statement, block, or declaration boundary. The first 32 diagnostics are retained, followed by a limit marker when applicable. The parser reports excessively nested input rather than overflowing its stack. The 128-level budget counts active recursive productions. Flat operator chains use an iterative loop.
- `recs check <file>` currently checks syntax. Add `--emit=ast` to print the AST on stdout. Diagnostics go to stderr. Exit codes are 0 for success, 1 for an input, syntax, or output failure, and 2 for incorrect usage.

## Syntax conformity

[RFC fixtures](tests/syntax.rs) are parsed independently with their original bodies and the declarations they need. The ordering-cycle example is valid syntax and supplies a semantic rejection case. The same test checks the unchanged [main program](main.ecs).

| Case | RFC rules | Test and expected result |
| --- | --- | --- |
| S01 | [Types and expressions](rfc.md#types-et-expressions) | `preserves_precedence_associativity_and_contiguous_nested_lists` expects the operator hierarchy and independent nested argument ranges. `rejects_invalid_shapes_at_their_tokens` rejects invalid exponents and suffixes. |
| S02 | [Bodies and control flow](rfc.md#corps-et-contrôle-du-flot) | RFC fixtures and the main program cover both forms of `if let`, loops, borrowing, and statement delimiters. Syntactic errors are anchored at the first unexpected token. |
| S03 | [Components](rfc.md#composants-et-tags), [globals](rfc.md#constantes-et-état-global), [functions](rfc.md#fonctions) | RFC fixtures accept fields, defaults, globals, parameters, and typed returns. Invalid field, tag, parameter, and initializer shapes are rejected. |
| S04 | [Entities](rfc.md#entités), [prefabs](rfc.md#prefabs), [dynamic creation](rfc.md#création-dynamique) | RFC fixtures accept world entries, inheritance, spawn with or without a prefab, and separately named or positional data. Missing delimiters and mixed records are rejected. |
| S05 | [Queries](rfc.md#requêtes), [local queries](rfc.md#requêtes-locales), [change tracking](rfc.md#détection-des-changements) | RFC fixtures accept named or local loops and filter terms. Invalid filter markers and typed terms in named loops are rejected. |
| S06 | [Relations](rfc.md#relations), [relation data](rfc.md#relations-avec-données), [commands](rfc.md#modifications-structurelles) | RFC fixtures accept pairs, access and member calls. Invalid pair separators and duplicate flags are rejected. |
| S07 | [Systems](rfc.md#systèmes), [states](rfc.md#états-et-transitions), [events](rfc.md#événements), [phases](rfc.md#phases) | `parses_numeric_units_and_the_full_scheduling_clause_sequence` expects all clauses and both ordering edges in the AST. Extra, moved, and forbidden clauses are rejected. |
| S08 | [Time](rfc.md#gestion-du-temps), [reactivity](rfc.md#réactivité-automatique) | The grammar defines durations, `every` clauses, projections and change paths. Cadences use the simulation timeline. |
| S09 | [Strings and interpolation](rfc.md#corps-et-contrôle-du-flot) | `interpolations_share_the_original_source_and_decode_only_on_request` expects preserved UTF-8 spans and nested ASTs. Invalid escapes and unclosed interpolations are rejected. |
| S10 | Frontend diagnostics and CLI | `recovers_across_lists_blocks_and_declarations_and_bounds_nesting` expects ordered spans and bounded recovery. The [CLI test](tests/cli.rs) checks exit codes, UTF-8 input, streams, and deterministic output. |

## First release measurements

The comparison uses `cargo build --release` and `recs check` without a dump. Nine alternating runs were pinned to the same CPU on an Intel Core Ultra 9 185H after a warm-up. The inputs are generated from these repeated lines.

```text
Entities, after declaring Position(x: i32, y: i32):
entity_N { Position: {1, 2} }

Statements, inside system Work after mut sum = 0;:
sum += max(1, min(2, 3));
```

| 100,000 items | Median time before → after | Peak RSS before → after | Hardware cache misses before → after |
| --- | ---: | ---: | ---: |
| Entities with unique names | 29.92 → 27.99 ms | 48.07 → 43.09 MiB | 69,855 → 61,308 |
| Statements with repeated names | 26.98 → 24.72 ms | 49.39 → 46.92 MiB | 32,637 → 30,669 |

The baseline is the first functioning parser from this implementation. The comparison covers the combined changes to compact optional IDs, empty list handling, parser dispatch, and input buffer sizing. Branch misses changed from 72,713 to 73,059 for entities and from 8,600 to 8,646 for statements. The statement workload executed 2.8% more branches and used 7.5% fewer user-space cycles. The time includes process startup, reading the source, lexing, and parsing. The profiles used 1,000, 10,000, and 100,000 items. The same run checked diagnostics on files with repeated malformed fields.
