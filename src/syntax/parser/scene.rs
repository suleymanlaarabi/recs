//! Scene syntax is elaborated before name resolution. The rest of the
//! compiler sees ordinary typed declarations, pairs and spawn operations.
use super::*;
use std::rc::Rc;

mod expand;
mod settings;
mod shared;
mod ui;
mod values;

#[derive(Default)]
pub struct Scenes {
    pub(super) reactive: std::collections::HashSet<ExprId>,
    /// Whether the next record is a component of a scene entry, whose fields
    /// accept `bind`.
    pub(super) bindable: bool,
    /// The bound fields taken out of each component record. A binding of the
    /// whole component has no field.
    bound: HashMap<ExprId, Vec<(Option<Name>, ExprId)>>,
    /// The tag of each binding shared by several owners, by destination,
    /// value and the components the owner itself provides.
    shared_bindings: HashMap<(Symbol, Option<Symbol>, ExprId, Vec<Symbol>), Name>,
    /// The hidden component that holds the ancestor providing a component.
    links: HashMap<Symbol, Name>,
    /// The query that counts the entities with a component a binding reads.
    counted: HashMap<Symbol, Name>,
    /// See `index_sources`.
    known: HashMap<Symbol, Option<Name>>,
    /// The generated loops, in the order of their declarations.
    loops: Vec<expand::BindingLoop>,
    shared: shared::Shared,
    pub roots: Vec<(usize, Rc<Scene>)>,
    pub spawns: Vec<(ExprId, Rc<Scene>)>,
    /// `spawn value { ... }`, with the value.
    pub value_spawns: Vec<(ExprId, ExprId, Rc<Scene>)>,
    pub paths: Vec<(Name, Vec<Name>)>,
    pub groups: Vec<Item>,
    /// The parts of each mesh.
    pub meshes: HashMap<Symbol, Rc<[Item]>>,
    /// Identical sizes share one entry of `Ast::extents`.
    extents: HashMap<ExtentKey, u32>,
    /// Whether a prefab exposes a property of a child.
    pub exposes: bool,
    /// Expanded parent, source child name and concrete child, for editors.
    pub children: HashMap<(Symbol, Symbol), Name>,
    pub resolved: HashMap<ExprId, (ExprId, Name)>,
}

type ExtentKey = (Symbol, Symbol, Vec<(Symbol, ExprId)>);

#[derive(Clone)]
pub struct Scene {
    pub span: Span,
    pub name: Name,
    pub base: Option<Name>,
    pub params: List<Field>,
    pub args: Vec<ValueField>,
    pub entries: List<Entry>,
    pub children: Vec<Item>,
    pub aliases: Vec<Alias>,
    /// `expose label.value as text`: a property of a named child. `component`
    /// is the child and `field` its property.
    pub exposed: Vec<Alias>,
    pub handlers: Vec<SceneHandler>,
}

#[derive(Clone, Copy)]
pub struct SceneHandler {
    pub event: Name,
    pub captures: List<Field>,
    pub binding: Option<Name>,
    pub body: BlockId,
}

#[derive(Clone, Copy)]
pub struct Alias {
    pub name: Name,
    pub component: Name,
    pub field: Option<Name>,
}

#[derive(Clone)]
pub enum Item {
    Slot(Name),
    Entity(Rc<Scene>),
    With(Vec<Entry>, Vec<Item>),
    Repeat(Name, Iteration, Vec<Item>),
    /// A constant condition chooses the items at expansion.
    If(ExprId, Vec<Item>, Vec<Item>),
}

#[derive(Clone)]
pub enum Iteration {
    List(Vec<ExprId>),
    Range(ExprId, ExprId),
    Array(ExprId),
    Query {
        query: Name,
        bindings: Vec<Name>,
        key: Vec<Name>,
        order: Option<ExprId>,
    },
}

/// Whether a child is declared with this name.
fn named(items: &[Item], name: Name) -> bool {
    items.iter().any(|item| match item {
        Item::Slot(_) => false,
        Item::Entity(child) => {
            child.base.is_some() && child.name.symbol == name.symbol || named(&child.children, name)
        }
        Item::With(_, items) | Item::Repeat(_, _, items) => named(items, name),
        Item::If(_, then, otherwise) => named(then, name) || named(otherwise, name),
    })
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn needs_hierarchy(&self) -> bool {
        self.symbols.contains_key("ChildOf")
            || self.symbols.contains_key("despawn_tree")
            || self.symbols.contains_key("Visible")
            || self.symbols.contains_key("Billboard")
            // The renderer keeps the poses it interpolates between two steps.
            || (self.symbols.contains_key("Transform3d") && self.ast.has_cadence())
            || !self.scenes.groups.is_empty()
            || self
                .scenes
                .roots
                .iter()
                .any(|(_, scene)| !scene.children.is_empty())
            || self
                .scenes
                .spawns
                .iter()
                .any(|(_, scene)| !scene.children.is_empty())
    }

    pub(super) fn word(&self, word: &str) -> bool {
        self.at(Kind::Name) && &self.source[self.current.span(self.file).range()] == word
    }

    pub(super) fn known_name(&mut self, text: &'static str, span: Span) -> Name {
        let symbol = *self.symbols.entry(text).or_insert_with(|| {
            let start = super::super::engine::SOURCE
                .find(text)
                .expect("engine identifier") as u32;
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(Span {
                file: super::super::engine::file(self.file),
                start,
                end: start + text.len() as u32,
            });
            symbol
        });
        Name { symbol, span }
    }

    pub(super) fn fresh(&mut self, span: Span) -> Name {
        let placeholder = self.known_name("_", span);
        let source = self.ast.symbols[placeholder.symbol.index()];
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(source);
        Name { symbol, span }
    }

    pub(super) fn scene_target(&mut self) -> Parsed<Name> {
        let first = self.name()?;
        if !self.at(Kind::Dot) {
            return Ok(first);
        }
        let mut path = vec![first];
        while self.eat(Kind::Dot) {
            path.push(self.name()?);
        }
        let name = self.fresh(self.span_from(first.span.start));
        self.scenes.paths.push((name, path));
        Ok(name)
    }

    pub(super) fn scene_declaration(&mut self, name: Name, prefab: bool) -> Parsed<Decl> {
        let params = if prefab && self.at(Kind::LParen) {
            self.fields(decl::FieldContext::Prefab)?
        } else {
            List::default()
        };
        let base = self.prefab_base()?;
        let scene = self.scene(name, base, params, prefab)?;
        let entries = scene.entries;
        self.scenes.roots.push((self.ast.declarations.len(), scene));
        Ok(if prefab {
            Decl::Prefab {
                name,
                base,
                entries,
            }
        } else {
            Decl::Entity {
                name,
                base,
                entries,
            }
        })
    }

    /// `mesh Name(const parameters) { parts }`: a `Mesh3d` prefab whose shape
    /// comes from the parts.
    pub(super) fn mesh_declaration(&mut self) -> Parsed<Decl> {
        self.bump();
        let start = self.current.start;
        let name = self.name()?;
        let params = if self.at(Kind::LParen) {
            self.fields(decl::FieldContext::Prefab)?
        } else {
            List::default()
        };
        for param in self.ast.fields(params).to_vec() {
            if !param.constant {
                self.diagnostics.push(
                    Diagnostic::new("E209", param.name.span, "a mesh parameter must be const")
                        .help("write const before its name; entities vary by transform and color"),
                );
            }
        }
        if self.at(Kind::Colon) {
            return self.error(
                "E209",
                "a mesh has no base",
                "place the other mesh as a part of this one",
            );
        }
        let parts = &crate::syntax::engine::MESH_PARTS[7..];
        if parts.iter().any(|(part, _)| self.is(name, part)) {
            self.issue(name.span, "this name belongs to a part");
        }
        let sites = self.ast.sites.len();
        let parts = self.nested(Self::mesh_parts)?;
        // A part is geometry, not an entity.
        self.ast.sites.truncate(sites);
        let span = self.span_from(start);
        let base = Some(self.known_name("Mesh3d", name.span));
        self.scenes.meshes.insert(name.symbol, parts.into());
        self.ast.mesh_names.insert(name.symbol);
        let exposure = (base.map(|base| base.symbol), Vec::new());
        self.ast.exposures.insert(name.symbol, exposure);
        let scene = Rc::new(Scene {
            span,
            name,
            base,
            args: Vec::new(),
            params,
            children: Vec::new(),
            aliases: Vec::new(),
            exposed: Vec::new(),
            handlers: Vec::new(),
            entries: List::default(),
        });
        self.scenes.roots.push((self.ast.declarations.len(), scene));
        Ok(Decl::Prefab {
            name,
            base,
            entries: List::default(),
        })
    }

    fn mesh_parts(&mut self) -> Parsed<Vec<Item>> {
        self.require(Kind::LBrace, "expected { before the parts")?;
        let mut parts = Vec::new();
        while !self.eat(Kind::RBrace) {
            if self.partial && self.at(Kind::Eof) {
                let _ = self.expected::<()>("expected } to close the mesh");
                break;
            }
            if self.scene_group_start() {
                parts.push(self.scene_group()?);
                continue;
            }
            if !self.at(Kind::Name) {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        self.current.span(self.file),
                        "a mesh contains only parts",
                    )
                    .help("put systems, events and components on an entity or a prefab"),
                );
                self.close_block();
                break;
            }
            // Editors complete the name of a part before its block.
            let unfinished = self.partial && matches!(self.next.kind, Kind::Name | Kind::RBrace);
            let property = !unfinished
                && match self.next.kind {
                    Kind::Colon => self.ahead(2) != Kind::Name || !self.child_base(),
                    Kind::Name | Kind::RBrace => true,
                    _ => false,
                };
            if property {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        self.current.span(self.file),
                        "a mesh has no properties of its own",
                    )
                    .help("set the property on a part, or on the entity that uses the mesh"),
                );
                self.close_block();
                break;
            }
            let name = self.name()?;
            if unfinished {
                parts.push(Item::Entity(Rc::new(Scene {
                    span: name.span,
                    name,
                    base: None,
                    args: Vec::new(),
                    params: List::default(),
                    children: Vec::new(),
                    aliases: Vec::new(),
                    exposed: Vec::new(),
                    handlers: Vec::new(),
                    entries: List::default(),
                })));
                continue;
            }
            let base = self.prefab_base()?;
            let part = self.scene(name, base, List::default(), false)?;
            parts.push(Item::Entity(part));
        }
        Ok(parts)
    }

    /// Skip the rest of a block and its closing brace.
    fn close_block(&mut self) {
        let mut depth = 1;
        while depth != 0 && !self.at(Kind::Eof) {
            match self.current.kind {
                Kind::LBrace => depth += 1,
                Kind::RBrace => depth -= 1,
                _ => {}
            }
            self.bump();
        }
    }

    /// `Mesh(name: value).size`, after the name of the mesh.
    pub(super) fn mesh_extent(&mut self, mesh: Name) -> Parsed<Expr> {
        self.bump();
        let mut args = Vec::new();
        while !self.at(Kind::RParen) {
            let key = self.name()?;
            self.require(Kind::Colon, "use name: value for mesh arguments")?;
            args.push(ValueField {
                name: Some(key),
                value: self.expr()?,
            });
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.require(Kind::RParen, "expected ) after the mesh arguments")?;
        const HELP: &str = "write .size, .min or .max after the mesh arguments";
        self.require(Kind::Dot, HELP)?;
        if !["min", "max", "size"]
            .into_iter()
            .any(|word| self.word(word))
        {
            return self.expected(HELP);
        }
        let field = self.name()?;
        Ok(self.extent(Extent {
            mesh,
            args,
            field,
            value: None,
            fault: None,
        }))
    }

    fn extent(&mut self, extent: Extent) -> Expr {
        let args = extent.args.iter();
        let key = (
            extent.mesh.symbol,
            extent.field.symbol,
            args.map(|arg| (arg.name.unwrap().symbol, arg.value))
                .collect(),
        );
        let next = self.ast.extents.len() as u32;
        let index = *self.scenes.extents.entry(key).or_insert(next);
        if index == next {
            self.ast.extents.push(Extent {
                value: None,
                fault: None,
                ..extent
            });
        }
        Expr::Extent(index)
    }

    pub(super) fn scene_spawn(&mut self, start: u32, prefab: Option<Name>) -> Parsed<ExprId> {
        let name = prefab.unwrap_or_else(|| self.fresh(self.span_from(start)));
        let scene = self.scene(name, prefab, List::default(), false)?;
        let id = self.expression_node(
            start,
            Expr::Spawn {
                prefab,
                entries: scene.entries,
            },
        );
        self.scenes.spawns.push((id, scene));
        Ok(id)
    }

    pub(super) fn scene(
        &mut self,
        name: Name,
        base: Option<Name>,
        params: List<Field>,
        prefab: bool,
    ) -> Parsed<Rc<Scene>> {
        let mut args = Vec::new();
        if self.eat(Kind::LParen) {
            while !self.at(Kind::RParen) {
                let key = self.name()?;
                self.require(Kind::Colon, "use name: value for prefab arguments")?;
                args.push(ValueField {
                    name: Some(key),
                    value: self.expr()?,
                });
                if !self.eat(Kind::Comma) {
                    break;
                }
            }
            self.require(Kind::RParen, "expected ) after prefab arguments")?;
        }
        self.require(Kind::LBrace, "expected { before world entries")?;
        let at = self.previous_end;
        let mark = self.ast.entries.mark();
        let mut children = Vec::new();
        let mut aliases = Vec::new();
        let mut handlers = Vec::new();
        let parsed = self.nested(|p| {
            while !p.eat(Kind::RBrace) {
                if p.partial && p.at(Kind::Eof) {
                    let _ = p.expected::<()>("expected } to close the entity");
                    break;
                }
                if p.eat(Kind::On) {
                    let event = p.name()?;
                    let binding = if p.at(Kind::LParen) && p.next.kind == Kind::RParen {
                        p.bump();
                        p.bump();
                        None
                    } else if p.eat(Kind::LParen) {
                        let name = p.name()?;
                        p.require(Kind::RParen, "expected ) after the event binding")?;
                        Some(name)
                    } else {
                        None
                    };
                    let start = p.ast.expressions.len();
                    let body = p.block()?;
                    // Only retain parameters referenced by this handler. The event
                    // binding and self take precedence over prefab arguments.
                    let captures: Vec<_> = p
                        .ast
                        .fields(params)
                        .iter()
                        .copied()
                        .filter(|param| {
                            !p.is(param.name, "self")
                            && binding.is_none_or(|b| b.symbol != param.name.symbol)
                            && p.ast.expressions[start..].iter().any(|expr| {
                                matches!(expr.kind, Expr::Name(n) if n.symbol == param.name.symbol)
                            })
                        })
                        .collect();
                    handlers.push(SceneHandler {
                        captures: p.ast.fields.store(captures),
                        event,
                        binding,
                        body,
                    });
                } else if p.word("slot") && p.next.kind == Kind::Name {
                    p.bump();
                    let start = p.current.start;
                    let mut name = p.name()?;
                    // Slot spans are also insertion keys. Built-in slots
                    // need distinct keys even when diagnostics use the import.
                    name.span = p.raw_span_from(start);
                    children.push(Item::Slot(name));
                } else if p.scene_group_start() {
                    children.push(p.scene_group()?);
                } else if prefab && p.word("expose") && p.next.kind == Kind::Name {
                    p.bump();
                    // An alias contributes no entry until assigned. The same
                    // field merge handles required and optional exposures.
                    if p.word("optional") && p.next.kind == Kind::Name {
                        p.bump();
                    }
                    let component = p.name()?;
                    let field = if p.eat(Kind::Dot) {
                        Some(p.name()?)
                    } else {
                        None
                    };
                    let name = if p.eat(Kind::As) {
                        p.name()?
                    } else {
                        field.unwrap_or(component)
                    };
                    aliases.push(Alias {
                        name,
                        component,
                        field,
                    });
                } else if p.at(Kind::LParen) {
                    let start = p.current.start;
                    let key = p.world_key()?;
                    let entry = p.scene_entry(start, key)?;
                    p.ast.entries.push(entry);
                } else if p.at(Kind::Name) {
                    let name = p.name()?;
                    if p.ast.ui.is_some()
                        && p.ast.persist_import.is_some()
                        && p.is(name, "SettingsPanel")
                        && p.at(Kind::LParen)
                    {
                        children.push(p.settings_panel(name)?);
                    } else if p.at(Kind::LBrace)
                        && p.ast.ui.is_some()
                        && let Some((_, ty)) = [
                            ("checked", "UiChecked"),
                            ("invalid", "UiInvalid"),
                            ("hover", "UiHover"),
                            ("pressed", "UiPressed"),
                            ("focus_visible", "UiFocusVisible"),
                            ("disabled", "UiDisabled"),
                        ]
                        .into_iter()
                        .find(|(key, _)| p.is(name, key))
                    {
                        let entry = p.presentation(name, ty)?;
                        p.ast.entries.push(entry);
                    } else if p.at(Kind::LBrace)
                        || p.at(Kind::LParen)
                            && (p.next.kind == Kind::RParen || p.ahead(2) == Kind::Colon)
                    {
                        children.push(Item::Entity(p.scene(name, None, List::default(), false)?));
                    } else if p.at(Kind::Colon) && p.next.kind == Kind::Name && p.child_base() {
                        p.bump();
                        let base = p.name()?;
                        children.push(Item::Entity(p.scene(
                            name,
                            Some(base),
                            List::default(),
                            false,
                        )?));
                    } else {
                        let entry = p.scene_entry(name.span.start, WorldKey::Component(name))?;
                        p.ast.entries.push(entry);
                    }
                } else {
                    return p.expected("expected a component, child or }");
                }
            }
            Ok(())
        });
        let entries = self.ast.entries.finish(mark);
        parsed?;
        let (exposed, aliases): (Vec<_>, Vec<_>) = aliases
            .into_iter()
            .partition(|alias: &Alias| alias.field.is_some() && named(&children, alias.component));
        if prefab {
            let own = aliases.iter().map(|alias| {
                let field = alias.field.map(|field| field.symbol);
                (alias.name.symbol, alias.component.symbol, field)
            });
            let exposure = (base.map(|base| base.symbol), own.collect());
            self.ast.exposures.insert(name.symbol, exposure);
        } else if self.synthetic.is_none() {
            self.ast.sites.push(Site {
                name: name.span.start,
                at,
                base: base.unwrap_or(name).symbol,
                entries,
            });
        }
        Ok(Rc::new(Scene {
            span: self.span_from(name.span.start),
            name,
            base,
            args,
            params,
            children,
            aliases,
            exposed,
            handlers,
            entries,
        }))
    }

    fn child_base(&mut self) -> bool {
        match self.ahead(2) {
            Kind::LBrace => {
                let text = &self.source[self.next.span(self.file).range()];
                !matches!(text, "Vec3" | "Quat" | "Color" | "bind")
            }
            Kind::LParen => match self.ahead(3) {
                Kind::Name if self.ahead(4) == Kind::Colon => {
                    // `x: Lamp(arms: 3).size` is a value, not a child.
                    let mut depth = 1;
                    let mut n = 5;
                    while depth != 0 {
                        match self.ahead(n) {
                            Kind::LParen => depth += 1,
                            Kind::RParen => depth -= 1,
                            Kind::Eof => return true,
                            _ => {}
                        }
                        n += 1;
                    }
                    self.ahead(n) != Kind::Dot
                }
                Kind::RParen => self.ahead(4) == Kind::LBrace,
                _ => false,
            },
            _ => false,
        }
    }

    fn scene_entry(&mut self, start: u32, key: WorldKey) -> Parsed<Entry> {
        let value = if self.eat(Kind::Colon) {
            let value_start = self.current.start;
            let reactive = self.word("bind");
            if reactive {
                self.bump();
            }
            self.scenes.bindable = !reactive
                && (self.at(Kind::LBrace) || self.at(Kind::Name) && self.next.kind == Kind::LBrace);
            let value = self.expr();
            self.scenes.bindable = false;
            let value = value?;
            if reactive {
                self.scenes.reactive.insert(value);
            }
            if self.partial {
                self.ast
                    .scene_values
                    .insert(value, self.raw_span_from(value_start));
            }
            Some(value)
        } else {
            None
        };
        Ok(Entry {
            span: self.span_from(start),
            key,
            value,
        })
    }

    /// Whether a value is bound, or is a record with a bound field.
    pub(super) fn binds(&self, value: ExprId) -> bool {
        self.scenes.reactive.contains(&value)
            || matches!(self.ast.expression(value).kind, Expr::Record { fields, .. }
                if self.ast.values(fields).iter().any(|f| self.scenes.reactive.contains(&f.value)))
    }

    /// Consume `bind` in front of a value. A variable can have this name.
    pub(super) fn bind_prefix(&mut self) -> bool {
        let bound = self.word("bind")
            && matches!(
                self.next.kind,
                Kind::Name
                    | Kind::Number(_)
                    | Kind::Quote
                    | Kind::Hex
                    | Kind::Bang
                    | Kind::If
                    | Kind::Match
                    | Kind::LParen
                    | Kind::LBrace
                    | Kind::True
                    | Kind::False
            );
        if bound {
            self.bump();
        }
        bound
    }

    pub(super) fn mark_bound(&mut self, value: ExprId) {
        self.scenes.reactive.insert(value);
    }

    pub(super) fn scene_group_start(&self) -> bool {
        self.at(Kind::For) || self.at(Kind::If) || self.word("with") && self.next.kind == Kind::Name
    }

    fn scene_items(&mut self) -> Parsed<Vec<Item>> {
        self.require(Kind::LBrace, "expected { before grouped entities")?;
        let mut children = Vec::new();
        while !self.eat(Kind::RBrace) {
            if self.scene_group_start() {
                children.push(self.scene_group()?);
            } else {
                let name = self.name()?;
                let base = self.prefab_base()?;
                children.push(Item::Entity(self.scene(
                    name,
                    base,
                    List::default(),
                    false,
                )?));
            }
        }
        Ok(children)
    }

    pub(super) fn scene_group(&mut self) -> Parsed<Item> {
        if self.eat(Kind::If) {
            return self.nested(|p| {
                let condition = p.header_expr(false)?;
                let then = p.scene_items()?;
                let otherwise = if p.eat(Kind::Else) {
                    if p.at(Kind::If) {
                        vec![p.scene_group()?]
                    } else {
                        p.scene_items()?
                    }
                } else {
                    Vec::new()
                };
                Ok(Item::If(condition, then, otherwise))
            });
        }
        self.nested(|p| {
            let mut defaults = Vec::new();
            let repeat = if p.eat(Kind::For) {
                let var = p.name()?;
                let mut bindings = vec![var];
                while p.eat(Kind::Comma) {
                    bindings.push(p.name()?);
                }
                p.require(Kind::In, "expected in before a range or query")?;
                if bindings.len() > 1 {
                    let query = p.name()?;
                    let mut key = Vec::new();
                    if p.word("key") {
                        p.bump();
                        p.require(Kind::LParen, "expected ( before the row key")?;
                        loop {
                            key.push(p.name()?);
                            if !p.eat(Kind::Comma) {
                                break;
                            }
                        }
                        p.require(Kind::RParen, "expected ) after the row key")?;
                    }
                    let order = if p.word("order") {
                        p.bump();
                        if !p.word("by") {
                            return p.error(
                                "E207",
                                "expected by after order",
                                "use order by item.name",
                            );
                        }
                        p.bump();
                        Some(p.header_expr(false)?)
                    } else {
                        None
                    };
                    let children = p.scene_items()?;
                    return Ok(Item::Repeat(
                        var,
                        Iteration::Query {
                            query,
                            bindings,
                            key,
                            order,
                        },
                        children,
                    ));
                }
                let values = if p.eat(Kind::LBracket) {
                    let mut values = Vec::new();
                    while !p.at(Kind::RBracket) {
                        values.push(p.expr()?);
                        if !p.eat(Kind::Comma) {
                            break;
                        }
                    }
                    p.require(Kind::RBracket, "expected ] after the static list")?;
                    Iteration::List(values)
                } else {
                    let start = p.header_expr(false)?;
                    if p.eat(Kind::DotDot) {
                        Iteration::Range(start, p.header_expr(false)?)
                    } else {
                        Iteration::Array(start)
                    }
                };
                Some((var, values))
            } else {
                p.bump();
                loop {
                    let name = p.name()?;
                    let entry = p.scene_entry(name.span.start, WorldKey::Component(name))?;
                    if entry.value.is_some_and(|value| p.binds(value)) {
                        return p.error(
                            "E209",
                            "a with default cannot be bound",
                            "write the binding in the prefab or in each entity",
                        );
                    }
                    defaults.push(entry);
                    if !p.eat(Kind::Comma) {
                        break;
                    }
                }
                None
            };
            let children = p.scene_items()?;
            Ok(match repeat {
                Some((var, values)) => Item::Repeat(var, values, children),
                None => Item::With(defaults, children),
            })
        })
    }
}
