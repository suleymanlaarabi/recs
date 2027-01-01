//! `prefab<B>`: a prefab held as a value. The program is closed, so the type is
//! an enum of the prefabs that derive from `B` and that the program names as a
//! value, and `spawn value { ... }` is a `match` with one spawn for each.
use super::*;
use std::rc::Rc;

/// A `prefab<B>` once every prefab is known.
struct Accepted {
    base: Symbol,
    ty: Name,
    variants: Vec<Name>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `prefab<Base>` as a type, after the keyword.
    pub(super) fn prefab_type(&mut self) -> Parsed<Name> {
        let start = self.current.start;
        self.bump();
        self.require(Kind::Less, "expected < and the base prefab, as prefab<Spatial>")?;
        let base = self.name()?;
        self.require(Kind::Greater, "expected > after the base prefab")?;
        let span = self.span_from(start);
        if let Some(&(_, ty)) = (self.prefab_types.iter()).find(|(of, _)| *of == base.symbol) {
            return Ok(Name { span, ..ty });
        }
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(span);
        let ty = Name { symbol, span };
        self.prefab_types.push((base.symbol, ty));
        Ok(ty)
    }

    /// `spawn piece.makes { ... }`, after `spawn`.
    pub(super) fn value_spawn(&mut self, start: u32) -> Parsed<ExprId> {
        let value = self.spawned_value()?;
        let name = self.fresh(self.span_from(start));
        let scene = self.scene(name, None, List::default(), false)?;
        let id = self.expression_node(
            start,
            Expr::SpawnValue {
                value,
                entries: scene.entries,
                choices: u32::MAX,
            },
        );
        self.scenes.value_spawns.push((id, value, scene));
        Ok(id)
    }

    /// Declare the enum of each `prefab<B>` and write the spawns of each value
    /// spawn as ordinary ones, which the scenes then expand. Returns, for each
    /// of these in `scenes.spawns`, the choice that takes its errors.
    pub(super) fn expand_prefab_values(
        &mut self,
        scenes: &mut Scenes,
    ) -> HashMap<usize, (usize, usize)> {
        let mut arms = HashMap::default();
        if self.prefab_types.is_empty() && scenes.value_spawns.is_empty() {
            return arms;
        }
        let accepted = self.accepted_prefabs(scenes);
        // `spawn what {}` where `what` is not a prefab spawns the value of a
        // local.
        let declared: std::collections::HashSet<Symbol> = (self.ast.declarations.iter())
            .filter_map(|node| match node.kind {
                Decl::Prefab { name, .. } => Some(name.symbol),
                _ => None,
            })
            .collect();
        let mut values = std::mem::take(&mut scenes.value_spawns);
        if !accepted.is_empty() {
            scenes.spawns.retain(|(id, scene)| {
                let Some(base) = scene.base.filter(|base| !declared.contains(&base.symbol)) else {
                    return true;
                };
                let value = ExprId::from_index(self.ast.expressions.len());
                let (span, entries) = (base.span, scene.entries);
                self.ast.expressions.push(Node {
                    span,
                    kind: Expr::Name(base),
                });
                self.ast.expressions[id.index()].kind = Expr::SpawnValue {
                    value,
                    entries,
                    choices: u32::MAX,
                };
                values.push((*id, value, scene.clone()));
                false
            });
        }
        for (id, value, scene) in values {
            let span = self.ast.expression(id).span;
            let field = match self.ast.expression(value).kind {
                Expr::Member { field, .. } => Some(field),
                _ => None,
            };
            let bases = self.bases_of_field(field);
            let set = self.ast.spawn_choices.len();
            let mut choices = Vec::new();
            for of in &accepted {
                if !bases.is_empty() && !bases.contains(&of.ty.symbol) {
                    continue;
                }
                let mut spawns = Vec::new();
                for &prefab in &of.variants {
                    let spawned = ExprId::from_index(self.ast.expressions.len());
                    self.ast.expressions.push(Node {
                        span,
                        kind: Expr::Spawn {
                            prefab: Some(prefab),
                            entries: scene.entries,
                        },
                    });
                    let mut arm = Scene::clone(&scene);
                    arm.base = Some(prefab);
                    arms.insert(scenes.spawns.len(), (set, choices.len()));
                    scenes.spawns.push((spawned, Rc::new(arm)));
                    spawns.push(ValueArm {
                        span,
                        patterns: self.ast.patterns.store([Pattern::Variant(prefab)]),
                        value: spawned,
                    });
                }
                let matched = ExprId::from_index(self.ast.expressions.len());
                let spawns = self.ast.value_arms.store(spawns);
                self.ast.expressions.push(Node {
                    span,
                    kind: Expr::Match {
                        scrutinee: value,
                        arms: spawns,
                    },
                });
                choices.push(SpawnChoice {
                    ty: of.ty.symbol,
                    matched,
                    errors: Vec::new(),
                });
            }
            self.ast.spawn_choices.push(choices);
            if let Expr::SpawnValue { choices, .. } = &mut self.ast.expressions[id.index()].kind {
                *choices = set as u32;
            }
        }
        arms
    }

    /// The types of the struct fields with this name: a spawn of `piece.makes`
    /// only needs the prefabs that a field named `makes` accepts.
    fn bases_of_field(&self, field: Option<Name>) -> Vec<Symbol> {
        let Some(field) = field else {
            return Vec::new();
        };
        (self.ast.declarations.iter())
            .filter_map(|node| match node.kind {
                Decl::Struct { fields, .. }
                | Decl::Event { fields, .. }
                | Decl::Relation { fields, .. } => Some(fields),
                _ => None,
            })
            .flat_map(|fields| self.ast.fields(fields))
            .filter(|f| f.name.symbol == field.symbol)
            .filter(|f| {
                (self.prefab_types.iter()).any(|(_, ty)| ty.symbol == f.ty.name.symbol)
            })
            .map(|f| f.ty.name.symbol)
            .collect()
    }

    fn accepted_prefabs(&mut self, scenes: &Scenes) -> Vec<Accepted> {
        // Each prefab: its base, and whether a spawn must give an argument.
        let mut prefabs = Vec::new();
        for (index, scene) in &scenes.roots {
            if let Decl::Prefab { name, base, .. } = self.ast.declarations[*index].kind {
                let required = (self.ast.fields(scene.params).iter()).any(|p| p.default.is_none());
                prefabs.push((name, base.map(|base| base.symbol), required));
            }
        }
        // The prefabs that the program writes where a value stands.
        let mut named = HashMap::default();
        for node in &self.ast.expressions {
            if let Expr::Name(name) = node.kind {
                named.entry(name.symbol).or_insert(name.span);
            }
        }
        let types = self.prefab_types.clone();
        let mut accepted = Vec::new();
        for (base, ty) in types {
            if !prefabs.iter().any(|(name, ..)| name.symbol == base) {
                self.issue(ty.span, "prefab<B> needs a prefab as B");
                continue;
            }
            let derives = |mut at: Symbol| {
                for _ in 0..=prefabs.len() {
                    if at == base {
                        return true;
                    }
                    let parent = (prefabs.iter()).find(|(name, ..)| name.symbol == at);
                    match parent.and_then(|&(_, parent, _)| parent) {
                        Some(parent) => at = parent,
                        None => return false,
                    }
                }
                false
            };
            let mut variants = Vec::new();
            let mut refused = Vec::new();
            for &(name, _, required) in &prefabs {
                let used = named.get(&name.symbol);
                // `B` comes first: it is what a field holds before a write.
                if !derives(name.symbol) || used.is_none() && name.symbol != base {
                    continue;
                }
                if required {
                    refused.extend(used.copied());
                } else if name.symbol == base {
                    variants.insert(0, name);
                } else {
                    variants.push(name);
                }
            }
            for span in refused {
                self.issue(
                    span,
                    "a prefab used as a value needs a default for each of its parameters",
                );
            }
            if variants.is_empty() {
                self.issue(ty.span, "no prefab of this type can be used as a value");
                continue;
            }
            let list = self.ast.variants.store(variants.iter().copied());
            self.ast.declarations.push(Node {
                span: ty.span,
                kind: Decl::Enum {
                    name: ty,
                    variants: list,
                },
            });
            accepted.push(Accepted {
                base,
                ty,
                variants,
            });
        }
        accepted.sort_by_key(|of| of.base.index());
        accepted
    }
}
