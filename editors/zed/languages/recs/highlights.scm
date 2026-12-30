; Base highlighting from the syntax tree. The language server refines names
; by what they resolve to (semantic tokens).

(identifier) @variable
(use_directive "use" @keyword)
(use_directive module: (identifier) @namespace)

; ----- declarations ----------------------------------------------------------

(persistent_group name: (type_identifier) @namespace)
(persistent_group scope: _ @keyword)
(persistent_selection "persist" @keyword)
(struct_declaration name: (type_identifier) @type)
(tag_declaration name: (type_identifier) @type)
(relation_declaration name: (type_identifier) @type)
(event_declaration name: (type_identifier) @type)
(projection_declaration name: (type_identifier) @type)
(query_declaration name: (type_identifier) @type)
(prefab_declaration name: (type_identifier) @type)
(mesh_declaration name: (type_identifier) @type)
(state_declaration name: (type_identifier) @enum)
(machine_declaration name: (type_identifier) @enum)
(track_declaration name: (identifier) @function)
(track_ease (identifier) @constant)
(phase_declaration name: (type_identifier) @namespace)
(entity_declaration name: (identifier) @constant)
(global_declaration kind: "const" name: (identifier) @constant)
(global_declaration kind: "mut" name: (identifier) @variable.special)
(derive_declaration name: (identifier) @variable.special)
(function_declaration name: (identifier) @function)
(system_declaration name: (identifier) @function)
(handler_name name: (identifier) @function)
(handler_declaration binding: (identifier) @variable.parameter)
(entity_handler binding: (identifier) @variable.parameter)
(parameter name: (identifier) @variable.parameter)
(prefab_parameter name: (identifier) @variable.parameter)
(hook_names (identifier) @variable.parameter)
(payload_pattern name: (identifier) @variable.parameter)
(loop_bindings binding: (identifier) @variable.parameter)
(query_term binding: (identifier) @variable.parameter)
(term_pair target: (identifier) @variable.parameter)
(scene_repetition binding: (identifier) @variable.parameter)
(let_condition name: (identifier) @variable)
(search_expression kind: _ @keyword)

(state_variant) @variant
(enum_variant) @variant
(wildcard_pattern) @variable.special
(field_identifier) @property
(relation_modifier) @attribute

; ----- types -------------------------------------------------------------------

(type_identifier) @type
(primitive_type) @type.builtin
(phase_identifier) @namespace
(order target: (identifier) @function)

; ----- expressions ---------------------------------------------------------------

(call_expression function: (identifier) @function)
(call_expression function: (field_expression field: (field_identifier) @function.method))

((call_expression function: (identifier) @function.builtin)
  (#match? @function.builtin "^(min|max|abs|clamp|sqrt|floor|fract|hash|rand01|sin|cos|tan|atan2|copy|print|println)$"))

((identifier) @variable.special
  (#eq? @variable.special "time"))

(record_expression type: (type_identifier) @constructor)
(scene_record type: (type_identifier) @constructor)
(field_initializer name: (field_identifier) @property)
(spawn_expression prefab: (type_identifier) @constructor)
(entity_declaration base: (type_identifier) @constructor)
(prefab_declaration base: (type_identifier) @constructor)
(emit_statement event: (type_identifier) @constructor)
(handler_declaration event: (type_identifier) @constructor)
(entity_handler event: (type_identifier) @constructor)
(pair relation: (type_identifier) @type)
(term_pair relation: (type_identifier) @type)
(query_term relation: (type_identifier) @type)
(world_entry key: (type_identifier) @type)
(state_path state: (type_identifier) @enum)
(change_path (identifier) @variable)

; ----- literals ---------------------------------------------------------------------

(number) @number
(color) @number
(boolean) @boolean
(string) @string
(string_content) @string
(escape_sequence) @string.escape
(interpolation "{" @punctuation.special "}" @punctuation.special)
(line_comment) @comment
(block_comment) @comment
((line_comment) @comment.doc
  (#match? @comment.doc "^///"))

; ----- keywords ------------------------------------------------------------------------

[
  "struct" "tag" "relation" "event" "const" "mut" "prefab" "mesh" "surface" "fn" "inline" "query"
  "state" "machine" "track" "private" "scope" "place" "enum" "operator" "phase" "system" "on" "derive" "let" "with" "expose"
] @keyword

[
  "in" "for" "where" "from" "by" "every" "when" "before" "after" "as" "enter" "exit" "of" "bind" "ease" "cycle"
] @keyword

[
  "if" "else" "while" "match" "return" "break" "continue" "stop"
] @keyword

[
  "emit" "transition" "despawn" "restart" "spawn" "changed"
] @keyword

["exclusive" "acyclic"] @attribute

; ----- punctuation ---------------------------------------------------------------------

[
  "=" "+=" "-=" "*=" "/=" "%=" "==" "!=" "<" "<=" ">" ">=" "+" "-" "*" "/" "%"
  "&&" "||" "!" "&" "?" "->" "=>" "|" ".."
] @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["." "," ":" ";"] @punctuation.delimiter
