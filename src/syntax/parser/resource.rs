//! `resource Match(score: u32 = 0, lives: u32 = 3)` is what exists once: each
//! field is a variable, read and written as `Match.score`. `Match.reset()`
//! gives every field its first value again.
use super::*;

struct Member {
    group: Name,
    field: Name,
    /// The variable that holds it.
    global: Name,
    /// The declaration of that variable.
    declaration: DeclId,
    first: ExprId,
}

#[derive(Default)]
pub(super) struct Resources {
    /// Where the fields written with `bind` are named.
    pub(super) bound: std::collections::HashSet<u32>,
    groups: Vec<Name>,
    members: Vec<Member>,
    /// Stand-ins of the `Match.round` of transitions and hooks, until every
    /// resource is known.
    states: Vec<(Symbol, Name, Name)>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `resource` before a name or `enum`.
    pub(super) fn resource_word(&self) -> bool {
        self.word("resource") && matches!(self.next.kind, Kind::Name | Kind::Enum)
    }

    /// `resource Match(score: u32 = 0)`
    pub(super) fn resource(&mut self) -> Parsed<()> {
        self.bump();
        let group = self.name()?;
        if let Some(first) = (self.resources.groups.iter()).find(|g| g.symbol == group.symbol) {
            let first = first.span;
            self.diagnostics.push(
                Diagnostic::new("E202", group.span, "this resource already exists")
                    .note(first, "first declared here"),
            );
        }
        self.resources.groups.push(group);
        let fields = self.fields(decl::FieldContext::Resource)?;
        for field in self.ast.fields(fields).to_vec() {
            let first = match field.default {
                Some(value) => value,
                None if field.ty.buffer => self.node(field.name.span, Expr::Array(List::default())),
                None => {
                    self.diagnostics.push(
                        Diagnostic::new("E205", field.name.span, "this field needs a first value")
                            .help("a resource exists from the start: write score: u32 = 0"),
                    );
                    continue;
                }
            };
            // Two resources can have a field of the same name.
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(field.name.span);
            let global = Name {
                symbol,
                ..field.name
            };
            if (self.resources.members.iter()).any(|member| {
                member.group.symbol == group.symbol && member.field.symbol == field.name.symbol
            }) {
                self.diagnostics.push(Diagnostic::new(
                    "E202",
                    field.name.span,
                    "this field already exists",
                ));
            }
            self.resources.members.push(Member {
                group,
                field: field.name,
                global,
                declaration: DeclId::from_index(self.ast.declarations.len()),
                first,
            });
            let id = DeclId::from_index(self.ast.declarations.len());
            let text = |name: Name| self.source.get(name.span.range()).unwrap_or("");
            let path = format!("{}.{}", text(group), text(field.name));
            self.ast.resources.push((id, path));
            let kind = if self.resources.bound.contains(&field.name.span.start) {
                Decl::Derive {
                    name: global,
                    ty: Some(field.ty),
                    value: first,
                }
            } else {
                Decl::Global {
                    mutable: true,
                    name: global,
                    ty: Some(field.ty),
                    value: first,
                }
            };
            self.ast.declarations.push(Node {
                span: field.name.span,
                kind,
            });
        }
        Ok(())
    }

    /// The name of `Match.round` where a state is meant.
    pub(super) fn state_field(&mut self, group: Name, field: Name) -> Name {
        let stand_in = self.fresh(field.span);
        self.resources.states.push((stand_in.symbol, group, field));
        stand_in
    }

    /// Make a state of each resource field that has a transition or a hook.
    fn expand_states(&mut self) {
        let states = std::mem::take(&mut self.resources.states);
        let mut targets: HashMap<Symbol, Symbol> = HashMap::default();
        for (stand_in, group, field) in states {
            match self.resource_field(group, field) {
                Some(global) => {
                    targets.insert(stand_in, global.symbol);
                }
                None => self.diagnostics.push(Diagnostic::new(
                    "E308",
                    field.span,
                    "this resource has no such field",
                )),
            }
        }
        if targets.is_empty() {
            return;
        }
        let used: std::collections::HashSet<Symbol> = targets.values().copied().collect();
        for index in 0..self.ast.declarations.len() {
            let Decl::Global {
                name,
                ty: Some(ty),
                value,
                ..
            } = self.ast.declarations[index].kind
            else {
                continue;
            };
            if !used.contains(&name.symbol) {
                continue;
            }
            let initial = match self.ast.expression(value).kind {
                Expr::Name(variant) => Some(variant),
                Expr::Member { field, .. } => Some(field),
                _ => None,
            };
            let Some(initial) = initial else {
                self.diagnostics.push(
                    Diagnostic::new("E205", name.span, "a state starts in one variant")
                        .help("write round: Round = Ready"),
                );
                continue;
            };
            self.ast.declarations[index].kind = Decl::State { name, ty, initial };
        }
        for index in 0..self.ast.statements.len() {
            if let Stmt::Transition { state, .. } = &mut self.ast.statements[index].kind
                && let Some(&symbol) = targets.get(&state.symbol)
            {
                state.symbol = symbol;
            }
        }
        for node in &mut self.ast.declarations {
            if let Decl::Handler {
                trigger: Trigger::State { state, .. },
                ..
            } = &mut node.kind
                && let Some(&symbol) = targets.get(&state.symbol)
            {
                state.symbol = symbol;
            }
        }
    }

    /// Save the resource fields that `persist Match;` and `persist
    /// Match.score;` select, and return the other selections.
    pub(super) fn kept_resources(
        &mut self,
        selections: Vec<(Name, Name, Option<Name>)>,
    ) -> Vec<(Name, Name, Option<Name>)> {
        let mut others = Vec::new();
        for (group, resource, field) in selections {
            if !(self.resources.groups.iter()).any(|g| g.symbol == resource.symbol) {
                others.push((group, resource, field));
                continue;
            }
            let span = field.map_or(resource.span, |field| field.span);
            let members: Vec<_> = (self.resources.members.iter())
                .filter(|m| {
                    m.group.symbol == resource.symbol
                        && field.is_none_or(|field| field.symbol == m.field.symbol)
                })
                .map(|m| (m.field, m.declaration))
                .collect();
            if members.is_empty() {
                self.diagnostics.push(Diagnostic::new(
                    "E308",
                    span,
                    "this resource has no such field",
                ));
            }
            for (member, id) in members {
                let refused = match self.ast.declarations[id.index()].kind {
                    // What is bound follows what it reads.
                    Decl::Derive { .. } if field.is_none() => continue,
                    Decl::Derive { .. } => Some("a bound field is computed, not saved"),
                    Decl::State { .. } => Some("a state is not saved: select plain fields"),
                    _ => None,
                };
                if let Some(message) = refused {
                    self.diagnostics
                        .push(Diagnostic::new("E209", span, message));
                    continue;
                }
                let text = |name: Name| &self.source[name.span.range()];
                let key = format!("{}.{}.{}", text(group), text(resource), text(member));
                if (self.ast.persist.iter()).any(|saved| saved.storage_key == key) {
                    self.diagnostics.push(Diagnostic::new(
                        "E209",
                        span,
                        "duplicate persistent field",
                    ));
                    continue;
                }
                self.ast.persist.push(PersistField {
                    scope: 2,
                    group,
                    field: Name {
                        symbol: member.symbol,
                        span,
                    },
                    storage_key: key.clone(),
                    key,
                    id,
                    path: Vec::new(),
                    range: None,
                    bounds: None,
                    step: None,
                    label: None,
                    description: None,
                });
            }
        }
        others
    }

    /// The variable of `Match.score`.
    pub(super) fn resource_field(&self, group: Name, field: Name) -> Option<Name> {
        (self.resources.members.iter())
            .find(|m| m.group.symbol == group.symbol && m.field.symbol == field.symbol)
            .map(|member| member.global)
    }

    /// Give each `Match.score` its variable and each `Match.reset()` its function.
    pub(super) fn expand_resources(&mut self) {
        self.expand_states();
        if self.resources.groups.is_empty() {
            return;
        }
        let mut resets: Vec<(Name, Name)> = Vec::new();
        for index in 0..self.ast.expressions.len() {
            let Node { span, kind } = self.ast.expressions[index];
            let Expr::Member { base, field } = kind else {
                continue;
            };
            let Expr::Name(group) = self.ast.expression(base).kind else {
                continue;
            };
            if let Some(global) = self.resource_field(group, field) {
                self.ast.expressions[index].kind = Expr::Name(Name {
                    span: field.span,
                    ..global
                });
            } else if (self.resources.groups.iter()).any(|g| g.symbol == group.symbol) {
                if !self.is(field, "reset") {
                    self.diagnostics.push(Diagnostic::new(
                        "E308",
                        field.span,
                        "this resource has no such field",
                    ));
                    continue;
                }
                let known = resets.iter().find(|(g, _)| g.symbol == group.symbol);
                let function = match known {
                    Some(&(_, function)) => function,
                    None => {
                        let function = self.fresh(group.span);
                        resets.push((group, function));
                        function
                    }
                };
                self.ast.expressions[index].kind = Expr::Name(Name { span, ..function });
            }
        }
        for (group, function) in resets {
            let mut statements = Vec::new();
            for index in 0..self.resources.members.len() {
                let Member {
                    group: owner,
                    global,
                    first,
                    ..
                } = self.resources.members[index];
                // A bound field follows what it reads.
                if owner.symbol != group.symbol || self.resources.bound.contains(&global.span.start)
                {
                    continue;
                }
                let span = global.span;
                let empty = matches!(self.ast.expression(first).kind, Expr::Array(items)
                    if self.ast.args(items).is_empty());
                let state = self
                    .ast
                    .declarations
                    .iter()
                    .find_map(|node| match node.kind {
                        Decl::State { name, initial, .. } if name.symbol == global.symbol => {
                            Some(initial)
                        }
                        _ => None,
                    });
                statements.push(if let Some(variant) = state {
                    Stmt::Transition {
                        state: global,
                        variant,
                    }
                } else if empty {
                    let clear = self.known_name("clear", span);
                    Stmt::Expr(self.method(span, global, clear, List::default()))
                } else {
                    Stmt::Assign {
                        target: self.node(span, Expr::Name(global)),
                        op: Assign::Set,
                        value: first,
                    }
                });
            }
            let body = self.bind_block(group.span, statements);
            self.hide(
                group.span,
                Decl::Function {
                    name: function,
                    constant: false,
                    inline: false,
                    operator: None,
                    params: List::default(),
                    result: None,
                    body,
                },
            );
        }
    }
}
