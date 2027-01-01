//! `persist Relation;` keeps the pairs of a relation between numbered
//! entities: saved instances, and the static entities of the scene, whose
//! numbers come from their names.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    /// Generate the capture and the restoration of each selected relation.
    /// Returns the functions that give the entities their pairs back.
    pub(super) fn kept_relations(
        &mut self,
        anchor: Span,
        pairs: &[(Name, Name, Option<Name>)],
    ) -> Vec<Symbol> {
        if pairs.is_empty() {
            return Vec::new();
        }
        let mut applies = Vec::new();
        for (index, &(group, relation, _)) in pairs.iter().enumerate() {
            if pairs[..index]
                .iter()
                .any(|(_, name, _)| name.symbol == relation.symbol)
            {
                self.persist_error(relation.span, "duplicate persistent relation");
                continue;
            }
            applies.extend(self.kept_relation(anchor, group, relation));
        }
        applies
    }

    fn kept_relation(&mut self, anchor: Span, group: Name, relation: Name) -> Option<Symbol> {
        let fields = self.struct_fields(relation.symbol).unwrap_or_default();
        let mut saved = Saved {
            component: relation,
            buffers: Vec::new(),
            plain: fields.clone(),
            links: Vec::new(),
        };
        let refused = fields.iter().find_map(|field| {
            if field.ty.buffer {
                return Some((field.ty.span, "a saved relation cannot keep buffers"));
            }
            let mut path = vec![field.name];
            self.kept_type(&field.ty, Some((&mut path, &mut saved.links)), 0)
        });
        if let Some((span, message)) = refused {
            self.diagnostics.push(
                Diagnostic::new("E209", span, message).note(relation.span, "it is saved here"),
            );
            return None;
        }
        let mut symbols: Vec<(&'static str, Symbol)> = [
            "__KeptPair",
            "__kept_pairs",
            "__kept_written",
            "__kept_initial",
            "__kept_seen",
            "__kept_revision",
            "__kept_pack",
            "__kept_unpack",
            "__kept_scan",
            "__kept_slot",
            "__kept_merge",
            "__kept_start",
            "__kept_watch",
            "__kept_link",
            "__kept_apply",
        ]
        .map(|key| (key, self.fresh(relation.span).symbol))
        .to_vec();
        let of = |symbols: &[(&'static str, Symbol)], key| {
            symbols.iter().find(|(name, _)| *name == key).unwrap().1
        };
        symbols.push(("__Component", relation.symbol));
        let data = self.fresh(relation.span).symbol;
        symbols.push(("__Data", data));
        self.persist_template(anchor, Section::Relation.range(), &symbols);
        if fields.is_empty() {
            self.persist_template(anchor, Section::Links.range(), &symbols);
        } else {
            self.persist_template(anchor, Section::Pairs.range(), &symbols);
            self.kept_component(anchor, group, relation, &saved, relation.symbol, &symbols);
        }
        self.kept_field(group, relation, "", of(&symbols, "__kept_pairs"));
        self.kept_field(group, relation, ".set", of(&symbols, "__kept_written"));
        let revision = self.kept_declaration(of(&symbols, "__kept_revision"));
        self.ast.persist_pairs.push((relation, revision));
        Some(of(&symbols, "__kept_apply"))
    }

    /// Number the named static entities of the scene after their names, for
    /// the saved relations. Scene expansion calls this once it knows which
    /// entities are anonymous.
    pub(in crate::syntax::parser) fn number_statics(
        &mut self,
        roots: &mut [(usize, std::rc::Rc<Scene>)],
        is_prefab: impl Fn(Symbol) -> bool,
    ) {
        let Some(anchor) = (self.ast.persist_import).filter(|_| !self.ast.persist_pairs.is_empty())
        else {
            return;
        };
        let number = self.symbols["__KeptId"];
        let mut statics = Vec::new();
        for (declaration, scene) in roots {
            if !matches!(self.ast.declarations[*declaration].kind, Decl::Entity { .. }) {
                continue;
            }
            // Nothing can name an anonymous entity.
            let name = scene.name;
            if self.is(name, "_") || self.anonymous_base(&is_prefab, scene) {
                continue;
            }
            let text = &self.source[name.span.range()];
            let hash = text.bytes().fold(0x811c9dc5u32, |hash, byte| {
                (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
            });
            let id = hash | 0x8000_0000;
            statics.push((id, name));
            let value = self.node(anchor, Expr::Number(Number::Generated(id)));
            let fields = self
                .ast
                .values
                .store(vec![ValueField { name: None, value }]);
            let value = self.node(anchor, Expr::Record { ty: None, fields });
            let mut entries = self.ast.entries.get(scene.entries).to_vec();
            entries.push(Entry {
                span: name.span,
                key: WorldKey::Component(Name {
                    symbol: number,
                    span: name.span,
                }),
                value: Some(value),
            });
            let list = self.ast.entries.store(entries);
            std::rc::Rc::make_mut(scene).entries = list;
            let Decl::Entity { entries, .. } = &mut self.ast.declarations[*declaration].kind else {
                unreachable!()
            };
            *entries = list;
        }
        statics.sort_by_key(|&(id, _)| id);
        if let Some(pair) = statics.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            self.persist_error(
                pair[1].1.span,
                "two static entities have the same saved number: rename one",
            );
        }
        // system statics in Startup { static(wood, number); ... }
        let mut calls = Vec::new();
        for (id, name) in statics {
            let value = self.node(anchor, Expr::Name(name));
            let id = self.node(anchor, Expr::Number(Number::Generated(id)));
            let function = self.symbols["__kept_static"];
            let call = self.kept_call(anchor, function, vec![value, id]);
            calls.push(self.kept_statement(anchor, Stmt::Expr(call)));
        }
        let system = self.kept_body(self.symbols["__kept_statics"]);
        self.ast.blocks[system.index()].kind = self.ast.instructions.store(calls);
    }
}
