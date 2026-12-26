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
    reactive: std::collections::HashSet<ExprId>,
    /// The tag of each binding shared by several owners.
    shared_bindings: HashMap<(Symbol, Option<Symbol>, ExprId), Name>,
    shared: shared::Shared,
    pub roots: Vec<(usize, Rc<Scene>)>,
    pub spawns: Vec<(ExprId, Rc<Scene>)>,
    pub paths: Vec<(Name, Vec<Name>)>,
    pub groups: Vec<Item>,
    /// Expanded parent, source child name and concrete child, for editors.
    pub children: HashMap<(Symbol, Symbol), Name>,
    pub resolved: HashMap<ExprId, (ExprId, Name)>,
}

pub struct Scene {
    pub span: Span,
    pub name: Name,
    pub base: Option<Name>,
    pub params: List<Field>,
    pub args: Vec<ValueField>,
    pub entries: List<Entry>,
    pub children: Vec<Item>,
    pub aliases: Vec<Alias>,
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

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn needs_hierarchy(&self) -> bool {
        self.symbols.contains_key("ChildOf")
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

    fn scene(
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
        let mark = self.ast.entries.mark();
        let mut children = Vec::new();
        let mut aliases = Vec::new();
        let mut handlers = Vec::new();
        if self.ast.ui.is_some()
            && self.ast.persist_import.is_some()
            && let Some(pos) = args
                .iter()
                .position(|arg| arg.name.is_some_and(|n| self.is(n, "bind")))
        {
            let target = args.remove(pos).value;
            let widget = base.unwrap_or(name);
            let f = self.bound_setting(target)?;
            self.setting_control(widget, target, &f, &mut handlers, &mut children)?;
        }
        let parsed = self.nested(|p| {
            while !p.eat(Kind::RBrace) {
                if p.partial && p.at(Kind::Eof) {
                    let _ = p.expected::<()>("expected } to close the entity");
                    break;
                }
                if p.eat(Kind::On) {
                    let event = p.name()?;
                    let binding = if p.eat(Kind::LParen) {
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
        Ok(Rc::new(Scene {
            span: self.span_from(name.span.start),
            name,
            base,
            args,
            params,
            children,
            aliases,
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
                Kind::Name => self.ahead(4) == Kind::Colon,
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
            let value = self.expr()?;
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
                    defaults.push(p.scene_entry(name.span.start, WorldKey::Component(name))?);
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
