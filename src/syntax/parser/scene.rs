//! Scene syntax is elaborated before name resolution. The rest of the
//! compiler sees ordinary typed declarations, pairs and spawn operations.
use super::*;
use std::rc::Rc;

mod expand;
mod values;

#[derive(Default)]
pub(super) struct Scenes {
    pub(super) roots: Vec<(usize, Rc<Scene>)>,
    spawns: Vec<(ExprId, Rc<Scene>)>,
    paths: Vec<(Name, Vec<Name>)>,
    pub(super) groups: Vec<Item>,
}

pub(super) struct Scene {
    name: Name,
    base: Option<Name>,
    params: List<Field>,
    args: Vec<ValueField>,
    entries: List<Entry>,
    children: Vec<Item>,
    aliases: Vec<Alias>,
}

#[derive(Clone, Copy)]
struct Alias {
    name: Name,
    component: Name,
    field: Option<Name>,
}

pub(super) enum Item {
    Entity(Rc<Scene>),
    With(Vec<Entry>, Vec<Item>),
    Repeat(Name, Vec<ExprId>, Vec<Item>),
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn needs_hierarchy(&self) -> bool {
        self.symbols.contains_key("ChildOf")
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

    fn word(&self, word: &str) -> bool {
        self.at(Kind::Name) && &self.source[self.current.span(self.file).range()] == word
    }

    fn known_name(&mut self, text: &'static str, span: Span) -> Name {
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

    fn fresh(&mut self, span: Span) -> Name {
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
            self.fields(decl::FieldContext::Fields)?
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
        let parsed = self.nested(|p| {
            while !p.eat(Kind::RBrace) {
                if p.scene_group_start() {
                    children.push(p.scene_group()?);
                } else if prefab && p.word("expose") && p.next.kind == Kind::Name {
                    p.bump();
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
                    if p.at(Kind::LBrace)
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
            name,
            base,
            args,
            params,
            children,
            aliases,
            entries,
        }))
    }

    fn child_base(&mut self) -> bool {
        match self.ahead(2) {
            Kind::LBrace => {
                let text = &self.source[self.next.span(self.file).range()];
                !matches!(text, "Vec3" | "Quat" | "Color")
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
            Some(self.expr()?)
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
        self.at(Kind::For) || self.word("with") && self.next.kind == Kind::Name
    }

    pub(super) fn scene_group(&mut self) -> Parsed<Item> {
        self.nested(|p| {
            let mut defaults = Vec::new();
            let repeat = if p.eat(Kind::For) {
                let var = p.name()?;
                p.require(Kind::In, "expected in before the static range")?;
                let mut values = Vec::new();
                if p.eat(Kind::LBracket) {
                    while !p.at(Kind::RBracket) {
                        values.push(p.expr()?);
                        if !p.eat(Kind::Comma) {
                            break;
                        }
                    }
                    p.require(Kind::RBracket, "expected ] after the static list")?;
                } else {
                    let start = p.bound()?;
                    p.require(Kind::Dot, "expected .. in the static range")?;
                    p.require(Kind::Dot, "expected .. in the static range")?;
                    let end = p.bound()?;
                    if end.saturating_sub(start) > 65536 {
                        return p.error(
                            "E209",
                            "static range too large",
                            "use at most 65536 iterations",
                        );
                    }
                    for value in start..end {
                        values.push(p.node(var.span, Expr::Number(Number::Generated(value))));
                    }
                }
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
            p.require(Kind::LBrace, "expected { before grouped entities")?;
            let mut children = Vec::new();
            while !p.eat(Kind::RBrace) {
                if p.scene_group_start() {
                    children.push(p.scene_group()?);
                } else {
                    let name = p.name()?;
                    let base = p.prefab_base()?;
                    children.push(Item::Entity(p.scene(name, base, List::default(), false)?));
                }
            }
            Ok(match repeat {
                Some((var, values)) => Item::Repeat(var, values, children),
                None => Item::With(defaults, children),
            })
        })
    }

    fn bound(&mut self) -> Parsed<u32> {
        if self.at(Kind::Number(Number::Integer)) {
            let token = self.bump();
            if let Ok(value) = self.source[token.span(self.file).range()].parse() {
                return Ok(value);
            }
        }
        self.expected("expected an unsigned 32-bit integer bound")
    }
}
