/**
 * Tree-sitter grammar for editor highlighting, outline, brackets, indentation
 * and text objects. The compiler implements the language syntax in docs/rfc.md.
 */

const PREC = {
  or: 1,
  and: 2,
  equal: 3,
  compare: 4,
  bit_or: 5,
  bit_xor: 6,
  bit_and: 7,
  shift: 8,
  add: 9,
  multiply: 10,
  cast: 11,
  unary: 12,
  postfix: 13,
};

const PRIMITIVES = ['bool', 'i8', 'i16', 'i32', 'i64', 'u8', 'u16', 'u32', 'u64', 'f32', 'f64', 'string', 'duration', 'entity', 'unit'];

const ASSIGNMENTS = ['=', '+=', '-=', '*=', '/=', '%=', '&=', '|=', '^=', '<<=', '>>='];

const commaSep = (rule) => optional(commaSep1(rule));
const commaSep1 = (rule) => seq(rule, repeat(seq(',', rule)), optional(','));

/**
 * Expressions exist in two families: the full one, and the header one used
 * after `if`, `while`, `when` and `every`, where a bare `{` starts the body.
 * Header rules are aliased to the same node names, so queries see one shape.
 */
function expressionRules(header) {
  const p = header ? '_header_' : '_';
  const call = header ? '_header_call_expression' : 'call_expression';
  const fieldAccess = header ? '_header_field_expression' : 'field_expression';
  const node = ($, base) => header ? alias($[`${p}${base}`], $[base]) : $[`${p}${base}`];
  const e = ($) => $[`${p}expression`];
  const rules = {};
  rules[`${p}expression`] = ($) =>
    choice(
      $._atom,
      node($, 'binary_expression'),
      node($, 'unary_expression'),
      node($, 'cast_expression'),
      header ? alias($[call], $.call_expression) : $[call],
      header ? alias($[fieldAccess], $.field_expression) : $[fieldAccess],
      node($, 'access_expression'),
      node($, 'index_expression'),
      node($, 'default_expression'),
      header ? $.changed_expression : $.record_expression,
      $.search_expression,
    );
  const table = [
    [PREC.or, '||'],
    [PREC.and, '&&'],
    [PREC.equal, choice('==', '!=')],
    [PREC.compare, choice('<', '<=', '>', '>=')],
    [PREC.bit_or, '|'],
    [PREC.bit_xor, '^'],
    [PREC.bit_and, '&'],
    [PREC.shift, choice('<<', '>>')],
    [PREC.add, choice('+', '-')],
    [PREC.multiply, choice('*', '/', '%')],
  ];
  rules[`${p}binary_expression`] = ($) =>
    choice(...table.map(([precedence, operator]) => prec.left(precedence, seq(field('left', e($)), field('operator', operator), field('right', e($))))));
  rules[`${p}unary_expression`] = ($) =>
    prec(PREC.unary, seq(field('operator', choice('!', '~', '-', '&', seq('&', 'mut'))), field('argument', e($))));
  rules[`${p}cast_expression`] = ($) => prec.left(PREC.cast, seq(field('value', e($)), 'as', field('type', $._type)));
  rules[call] = ($) => prec(PREC.postfix, seq(field('function', e($)), field('arguments', $.arguments)));
  rules[fieldAccess] = ($) =>
    prec(PREC.postfix, seq(field('value', e($)), '.', field('field', alias(choice($.identifier, 'first', 'any', 'count'), $.field_identifier))));
  rules[`${p}access_expression`] = ($) =>
    prec(PREC.postfix, prec.dynamic(1, seq(field('value', e($)), '[', field('key', choice($._type_name, $.generic_name, $.pair)), ']')));
  rules[`${p}index_expression`] = ($) =>
    prec(PREC.postfix, seq(field('value', e($)), '[', field('index', $._header_expression), ']'));
  // `??` follows an optional access and binds tighter than any operator.
  rules[`${p}default_expression`] = ($) =>
    prec.left(PREC.postfix, seq(field('value', e($)), '??', field('default', e($))));
  return rules;
}

module.exports = grammar({
  name: 'recs',

  extras: ($) => [/\s/, $.line_comment, $.block_comment],

  word: ($) => $.identifier,

  supertypes: ($) => [$._declaration, $._statement],
  conflicts: ($) => [
    [$.relation_declaration],[$.field_path], [$.field_path, $._type], [$._type, $.generic_name], [$.generic_name, $.query_term], [$._type_name, $.loop_bindings], [$._type_name, $.entity_declaration], [$._type_name, $._atom],
    [$.match_statement, $.match_expression], [$._arm_statement, $.match_value_arm], [$.phase_declaration], [$._type_name, $.payload_pattern, $._atom], [$.search_expression, $._atom], [$.query_term, $.state_path, $.field_path], [$.state_path, $.field_path]],

  rules: {
    source_file: ($) => repeat($._declaration),

    _declaration: ($) =>
      choice(
        $.use_directive,
        $.struct_declaration,
        $.tag_declaration,
        $.relation_declaration,
        $.exclusive_declaration,
        $.event_declaration,
        $.global_declaration,
        $.resource_declaration,
        $.persistent_group,
        $.entity_declaration,
        $.scene_repetition,
        $.scene_condition,
        $.scene_defaults,
        $.prefab_declaration,
        $.mesh_declaration,
        $.surface_declaration,
        $.function_declaration,
        $.query_declaration,
          $.track_declaration,
        $.private_declaration,
        $.enum_declaration,
        $.operator_declaration,
        $.phase_declaration,
        $.system_declaration,
        $.handler_declaration,
        $.hook_declaration,
        $.change_declaration,
      ),

    use_directive: ($) => seq('use', field('module', choice($.identifier, $.string)), ';'),

    // ----- types and names ---------------------------------------------------

    identifier: (_) => /[A-Za-z_][A-Za-z0-9_]*/,

    _type_name: ($) => alias($.identifier, $.type_identifier),

    // `Stat<Speed>`, `kit.Health`: a declaration for a name, a name of a library.
    _declared_name: ($) => prec.right(seq($._type_name, optional($.type_argument))),
    generic_name: ($) => seq($._type_name, $.type_argument),
    prefab_type: ($) => seq('prefab', '<', field('base', $._type_name), '>'),
    // A type, another instance or a field: `Pair<u32, Tween<Transform3d.scale>>`.
    type_argument: ($) => seq('<', commaSep1(choice($.primitive_type, $._type_name, $.generic_name, $.field_path)), '>'),
    field_path: ($) => seq(field('component', $._type_name), repeat1(seq('.', field('field', alias($.identifier, $.field_identifier))))),

    primitive_type: (_) => choice(...PRIMITIVES),

    _type: ($) => choice($.primitive_type, $._type_name, $.generic_name, $.field_path, $.array_type, $.buffer_type, $.prefab_type),

    buffer_type: ($) => seq('Buffer', '<', field('element', $._type), '>'),

    array_type: ($) => seq('[', field('element', $._type), ';', field('length', $._expression), ']'),

    borrow: (_) => seq('&', optional('mut')),

    // ----- components, relations, events ------------------------------------

    struct_declaration: ($) => seq('struct', field('name', $._declared_name), field('fields', $.field_list)),

    tag_declaration: ($) => seq('tag', field('name', $._declared_name), '(', ')'),

    relation_declaration: ($) =>
      seq('relation', field('name', $._declared_name), field('fields', $.field_list), repeat($.relation_modifier)),

    exclusive_declaration: ($) =>
      seq('exclusive', '(', commaSep1($._type_name), ')', ';'),
    relation_modifier: (_) => choice('exclusive', 'acyclic', 'unique'),

    event_declaration: ($) => seq('event', field('name', $._declared_name), field('fields', $.field_list)),

    field_list: ($) => seq('(', commaSep($.field_declaration), ')'),

    field_declaration: ($) =>
      seq(
        field('name', alias($.identifier, $.field_identifier)),
        ':',
        field('type', $._type),
        optional(seq('=', optional('bind'), field('default', $._expression))),
      ),

    // ----- globals ----------------------------------------------------------------

    persistent_group: ($) =>
      seq(field('scope', choice('settings', 'profile', 'save')), field('name', $._type_name),
        '{', repeat(choice(seq($.persistent_field, ','), $.persistent_selection)), optional($.persistent_field), '}'),

    persistent_selection: ($) =>
      seq('persist', $._type_name, optional(seq('.', alias($.identifier, $.field_identifier))), ';'),

    persistent_field: ($) =>
      seq(field('name', alias($.identifier, $.field_identifier)), ':', field('type', $._type),
        '=', field('default', $._expression),
        optional(seq('range', '(', $._expression, ',', $._expression, ')')),
        repeat(seq(choice('step', 'label', 'description'), '(', $._expression, ')')),
        optional(seq('renamed', '(', $.string, ')'))),

    global_declaration: ($) =>
      seq(
        field('kind', choice('const', 'mut')),
        field('name', $.identifier),
        optional($.type_argument),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
        ';',
      ),

    // `resource Match(score: u32 = 0)`: what exists once.
    resource_declaration: ($) => seq('resource', field('name', $._declared_name), field('fields', $.field_list)),

    // ----- entities and prefabs -----------------------------------------------------

    entity_declaration: ($) =>
      seq(
        field('name', choice($.identifier, alias(choice('use', 'mesh', 'track', 'private', 'resource', 'bind'), $.identifier))),
        optional(seq(':', field('base', $._type_name))),
        optional($.prefab_arguments),
        field('body', $.world_block),
      ),

    prefab_declaration: ($) =>
      seq('prefab', field('name', $._declared_name),
        optional(seq('(', commaSep($.prefab_parameter), ')')),
        optional(seq(':', field('base', $._type_name), optional($.prefab_arguments))), field('body', $.world_block)),

    mesh_declaration: ($) =>
      seq('mesh', field('name', $._type_name),
        optional(seq('(', commaSep($.prefab_parameter), ')')), field('body', $.world_block)),

    surface_declaration: ($) =>
      seq('surface', field('name', $._type_name), field('fields', $.field_list), field('body', $.block)),

    // `Lamp(arms: 5).size`
    mesh_variant: ($) => seq(field('mesh', $._type_name), '(', commaSep1($.field_initializer), ')'),

    prefab_parameter: ($) => seq(optional('const'), field('name', $.identifier), ':', field('type', $._type),
      optional(seq('=', field('default', $._expression)))),

    prefab_arguments: ($) => seq('(', choice($.identifier, commaSep($.field_initializer)), ')'),

    world_block: ($) => seq('{', repeat(choice($.world_entry, $._scene_child, $.scene_expose, $.entity_handler)), '}'),

    entity_handler: ($) => seq('on', field('event', $._type_name),
      optional(seq('(', field('binding', $.identifier), ')')), field('body', $.block)),

    _scene_child: ($) => choice($.entity_declaration, $.scene_repetition, $.scene_condition, $.scene_defaults),

    _scene_group_body: ($) => seq('{', repeat($._scene_child), '}'),

    scene_repetition: ($) => seq('for', field('binding', $.identifier), 'in',
      choice(
        seq(field('start', $._header_expression), '..', field('end', $._header_expression)),
        field('values', $._header_expression),
      ),
      $._scene_group_body),

    scene_condition: ($) => seq('if', field('condition', $._header_expression), $._scene_group_body,
      optional(seq('else', choice($._scene_group_body, $.scene_condition)))),

    scene_defaults: ($) => seq('with', commaSep1($.world_entry), $._scene_group_body),

    scene_expose: ($) => seq('expose', field('component', $._type_name),
      optional(seq('.', alias($.identifier, $.field_identifier))),
      optional(seq('as', alias($.identifier, $.field_identifier)))),

    world_entry: ($) => seq(field('key', choice($._type_name, $.generic_name, $.state_path, $.pair)),
      optional(seq(':', optional('bind'), field('value', choice($.record, $.scene_record, $._header_expression))))),

    scene_record: ($) => seq(
      field('type', alias(choice('Vec3', 'Quat', 'Color'), $.type_identifier)), field('fields', $.record)),

    pair: ($) => seq('(', field('relation', choice($._type_name, $.generic_name)), ',', field('target', $._expression), ')'),

    // ----- functions -----------------------------------------------------------------

    function_declaration: ($) =>
      seq(
        optional('inline'),
        optional('const'),
        'fn',
        field('name', $.identifier),
        optional($.type_argument),
        field('parameters', $.parameter_list),
        optional(seq('->', field('result', $._type))),
        field('body', $.block),
      ),

    operator_declaration: ($) =>
      seq(
        optional('inline'),
        optional('const'),
        'operator',
        field('operator', choice('+', '-', '*', '/', '%')),
        field('parameters', $.parameter_list),
        optional(seq('->', field('result', $._type))),
        field('body', $.block),
      ),

    parameter_list: ($) => seq('(', commaSep($.parameter), ')'),

    parameter: ($) => seq(field('name', $.identifier), ':', optional($.borrow), field('type', $._type)),

    // ----- queries -----------------------------------------------------------------

    query_declaration: ($) => seq('query', field('name', $._declared_name), field('terms', $.query_terms),
      optional(seq('{', repeat($.query_local), '}'))),

    query_local: ($) => seq('local', field('name', alias($.identifier, $.field_identifier)),
      ':', field('type', $._type), '=', field('value', $._expression), ';'),

    query_terms: ($) => seq('(', commaSep($.query_term), ')'),

    query_term: ($) =>
      seq(
        optional(seq(optional($.borrow), field('binding', $.identifier), ':')),
        optional(field('filter', choice('!', '?', 'changed'))),
        choice(
          $.state_path,
          $.field_path,
          seq(field('component', choice($._type_name, $.generic_name, $.primitive_type)), repeat(seq('of', field('relation', $._type_name)))),
          $.term_pair,
        ),
      ),

    term_pair: ($) => seq('(', field('relation', $._type_name), ',',
      choice(seq('=', field('target', $._expression)), seq('as', field('target', $.identifier)), '_',
        seq('from', field('source', choice($.identifier, '_')))), ')'),

    // ----- states and phases ------------------------------------------------------------

    // `private fn step() { }` belongs to its file.
    private_declaration: ($) =>
      seq('private', field('declaration', choice(
        $.struct_declaration, $.tag_declaration, $.relation_declaration, $.event_declaration, $.global_declaration,
        $.prefab_declaration, $.mesh_declaration, $.surface_declaration, $.function_declaration, $.query_declaration,
        $.resource_declaration, $.track_declaration, $.enum_declaration, $.phase_declaration,
        $.system_declaration))),

    // `track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth }`: a value by time.
    track_declaration: ($) =>
      seq('track', field('name', $.identifier),
        optional(seq('(', optional(seq('cycle', ':', field('cycle', $.number))), ')')),
        '->', field('type', $._type), '{', commaSep1($.track_key), '}'),

    track_key: ($) =>
      seq(field('time', $.number), ':', field('value', $._expression), optional(seq('ease', field('ease', $.track_ease)))),

    track_ease: ($) => $.identifier,

    // `enum Trip { Home, Waiting(till: entity) }`: a variant can have its own fields.
    enum_declaration: ($) =>
      seq('enum', field('name', $._type_name), '{', commaSep1($.enum_variant), '}'),

    enum_variant: ($) => seq(field('name', alias($.identifier, $.state_variant)), optional(field('fields', $.field_list))),

    state_path: ($) => seq(field('state', $._type_name), '.', field('variant', alias($.identifier, $.state_variant))),
    // `Match.round.Playing`: a variant of a resource field.
    hook_path: ($) => seq(field('resource', $._type_name), '.', field('field', $.identifier), '.', field('variant', alias($.identifier, $.state_variant))),

    phase_declaration: ($) => 
      seq('phase', field('name', $._type_name), optional(choice($.cadence, $.repetition)), repeat($.order)),

    // `phase Substep 4 times in Physics`
    repetition: ($) => seq(field('count', choice($.number, $.identifier)), 'times', 'in', field('phase', $.identifier)),

    cadence: ($) => seq('every', field('period', $._header_expression)),

    condition: ($) => seq('when', field('value', $._header_expression)),

    order: ($) => seq(choice('before', 'after'), field('target', $.identifier)),

    phase_clause: ($) => seq('in', field('phase', alias($.identifier, $.phase_identifier))),

    handler_name: ($) => seq('as', field('name', $._declared_name)),

    // ----- systems, handlers, hooks ------------------------------------------------

    system_declaration: ($) =>
      seq(
        'system',
        field('name', $.identifier),
        optional($.type_argument),
        optional($.phase_clause),
        optional(seq('for', field('rows', $.query_terms))),
        optional($.cadence),
        optional($.condition),
        repeat($.order),
        field('body', $.block),
      ),

    event_filter: ($) => seq(field('name', $.identifier), ':', field('component', $._type_name)),

    handler_declaration: ($) =>
      seq(
        'on',
        optional($.type_argument),
        choice(
          seq(
            field('event', $._declared_name),
            optional(seq(
              '(',
              choice(
                field('binding', $.identifier),
                seq(optional(seq(field('binding', $.identifier), ',')), $.event_filter, ',', $.event_filter),
              ),
              ')',
            )),
          ),
          seq(
            field('trigger', choice('enter', 'exit')),
            field('query', $._type_name),
            '(', field('binding', $.identifier), ')',
          ),
        ),
        optional($.handler_name),
        optional($.phase_clause),
        optional($.condition),
        repeat($.order),
        field('body', $.block),
      ),

    // `on changed(a, b.c) as Name`: once at the start, then after a change.
    change_declaration: ($) =>
      seq('on', 'changed', '(', commaSep1($.change_path), ')', optional($.handler_name), optional($.phase_clause),
        optional($.cadence), optional($.condition), repeat($.order), field('body', $.block)),

    hook_declaration: ($) =>
      seq('on', field('trigger', choice('enter', 'exit')), field('state', choice($.state_path, $.hook_path)), optional($.hook_names), optional($.handler_name), repeat($.order), field('body', $.block)),

    hook_names: ($) => seq('(', field('entity', $.identifier), optional(seq(',', field('payload', $.identifier))), ')'),

    // ----- statements -------------------------------------------------------------------

    block: ($) => prec(2, seq('{', repeat($._statement), '}')),

    _statement: ($) =>
      choice(
        $.block,
        $.if_statement,
        $.while_statement,
        $.match_statement,
        $.for_statement,
        $.let_statement,
        $.group_statement,
        $.return_statement,
        $.break_statement,
        $.continue_statement,
        $.stop_statement,
        $.emit_statement,
        $.transition_statement,
        $.assignment_statement,
        $.expression_statement,
      ),

    let_statement: ($) =>
      seq(
        field('kind', choice('let', 'mut')),
        field('name', $.identifier),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
        choice(';', $._otherwise),
      ),

    // `let id, &mut q = first Tills else { return; }` leaves when nothing is found.
    group_statement: ($) => seq(
      'let', choice(
        seq($.borrow, field('name', $.identifier)),
        seq(optional($.borrow), field('name', $.identifier),
          repeat1(seq(',', optional($.borrow), field('name', $.identifier)))),
      ),
      '=', field('value', $._expression), $._otherwise),

    _otherwise: ($) => prec.right(seq('else', field('alternative', $.block), optional(';'))),

    assignment_statement: ($) =>
      seq(
        field('left', $._expression),
        field('operator', choice(...ASSIGNMENTS)),
        field('right', $._expression),
        ';',
      ),

    expression_statement: ($) => seq($._expression, ';'),

    if_statement: ($) =>
      seq(
        'if',
        // `a && let x = e[A] && x.ok`: the names of a condition reach the next ones.
        choice(
          field('condition', $._header_expression),
          seq(optional(seq(field('condition', $._header_expression), '&&')), $.let_condition,
            repeat(seq('&&', $.let_condition))),
        ),
        field('consequence', $.block),
        optional(seq('else', field('alternative', choice($.block, $.if_statement)))),
      ),

    let_condition: ($) => {
      const binding = seq(optional($.borrow), field('name', $.identifier));
      return seq('let', binding, choice(
        seq('=', field('value', $._header_expression)),
        seq(repeat1(seq(',', binding)), '=', field('value', $._header_expression),
          '[', field('key', $._group_key), repeat1(seq(',', field('key', $._group_key))), ']'),
      ));
    },

    _group_key: ($) => choice($._type_name, $.state_path),

    // `for need: (Needs, as kind) from recipe`: the pairs of one source.
    from_clause: ($) => seq('from', field('source', $._header_expression)),

    where_clause: ($) => seq('where', field('condition', $._header_expression)),

    // `first Guests where g.ticket < 0 by g.index`, `count for q: Till, (In, = home)`.
    search_expression: ($) => prec.right(seq(
      field('kind', choice('first', 'any', 'count')),
      choice(field('query', $._type_name), seq('for', commaSep1($.query_term), optional($.from_clause))),
      optional($.where_clause),
      optional(seq('by', field('key', $._header_expression))),
    )),

    while_statement: ($) => seq('while', field('condition', $._header_expression), field('body', $.block)),

    match_statement: ($) =>
      prec.dynamic(1, seq('match', field('value', $._header_expression), '{', repeat($.match_arm), '}')),

    match_arm: ($) =>
      seq(
        field('pattern', $._pattern),
        repeat(seq('|', field('pattern', $._pattern))),
        '=>',
        choice(seq(field('body', $.block), optional(',')), seq(field('body', $._arm_statement), optional(','))),
      ),

    // `Waiting(&mut w)` gives the fields of a variant of a machine.
    payload_pattern: ($) => prec.dynamic(2, seq(field('variant', alias($.identifier, $.state_variant)), '(', $.borrow, field('name', $.identifier), ')')),

    _pattern: ($) => choice($.payload_pattern, alias('_', $.wildcard_pattern), $._header_expression),

    _arm_statement: ($) =>
      choice(
        alias($._arm_assignment, $.assignment_statement),
        alias($._expression, $.expression_statement),
        alias(prec.right(seq('return', optional($._expression))), $.return_statement),
        alias('break', $.break_statement),
        alias('continue', $.continue_statement),
      ),

    _arm_assignment: ($) =>
      seq(field('left', $._expression), field('operator', choice(...ASSIGNMENTS)), field('right', $._expression)),

    for_statement: ($) => seq('for', choice($.loop_bindings, seq(commaSep1($.query_term), optional($.from_clause))), optional($.where_clause), field('body', $.block)),

    loop_bindings: ($) => seq(commaSep1(choice(seq(optional($.borrow), field('binding', $.identifier)),
      seq(field('binding', $.identifier), ':', field('column', $.identifier)))), 'in',
      choice(seq(field('start', $._header_expression), '..', field('end', $._header_expression)), field('source', $._header_expression))),

    return_statement: ($) => seq('return', optional($._expression), ';'),
    break_statement: (_) => seq('break', ';'),
    continue_statement: (_) => seq('continue', ';'),
    stop_statement: (_) => seq('stop', ';'),
    emit_statement: ($) => seq('emit', field('event', $._declared_name), optional(field('fields', $.record)), ';'),
    transition_statement: ($) => seq('transition', field('target', $._expression), '->',
      field('variant', alias($.identifier, $.state_variant)), optional(field('fields', $.record)), ';'),

    // ----- expressions ------------------------------------------------------------------

    ...expressionRules(false),
    ...expressionRules(true),

    _atom: ($) =>
      choice(
        prec.dynamic(1, $.generic_name),
        alias('resource', $.identifier),$.mesh_variant,
        $.identifier,
        // The words of a search are names everywhere else.
        alias(choice('first', 'any', 'count'), $.identifier),
        $.number,
        $.color,
        $.boolean,
        $.string,
        $.parenthesized_expression,
        $.pair,
        $.array_expression,
        $.spawn_expression,
        $.if_expression,
        $.match_expression,
      ),

    if_expression: ($) =>
      seq('if', field('condition', $._header_expression),
        '{', field('consequence', $._expression), '}',
        'else', field('alternative', choice(seq('{', $._expression, '}'), $.if_expression))),

    match_expression: ($) =>
      seq('match', field('value', $._header_expression), '{', commaSep($.match_value_arm), '}'),

    match_value_arm: ($) =>
      seq(field('pattern', $._pattern), repeat(seq('|', field('pattern', $._pattern))), '=>', field('value', $._expression)),

    array_expression: ($) =>
      seq('[', optional(choice(
        commaSep1($._expression),
        seq(field('value', $._expression), ';', field('count', $._expression)),
        seq('for', field('binding', $.identifier), 'in',
          field('start', $._header_expression), '..', field('end', $._header_expression),
          '{', field('value', $._expression), '}'),
      )), ']'),

    parenthesized_expression: ($) => seq('(', $._expression, ')'),

    arguments: ($) => seq('(', commaSep($._expression), ')'),

    record_expression: ($) => prec(1, seq(optional(field('type', choice($._type_name, $.state_path))), field('fields', $.record))),

    record: ($) => seq('{', optional(seq($.record_rest, optional(','))), commaSep(choice($.field_initializer, $._field_value)), '}'),

    // `{..value, field: x}` keeps the other fields of a value.
    record_rest: ($) => seq('..', field('value', $._expression)),

    // `bind` only has a meaning in the components of a scene entry.
    _field_value: ($) => seq(optional('bind'), $._expression),

    field_initializer: ($) => seq(field('name', alias(choice($.identifier, 'first', 'any', 'count'), $.field_identifier)), ':', optional('bind'), field('value', $._expression)),

    spawn_expression: ($) => seq('spawn', optional(field('prefab', choice($._type_name, $.field_path))), field('body', $.world_block)),

    changed_expression: ($) =>
      prec.right(PREC.postfix + 1, seq('changed', choice($.change_path, seq('(', commaSep1($.change_path), ')')))),

    change_path: ($) =>
      prec.right(seq($.identifier, repeat(seq('.', alias($.identifier, $.field_identifier))))),

    boolean: (_) => choice('true', 'false'),

    number: (_) => /\d+(\.\d+)?([eE][+-]?\d+)?(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|deg|ns|us|ms|s|%)?/,

    color: (_) => /#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?/,

    string: ($) => seq('"', repeat(choice($.string_content, $.escape_sequence, $.interpolation)), token.immediate('"')),

    string_content: (_) => token.immediate(prec(1, /[^"\\{}]+/)),

    escape_sequence: (_) => token.immediate(/\\[\\"{}nrt]/),

    interpolation: ($) => seq(token.immediate('{'), $._expression, '}'),

    line_comment: (_) => token(seq('//', /[^\n\r]*/)),

    block_comment: (_) => token(seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/')),
  },
});
