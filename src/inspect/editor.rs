//! `recs run --inspect`: a panel over the game that shows, edits, adds and
//! removes the components of its entities. The panel is `editor.ecs`. This file
//! writes the functions that name the components of the program. They are
//! ordinary RECS code, so edits publish like those of any system.
use crate::ir::{DeclarationKind, Engine, FieldId, Hir, Known, StaticKey, Type, integer_bounds};
use crate::source::{Diagnostic, FileId, Program, Source, render_diagnostics};
use crate::syntax::ast::{Ast, Decl, DeclId, Name};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::ops::Range;

mod saved;
pub(super) use saved::{Facts, Said, Saved, Shape};

/// How the type of a prefab held as a value starts.
const PREFAB: &str = "prefab<";
const PANEL: &str = include_str!("editor.ecs");
const FLOATING: &str = include_str!("floating.ecs");
/// Engine components that the panel edits on the entities of the program. It
/// neither adds nor removes them: the compiler relies on where they are.
const SHARED: [&str; 6] = [
    "Transform3d",
    "Color",
    "Visible",
    "Camera3d",
    "DirectionalLight",
    "PointLight",
];
/// What stays on the entities of an edited scene.
const ESSENTIAL: [&str; 4] = ["Transform3d", "Window", "Camera3d", "CameraCanvas"];
/// The prefab of an entity of the engine, by what it holds.
const PARTS: [(&str, &str); 17] = [
    ("Camera3d", "Camera3d"),
    ("DirectionalLight", "DirectionalLight"),
    ("BoxMesh", "Cube"),
    ("CylinderMesh", "Cylinder"),
    ("SphereMesh", "Sphere"),
    ("TorusMesh", "Torus"),
    ("ConeMesh", "Cone"),
    ("TriangularPrismMesh", "TriangularPrism"),
    ("MeshData", "Mesh"),
    ("Window", "Window"),
    ("PointLight", "PointLight"),
    ("SpotLight", "SpotLight"),
    ("Text3d", "Text3d"),
    ("Fog", "Fog"),
    ("UiRoot", "Interface"),
    ("UiText", "Text"),
    ("UiNode", "Node"),
];
/// The tag of the entities of a prefab starts with this.
const MADE: &str = "__Made_";
/// What `recs edit` adds to each entity written in the source.
pub(super) const SITE: &str = "__Site";
/// Longer arrays show their length.
const ITEMS: u32 = 16;
/// Named entities shown by their name.
const LABELS: usize = 256;
/// The bits of a key that hold the field. The others hold the component.
const FIELD_BITS: u32 = 12;

/// One value of a component, and the cell that shows it. Leaves with an axis
/// share the row of their neighbors with the same label.
#[derive(Clone)]
struct Leaf {
    path: String,
    ty: Type,
    frozen: bool,
    label: String,
    axis: String,
    /// The path leads to a rotation. This is its pitch, yaw or roll.
    turn: bool,
    /// The last channel of the color at this path.
    tint: Option<String>,
    /// The variants of a state of a resource, which changes by transition.
    states: Vec<String>,
}

struct Kind {
    name: String,
    /// What the generated code writes for it.
    code: String,
    record: bool,
    leaves: Vec<Leaf>,
    lists: Vec<List>,
    /// The program declares it, and the compiler does not depend on its place.
    movable: bool,
    /// The value before any edit, when one can be written.
    blank: Option<String>,
    /// What it holds, in a few words.
    summary: String,
    /// A resource. Its code stands for its value.
    resource: bool,
    /// What an enum of entities can be. Empty for the other components.
    variants: Vec<Variant>,
    /// Its declaration, unless it is a resource.
    id: Option<DeclId>,
}

impl Kind {
    /// Where its fields are in the generated code.
    fn base(&self) -> &str {
        if self.resource { &self.code } else { "__c" }
    }

    /// The parameter of the functions that read it.
    fn input(&self) -> String {
        if self.resource {
            return String::new();
        }
        format!("__c: {}{}", self.borrow(), self.code)
    }

    /// How a function takes it. In a type, the name of an enum without fields
    /// is its value.
    fn borrow(&self) -> &'static str {
        let value = self.leaves.is_empty() && !self.variants.is_empty();
        if self.record && !value { "&" } else { "" }
    }
}

/// A variant of an enum of entities. It changes through a transition.
struct Variant {
    name: String,
    /// Its fields, among the leaves of the component.
    leaves: Range<usize>,
    fields: Vec<(String, Type)>,
    /// What follows its name to make a value, when one can be written.
    blank: Option<String>,
}

/// The buffer or the long array at a leaf, shown on its own.
struct List {
    leaf: usize,
    /// The field of the first leaf of an item, in a key.
    first: usize,
    items: Vec<Leaf>,
    /// The number of items, unless it changes.
    length: Option<u32>,
    /// A new item, when one can be written.
    blank: Option<String>,
}

/// Link the panel to the program.
pub fn panel(program: &mut Program) -> Result<(), String> {
    link(program, FLOATING, None).map(|_| ())
}

/// Link the inspector, placed on the screen by `shell`. With the `facts` of an
/// edited scene, it can change every component and tells how to write them.
pub(super) fn link(
    program: &mut Program,
    shell: &str,
    facts: Option<&Said>,
) -> Result<Vec<Saved>, String> {
    let (text, edits, saved) = {
        let source = program.source(FileId(0));
        let failure = |diagnostics: Vec<Diagnostic>| {
            let mut out = String::new();
            render_diagnostics(&mut out, &source, &diagnostics).unwrap();
            out
        };
        let ast = crate::parse_compact(&source).map_err(failure)?;
        let hir = crate::lower_compact(&source).map_err(failure)?;
        // The HIR has no spelling for the fields of the engine.
        let spelling = |name: Name| ast.spelling(&source, name.symbol).unwrap_or("");
        let code = |name: Name| {
            let code = ast.private_path(name.symbol);
            code.unwrap_or_else(|| spelling(name).into())
        };
        let mut fields = HashMap::new();
        let mut prefabs = HashMap::new();
        for (_, node) in ast.declarations() {
            match node.kind {
                Decl::Struct { name, fields: list } => {
                    let names = ast.fields(list).iter().map(|field| spelling(field.name));
                    fields.insert(code(name), names.collect());
                }
                // `prefab<Base>`: its values are the names of prefabs.
                Decl::Enum { name, variants } if spelling(name).starts_with(PREFAB) => {
                    let names = ast.variants(variants).iter().map(|&name| code(name));
                    prefabs.insert(spelling(name), names.collect());
                }
                _ => {}
            }
        }
        let machines = (ast.machines.iter())
            .map(|machine| code(machine.name))
            .collect();
        let mut privates: HashMap<_, _> = (ast.privates.iter())
            .filter_map(|&symbol| {
                let start = ast.symbols[symbol.index()].start;
                Some((start, ast.private_path(symbol)?))
            })
            .collect();
        for (_, node) in ast.declarations() {
            let Decl::Enum { name, .. } = node.kind else {
                continue;
            };
            let Some(base) = spelling(name).strip_prefix(PREFAB) else {
                continue;
            };
            let base = base.trim_end_matches('>').trim();
            let hidden = (ast.privates.iter())
                .find(|symbol| ast.spelling(&source, **symbol) == Some(base))
                .and_then(|&symbol| ast.private_path(symbol));
            if let Some(hidden) = hidden {
                privates.insert(name.span.start, format!("{PREFAB}{hidden}>"));
            }
        }
        let resources = resources(&ast, &hir, &source);
        let (made, mut edits) = made(&ast, &source);
        let (text, screen, saved) = Writer {
            hir: &hir,
            source: &source,
            fields,
            prefabs,
            machines,
            privates,
            resources,
            made,
            facts,
        }
        .write(shell)?;
        if let Some((range, name)) = screen {
            edits.push((range, name.into()));
        }
        edits.sort_by_key(|(range, _)| range.start);
        (text, edits, saved)
    };
    for (range, part) in edits.into_iter().rev() {
        program.rewrite(range, &part);
    }
    program.link_generated("inspector.ecs", &text)?;
    Ok(saved)
}

/// A field of a resource: its name, its variable, the variants of a state, and
/// whether it follows an expression.
type Held<'a> = (&'a str, DeclId, Vec<String>, bool);

/// The public resources of the program with their fields.
fn resources<'a>(
    ast: &'a Ast<'_>,
    hir: &Hir,
    source: &Source<'_>,
) -> Vec<(&'a str, Vec<Held<'a>>)> {
    let hidden: BTreeSet<_> = (ast.privates.iter())
        .filter_map(|&symbol| ast.spelling(source, symbol))
        .collect();
    let mut found: Vec<(&str, Vec<Held>)> = Vec::new();
    for (id, path) in ast.grouped() {
        let Some((group, field)) = path.split_once('.') else {
            continue;
        };
        if group.starts_with("__") || field.starts_with("__") || hidden.contains(group) {
            continue;
        }
        // What a save holds: the field of a resource, which has its own line, or
        // the table of the entities of a prefab.
        if field.contains('.') || ast.kept_tables.contains(&id) {
            continue;
        }
        let kind = ast.declaration(id).kind;
        let bound = matches!(kind, Decl::Derive { .. });
        let mut states = Vec::new();
        if let Decl::State { ty, .. } = kind {
            for (_, node) in ast.declarations() {
                if let Decl::Enum { name, variants } = node.kind
                    && name.symbol == ty.name.symbol
                {
                    let names = ast.variants(variants).iter();
                    states = names
                        .filter_map(|name| ast.spelling(source, name.symbol))
                        .map(str::to_owned)
                        .collect();
                }
            }
        } else if hir.declarations[id.index()].result.is_none() {
            continue;
        }
        match found.iter_mut().find(|(name, _)| *name == group) {
            Some((_, fields)) => fields.push((field, id, states, bound)),
            None => found.push((group, vec![(field, id, states, bound)])),
        }
    }
    found
}

/// The prefabs of the program that are not interface, the most derived first,
/// and the edits that tag what each one makes.
fn made(ast: &Ast<'_>, source: &Source<'_>) -> (Vec<String>, Vec<(Range<usize>, String)>) {
    let mut bases = HashMap::new();
    for (_, node) in ast.declarations() {
        if let Decl::Prefab { name, base, .. } = node.kind {
            bases.insert(name.symbol, (name, base));
        }
    }
    let mut depths: BTreeMap<String, usize> = BTreeMap::new();
    for &(name, _) in bases.values() {
        let mut depth = 0;
        let mut at = name.symbol;
        let mut root = name.symbol;
        while let Some(&(_, base)) = bases.get(&at) {
            root = at;
            let Some(base) = base.filter(|_| depth < bases.len()) else {
                break;
            };
            at = base.symbol;
            depth += 1;
        }
        let text = ast.spelling(source, name.symbol).unwrap_or("");
        let own = source.text().get(name.span.range()) == Some(text);
        if own && !text.starts_with("__") && ast.spelling(source, root) != Some("Node") {
            let known = depths.entry(text.into()).or_default();
            *known = depth.max(*known);
        }
    }
    let mut edits = Vec::new();
    super::control::marks(
        source.text(),
        &crate::syntax::tokens(source),
        0,
        &mut |at, name| {
            if depths.contains_key(name) {
                edits.push((at..at, format!(" {MADE}{name} ")));
            }
        },
    );
    let mut names: Vec<_> = depths.into_iter().collect();
    names.sort_by_key(|(_, depth)| std::cmp::Reverse(*depth));
    (names.into_iter().map(|(name, _)| name).collect(), edits)
}

/// The name of the first window of the program, and the edit that gives it one.
#[allow(clippy::type_complexity)]
pub(super) fn window<'a>(
    hir: &Hir,
    source: &Source<'a>,
) -> Option<(&'a str, Option<(Range<usize>, &'static str)>)> {
    let fields = HashMap::new();
    let (name, edit) = Writer {
        hir,
        source,
        fields,
        prefabs: HashMap::new(),
        machines: BTreeSet::new(),
        resources: Vec::new(),
        made: Vec::new(),
        facts: None,
        privates: HashMap::new(),
    }
    .window()?;
    // The text belongs to the source, which outlives the writer.
    let at = name.as_ptr() as usize;
    let text = source.text();
    let start = at.wrapping_sub(text.as_ptr() as usize);
    Some((
        text.get(start..start + name.len())
            .unwrap_or("__insp_screen"),
        edit,
    ))
}

struct Writer<'a> {
    hir: &'a Hir,
    source: &'a Source<'a>,
    /// The names of the fields, by the code of their record.
    fields: HashMap<String, Vec<&'a str>>,
    /// The prefabs that each `prefab<Base>` accepts, in the order of its values.
    prefabs: HashMap<&'a str, Vec<String>>,
    /// The enums of entities.
    machines: BTreeSet<String>,
    /// What the generated code writes for a private name, by its place.
    privates: HashMap<u32, String>,
    resources: Vec<(&'a str, Vec<Held<'a>>)>,
    /// The prefabs that have a tag, the most derived first.
    made: Vec<String>,
    /// What the source of an edited scene says of its entities.
    facts: Option<&'a Said>,
}

impl<'a> Writer<'a> {
    fn name(&self, id: DeclId) -> &'a str {
        match self.hir.library_names.get(&id.index()) {
            Some(name) => name,
            None => self.hir.declarations[id.index()]
                .name
                .and_then(|span| self.source.text().get(span.range()))
                .unwrap_or(""),
        }
    }

    /// The name of a declaration in the generated code.
    fn code(&self, id: DeclId) -> &str {
        let name = self.hir.declarations[id.index()].name;
        (name.filter(|_| !self.hir.library_names.contains_key(&id.index())))
            .and_then(|span| self.privates.get(&span.start))
            .map_or_else(|| self.name(id), |code| code)
    }

    /// A path with the private enums of its indices by their name.
    fn readable(&self, path: &str) -> String {
        let mut path = path.to_owned();
        for (&start, code) in &self.privates {
            let text = &self.source.text()[start as usize..];
            let end = text.find(|c: char| c != '_' && !c.is_alphanumeric());
            let name = &text[..end.unwrap_or(text.len())];
            path = path.replace(&format!("[{code}."), &format!("[{name}."));
        }
        path
    }

    #[allow(clippy::type_complexity)]
    fn write(
        &self,
        shell: &str,
    ) -> Result<(String, Option<(Range<usize>, &'static str)>, Vec<Saved>), String> {
        let kinds = self.kinds();
        let mut listed: Vec<usize> = (0..kinds.len())
            .filter(|&k| kinds[k].resource || kinds[k].movable || !self.shared(&kinds[k]))
            .collect();
        listed.sort_by_key(|&k| {
            let kind = &kinds[k];
            (kind.resource, kind.code != SITE, kind.name.to_lowercase())
        });
        let total = listed.len();
        let held = listed.iter().filter(|&&k| kinds[k].resource).count();
        let (window, named) = self
            .window()
            .ok_or("recs: --inspect: the program needs a Window in its scene")?;
        let mut out = format!("{PANEL}\n{shell}")
            .replace("@SCREEN@", window)
            .replace("@KINDS@", &total.to_string())
            .replace("@RESOURCES@", &(total - held).to_string())
            .replace(
                "@WORLD@",
                if total > 0 && held == total {
                    "true"
                } else {
                    "false"
                },
            );
        self.lists(&mut out, &kinds, &listed);
        let all = listed.clone();
        listed.truncate(total - held);
        self.labels(&mut out, &kinds, &listed);
        self.places(&mut out);
        // An array is never empty.
        let count = kinds.len().max(1);
        writeln!(
            out,
            "resource __InspectorShut(kinds: [bool; {count}] = [false; {count}])"
        )
        .unwrap();
        self.details(&mut out, &kinds, &all);
        self.items(&mut out, &kinds);
        self.edits(&mut out, &kinds);
        self.enums(&mut out, &kinds);
        let saved = (self.facts).map_or(Vec::new(), |said| {
            self.groups(&mut out, &kinds, &all, said);
            self.saved(&mut out, &kinds, &said.facts)
        });
        Ok((out, named, saved))
    }

    /// A shared component says nothing about the entity: most have it.
    fn shared(&self, kind: &Kind) -> bool {
        SHARED[..3].contains(&&*kind.name) || kind.name == "PointLight"
    }

    /// The first window of the scene, and the text that names it when the
    /// program does not.
    fn window(&self) -> Option<(&'a str, Option<(Range<usize>, &'static str)>)> {
        let window = self.hir.engine.as_ref()?.id(Known::Window)?;
        let found = self
            .hir
            .declarations
            .iter()
            .enumerate()
            .find(|(index, entity)| {
                let entries = entity.initial_entries.clone();
                let entries =
                    &self.hir.initial_entries[entries.start as usize..entries.end as usize];
                matches!(
                    self.hir.declaration_info[*index].kind,
                    DeclarationKind::Entity
                ) && entries
                    .iter()
                    .any(|e| e.key == StaticKey::Component(window))
            });
        let range = found?.1.name?.range();
        let name = self.source.text().get(range.clone())?;
        // `Window {}` has the name of its prefab.
        let prefab = |text: &str| {
            let mut words = text.split_whitespace();
            words.next() == Some("prefab")
                && words.next().is_some_and(|word| {
                    word.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        == Some(name)
                })
        };
        Some(if name == "_" {
            ("__insp_screen", Some((range, "__insp_screen")))
        } else if name == "Window" || self.source.text().lines().any(prefab) {
            let at = range.start;
            ("__insp_screen", Some((at..at, "__insp_screen : ")))
        } else {
            (name, None)
        })
    }

    fn kinds(&self) -> Vec<Kind> {
        let hir = self.hir;
        let mut kinds = Vec::new();
        for (index, info) in hir.declaration_info.iter().enumerate() {
            let id = DeclId::from_index(index);
            let record = matches!(info.kind, DeclarationKind::Component);
            if !record && !matches!(info.kind, DeclarationKind::Tag) {
                continue;
            }
            let name = self.name(id);
            let library = hir.library_names.contains_key(&index);
            if matches!(name, "" | "_")
                || (name.starts_with("__") && name != SITE)
                || (library && !SHARED.contains(&name) && !(self.facts.is_some() && placed(name)))
                || !Engine::can_have_component(hir, id)
            {
                continue;
            }
            let bindings = hir.engine.iter().flat_map(|engine| &engine.bindings);
            let bound: Vec<_> = bindings
                .filter(|b| b.component == id)
                .map(|b| b.field)
                .collect();
            let mut leaves = Vec::new();
            self.leaves("", Type::Record(id), &bound, &mut leaves);
            leaves.truncate((1 << FIELD_BITS) - 1);
            let variants = self.variants(id, &mut leaves);
            let lists = if variants.is_empty() {
                self.long(&leaves)
            } else {
                Vec::new()
            };
            let ignored = hir
                .engine
                .as_ref()
                .is_none_or(|engine| engine.ignores(hir, id));
            let mut names: Vec<&str> = variants.iter().map(|v| &*v.name).collect();
            if names.is_empty() {
                let fields = self.fields.get(self.code(id));
                let fields = fields.into_iter().flatten();
                names.extend(fields.filter(|name| !name.starts_with("__")));
            }
            let summary = if record {
                names.join(", ")
            } else {
                "tag".into()
            };
            let blank = if !variants.is_empty() {
                (variants.iter())
                    .find_map(|v| {
                        Some(format!(
                            "{}.{} {}",
                            self.code(id),
                            v.name,
                            v.blank.as_ref()?
                        ))
                    })
                    .map(|value| value.trim_end().into())
            } else if record {
                self.blank(Type::Record(id))
            } else {
                Some(String::new())
            };
            if name == SITE {
                // Every entity of an edited scene, so all of them can change.
                kinds.push(Kind {
                    name: "Scene".into(),
                    code: SITE.into(),
                    record: true,
                    leaves: Vec::new(),
                    lists: Vec::new(),
                    movable: false,
                    blank: None,
                    summary: String::new(),
                    resource: false,
                    variants: Vec::new(),
                    id: None,
                });
                continue;
            }
            kinds.push(Kind {
                name: name.into(),
                code: self.code(id).into(),
                record,
                leaves,
                lists,
                // The compiler folds nothing of an edited scene.
                movable: if self.facts.is_some() {
                    !ESSENTIAL.contains(&name)
                } else {
                    !library && ignored
                } && bound.is_empty(),
                blank,
                summary,
                resource: false,
                variants,
                id: Some(id),
            });
        }
        for (group, held) in &self.resources {
            let mut leaves = Vec::new();
            for (field, id, states, bound) in held {
                let from = leaves.len();
                if states.is_empty() {
                    let ty = self.hir.declarations[id.index()].result.unwrap();
                    self.leaves(field, ty, &[], &mut leaves);
                } else {
                    leaves.push(Leaf {
                        path: (*field).into(),
                        ty: Type::Unit,
                        frozen: false,
                        label: (*field).into(),
                        axis: String::new(),
                        turn: false,
                        tint: None,
                        states: states.clone(),
                    });
                }
                if *bound {
                    leaves[from..]
                        .iter_mut()
                        .for_each(|leaf| leaf.frozen = true);
                }
            }
            leaves.truncate((1 << FIELD_BITS) - 1);
            kinds.push(Kind {
                name: (*group).into(),
                code: (*group).into(),
                record: true,
                lists: self.long(&leaves),
                leaves,
                movable: false,
                blank: None,
                summary: String::new(),
                resource: true,
                variants: Vec::new(),
                id: None,
            });
        }
        kinds
    }

    /// The buffers and the long arrays among the leaves.
    fn long(&self, leaves: &[Leaf]) -> Vec<List> {
        let mut lists = Vec::new();
        let mut first = leaves.len() + 1;
        for (at, leaf) in leaves.iter().enumerate().filter(|(_, leaf)| !leaf.frozen) {
            let (Type::Buffer(shape) | Type::Array(shape)) = leaf.ty else {
                continue;
            };
            let array = &self.hir.arrays[shape.index()];
            let mut items = Vec::new();
            self.leaves("", array.element, &[], &mut items);
            let end = first + items.len();
            if array.index.is_some() || items.is_empty() || end > 1 << FIELD_BITS {
                continue;
            }
            let grows = matches!(leaf.ty, Type::Buffer(_));
            lists.push(List {
                leaf: at,
                first,
                items,
                length: (!grows).then_some(array.length),
                blank: self.blank(array.element).filter(|_| grows),
            });
            first = end;
        }
        lists
    }

    /// The variants of an enum of entities. Its leaves keep the fields that each
    /// one has, with their path from the variant.
    fn variants(&self, id: DeclId, leaves: &mut Vec<Leaf>) -> Vec<Variant> {
        if !self.machines.contains(self.code(id)) {
            return Vec::new();
        }
        leaves.clear();
        let fields = self.hir.declarations[id.index()].fields.clone();
        let state = self.hir.fields[fields.start as usize].ty;
        let Type::Enum(state) = state else {
            return Vec::new();
        };
        let names = self.hir.declarations[state.index()].variants.clone();
        names
            .map(|index| {
                let name = self.hir.variant_names[index as usize].to_string();
                let from = leaves.len();
                let mut blank = Some(String::new());
                let mut held = Vec::new();
                if let Some(field) = fields.clone().find(|&field| self.field(field) == name)
                    && let Type::Record(payload) = self.hir.fields[field as usize].ty
                {
                    self.leaves("", Type::Record(payload), &[], leaves);
                    blank = self.blank_fields(payload);
                    held = (self.hir.declarations[payload.index()].fields.clone())
                        .map(|index| {
                            let ty = self.hir.fields[index as usize].ty;
                            (self.field(index).to_owned(), ty)
                        })
                        .collect();
                }
                Variant {
                    name,
                    leaves: from..leaves.len(),
                    fields: held,
                    blank,
                }
            })
            .collect()
    }

    fn field(&self, index: u32) -> &'a str {
        let owner = self.hir.fields[index as usize].owner;
        let first = self.hir.declarations[owner.index()].fields.start;
        let names = self.fields.get(self.code(owner));
        names
            .and_then(|names| names.get((index - first) as usize))
            .copied()
            .unwrap_or("")
    }

    fn leaves(&self, path: &str, ty: Type, bound: &[Option<FieldId>], out: &mut Vec<Leaf>) {
        let label = if path.is_empty() { "value" } else { path };
        let leaf = |path: String, ty: Type| Leaf {
            path,
            ty,
            frozen: false,
            label: self.readable(label).replace('[', " ").replace(']', ""),
            axis: String::new(),
            turn: false,
            tint: None,
            states: Vec::new(),
        };
        let first = out.len();
        match ty {
            Type::Record(id) if self.name(id) == "Quat" && bound.is_empty() => {
                for axis in ["X", "Y", "Z"] {
                    out.push(Leaf {
                        axis: axis.into(),
                        turn: true,
                        ..leaf(path.into(), Type::Float { bits: 32 })
                    });
                }
            }
            Type::Record(id) => {
                let fields = self.hir.declarations[id.index()].fields.clone();
                let mut row = Vec::new();
                for index in fields {
                    let name = self.field(index);
                    let ty = self.hir.fields[index as usize].ty;
                    if name.is_empty() || name.starts_with("__") {
                        continue;
                    }
                    let inner = match path {
                        "" => name.into(),
                        _ => format!("{path}.{name}"),
                    };
                    row.push((name, inner.clone(), ty));
                    let from = out.len();
                    self.leaves(&inner, ty, if path.is_empty() { &[] } else { bound }, out);
                    let set = |b: &Option<FieldId>| b.is_none_or(|b| b.index() == index as usize);
                    if path.is_empty() && bound.iter().any(set) {
                        out[from..].iter_mut().for_each(|leaf| leaf.frozen = true);
                    }
                }
                // The letters of a vector or of a color fit on one row.
                let short = |(name, _, ty): &(&str, String, Type)| name.len() == 1 && number(*ty);
                if (2..=4).contains(&row.len())
                    && row.iter().all(short)
                    && out[first..].iter().all(|leaf| !leaf.frozen)
                {
                    let letters: String = row.iter().map(|(name, ..)| *name).collect();
                    let bytes = (row.iter()).all(|r| {
                        matches!(
                            r.2,
                            Type::Int {
                                signed: false,
                                bits: 8
                            }
                        )
                    });
                    out.truncate(first);
                    out.extend(row.into_iter().map(|(name, inner, ty)| Leaf {
                        axis: name.to_uppercase(),
                        ..leaf(inner, ty)
                    }));
                    if bytes && matches!(&*letters, "rgb" | "rgba") {
                        out.last_mut().unwrap().tint = Some(path.into());
                    }
                }
            }
            Type::Array(id) if self.hir.arrays[id.index()].length <= ITEMS => {
                let array = &self.hir.arrays[id.index()];
                let short = number(array.element) && (2..=4).contains(&array.length);
                for item in 0..array.length {
                    let index = match array.index {
                        Some(names) => self.variant(names, item),
                        None => item.to_string(),
                    };
                    let inner = format!("{path}[{index}]");
                    if short && array.index.is_none() {
                        out.push(Leaf {
                            axis: index,
                            ..leaf(inner, array.element)
                        });
                    } else {
                        self.leaves(&inner, array.element, bound, out);
                    }
                }
            }
            _ => out.push(leaf(path.into(), ty)),
        }
    }

    fn variant(&self, id: DeclId, index: u32) -> String {
        if let Some(prefabs) = self.prefabs.get(self.name(id)) {
            return prefabs[index as usize].clone();
        }
        let first = self.hir.declarations[id.index()].variants.start;
        let variant = &self.hir.variant_names[(first + index) as usize];
        format!("{}.{variant}", self.code(id))
    }

    /// A value with zero in each field that has no default.
    fn blank(&self, ty: Type) -> Option<String> {
        Some(match ty {
            Type::Bool => "false".into(),
            Type::String => "\"\"".into(),
            Type::Duration => "0ns".into(),
            Type::Entity => "__insp_none".into(),
            Type::Int { .. } | Type::Float { .. } => "0".into(),
            Type::Enum(id) => self.variant(id, 0),
            Type::Array(id) => {
                let array = &self.hir.arrays[id.index()];
                let length = match array.index {
                    Some(names) => self.code(names).into(),
                    None => array.length.to_string(),
                };
                format!("[{}; {length}]", self.blank(array.element)?)
            }
            Type::Record(id) => {
                format!("{} {}", self.code(id), self.blank_fields(id)?)
            }
            _ => return None,
        })
    }

    fn blank_fields(&self, id: DeclId) -> Option<String> {
        let mut fields = Vec::new();
        for index in self.hir.declarations[id.index()].fields.clone() {
            let field = &self.hir.fields[index as usize];
            if !field.has_default && !matches!(field.ty, Type::Buffer(_)) {
                fields.push(format!("{}: {}", self.field(index), self.blank(field.ty)?));
            }
        }
        Some(format!("{{{}}}", fields.join(", ")))
    }

    fn lists(&self, out: &mut String, kinds: &[Kind], listed: &[usize]) {
        let all = listed;
        let listed: Vec<usize> = (all.iter().copied())
            .filter(|&k| !kinds[k].resource)
            .collect();
        for &k in &listed {
            writeln!(out, "query __InspHave{k}(__id: entity, {})", kinds[k].code).unwrap();
        }
        out.push_str("fn __insp_kinds() {\n");
        for (slot, &k) in all.iter().enumerate() {
            let name = &kinds[k].name;
            if kinds[k].resource {
                writeln!(out, "    __insp_type({slot}u32, \"{name}\", \"\", 2u32);").unwrap();
                continue;
            }
            writeln!(
                out,
                "    __insp_type({slot}u32, \"{name}\", \"{{__InspHave{k}.count}}\", {}u32);",
                u32::from(!kinds[k].record)
            )
            .unwrap();
        }
        out.push_str("}\nfn __insp_list() {\n    match __Inspector.kind {\n");
        for (slot, &k) in listed.iter().enumerate() {
            write!(out, "        {slot} => {{
            __Inspector.total = __InspHave{k}.count;
            for __i, __id in __InspHave{k} {{
                if __i >= __Inspector.first {{ if __Inspector.shown == __INSP_PAGE {{ break; }} __insp_entity(__id); }}
            }}
        }}
").unwrap();
        }
        // The selection and the answer of a click only ever hold rows of these
        // queries. The compiler relies on that to know what an edit can reach.
        out.push_str(
            "        _ => { __Inspector.total = 0u32; }\n    }\n}\nfn __insp_find() {\n    match __Inspector.kind {\n",
        );
        let find = |slot: usize, k: usize| {
            format!(
                "for __i, __id in __InspHave{k} {{ if __id == __Inspector.wanted {{ __Inspector.sel = __id; __Inspector.kind = {slot}u32; __Inspector.spot = __i as u32; break; }} }}"
            )
        };
        for (slot, &k) in listed.iter().enumerate() {
            writeln!(out, "        {slot} => {{ {} }}", find(slot, k)).unwrap();
        }
        out.push_str("        _ => {}\n    }\n");
        // A link can lead to an entity of another list.
        for (slot, &k) in listed.iter().enumerate() {
            let find = find(slot, k);
            writeln!(
                out,
                "    if __Inspector.sel != __Inspector.wanted {{ {find} }}"
            )
            .unwrap();
        }
        out.push_str("}\nfn __insp_seek(slot: u32) -> bool {\n");
        for &k in &listed {
            writeln!(out, "    for __id in __InspHave{k} {{ if __ui_index(__id) == slot {{ __Inspector.hit = __id; return true; }} }}").unwrap();
        }
        out.push_str("    return false;\n}\n");
    }

    /// The entity of a slot, its parent, and the prefab that made it.
    fn places(&self, out: &mut String) {
        let engine = self.hir.engine.as_ref();
        let posed = (engine.and_then(|engine| engine.id(Known::Transform3d)))
            .is_some_and(|id| Engine::can_have_component(self.hir, id));
        out.push_str("fn __insp_any(slot: u32) -> bool {\n");
        if posed {
            out.push_str("    for __id in __InspPosed { if __ui_index(__id) == slot { __Inspector.hit = __id; return true; } }\n");
        }
        out.push_str("    return false;\n}\n");
        if posed {
            out.push_str("query __InspPosed(__id: entity, Transform3d)\n");
        }
        out.push_str(
            "query __InspTied(__id: entity, (ChildOf, as __up))
fn __insp_parent(id: entity) -> entity {
    for __id, __up in __InspTied { if __id == id { return __up; } }
    return __insp_none;
}
fn __insp_crowd(id: entity) -> bool {
    mut n = 0u32;
    for __id: entity, (ChildOf, = id) { n += 1u32; if n > 64u32 { return true; } }
    return false;
}
fn __insp_made(__e: entity) -> string {
",
        );
        for name in &self.made {
            writeln!(out, "    if __e.has({MADE}{name}) {{ return \"{name}\"; }}").unwrap();
        }
        let mut parts = String::new();
        for (part, name) in PARTS {
            let known = (self.hir.engine.as_ref()).is_some_and(|engine| {
                let known = (0..self.hir.declarations.len()).map(DeclId::from_index);
                engine.anchor.is_some()
                    && known
                        .filter(|id| self.hir.library_names.contains_key(&id.index()))
                        .any(|id| self.name(id) == part && Engine::can_have_component(self.hir, id))
            });
            if known {
                writeln!(parts, "    if __e.has({part}) {{ return \"{name}\"; }}").unwrap();
            }
        }
        out.push_str("    return \"\";\n}\nfn __insp_part(__e: entity) -> string {\n");
        out.push_str(&parts);
        out.push_str("    return \"\";\n}\n");
        for name in &self.made {
            writeln!(out, "tag {MADE}{name}()").unwrap();
        }
    }

    /// The entities that the program names at the top level.
    fn labels(&self, out: &mut String, kinds: &[Kind], listed: &[usize]) {
        let listed: Vec<_> = listed.iter().map(|&k| &*kinds[k].name).collect();
        let mut names = BTreeMap::new();
        for (index, entity) in self.hir.declarations.iter().enumerate() {
            let id = DeclId::from_index(index);
            let name = self.name(id);
            let entries = entity.initial_entries.clone();
            let entries = &self.hir.initial_entries[entries.start as usize..entries.end as usize];
            let repeated =
                (self.hir.instances.iter()).any(|set| set.declarations.contains(&(index as u32)));
            if !matches!(
                self.hir.declaration_info[index].kind,
                DeclarationKind::Entity
            ) || matches!(name, "" | "_")
                || name.starts_with("__")
            {
                continue;
            }
            let child = entries.iter().any(
                |e| matches!(e.key, StaticKey::Pair(relation, _) if self.name(relation) == "ChildOf"),
            );
            let known = entries.iter().any(
                |e| matches!(e.key, StaticKey::Component(id) if listed.contains(&self.name(id))),
            );
            let usable = !repeated && !child && known;
            names
                .entry(name)
                .and_modify(|usable| *usable = false)
                .or_insert(usable);
        }
        out.push_str("fn __insp_label(__e: entity) -> string {\n");
        for (name, _) in names.iter().filter(|(_, usable)| **usable).take(LABELS) {
            writeln!(out, "    if __e == {name} {{ return \"{name}\"; }}").unwrap();
        }
        out.push_str("    return \"\";\n}\n");
    }

    /// The rows of some leaves, whose first one has the field `first`.
    fn rows(
        &self,
        out: &mut String,
        kind: usize,
        base: &str,
        first: usize,
        leaves: &[Leaf],
        lists: &[List],
    ) {
        let mut previous: Option<&Leaf> = None;
        for (at, leaf) in leaves.iter().enumerate() {
            let place = place(base, &leaf.path);
            let key = key(kind, first + at);
            let label = &leaf.label;
            let joins = previous.is_some_and(|p| joined(p, leaf));
            previous = Some(leaf);
            if !leaf.states.is_empty() {
                writeln!(
                    out,
                    "    __insp_put(__InspKind.Cycle, {key}u32, \"{label}\", \"{{{place}}}\");"
                )
                .unwrap();
                continue;
            }
            let value = match leaf.ty {
                Type::Float { .. } if leaf.turn => {
                    format!("{{__insp_angles({place}).{}}}", leaf.axis.to_lowercase())
                }
                Type::Bool | Type::Enum(_) | Type::String => format!("{{{place}}}"),
                Type::Int { .. } | Type::Float { .. } => format!("{{{place}}}"),
                Type::Duration => format!("{{{place}.seconds()}}"),
                Type::Buffer(_) => format!("{{{place}.count}} items"),
                Type::Array(id) => format!("{} items", self.hir.arrays[id.index()].length),
                _ => "…".into(),
            };
            let unit = match leaf.ty {
                Type::Duration => " (s)",
                _ if leaf.turn => " (°)",
                _ => "",
            };
            let row = match leaf.ty {
                Type::Entity => {
                    let row = if leaf.frozen { "Link" } else { "Point" };
                    writeln!(out, "    __insp_place(__InspKind.{row}, {key}u32, \"{label}\", __insp_called({place}), {place});").unwrap();
                    continue;
                }
                _ if leaf.frozen => "Fixed",
                _ if lists.iter().any(|list| list.leaf == at) => "List",
                Type::Bool => "Toggle",
                Type::Enum(_) => "Cycle",
                Type::String => "Edit",
                ty if number(ty) => "Edit",
                _ => "Fixed",
            };
            if row != "Edit" {
                writeln!(
                    out,
                    "    __insp_put(__InspKind.{row}, {key}u32, \"{label}\", \"{value}\");"
                )
                .unwrap();
                continue;
            }
            if !joins {
                writeln!(
                    out,
                    "    __insp_put(__InspKind.Edit, 0u32, \"{label}{unit}\", \"\");"
                )
                .unwrap();
            }
            let hue = match &*leaf.axis {
                "X" | "R" => "#ef7b72",
                "Y" | "G" => "#7ed08f",
                "Z" | "B" => "#6fa8f5",
                _ => "#8fa3af",
            };
            writeln!(
                out,
                "    __insp_cell({key}u32, \"{}\", {hue}, \"{value}\", {});",
                leaf.axis,
                number(leaf.ty)
            )
            .unwrap();
            if let Some(path) = &leaf.tint {
                let color = self::place(base, path);
                writeln!(
                    out,
                    "    __insp_tint(UiPaint {{{color}.r, {color}.g, {color}.b, 255}});"
                )
                .unwrap();
            }
        }
    }

    /// The items of the lists. One that fits on a row has its number for name.
    fn items(&self, out: &mut String, kinds: &[Kind]) {
        let lists = || {
            (kinds.iter().enumerate())
                .flat_map(|(k, kind)| kind.lists.iter().map(move |list| (k, kind, list)))
        };
        for (k, kind, list) in lists() {
            let leaf = &kind.leaves[list.leaf];
            let base = place(kind.base(), &leaf.path);
            let count = match list.length {
                Some(length) => format!("{length}u32"),
                None => format!("{base}.count"),
            };
            let mut items = list.items.clone();
            let breaks = items.windows(2).filter(|pair| !joined(&pair[0], &pair[1]));
            let rows = 1 + breaks.count();
            let grows = list.length.is_none();
            let drop = if grows {
                "    __insp_droppable();\n"
            } else {
                ""
            };
            let field = key(k, list.leaf + 1);
            writeln!(out, "fn __insp_many{field}({}) {{\n    let __n = __insp_page({count}, {}u32, {});\n    mut __i = __Inspector.at;\n    while __i < __n {{\n    __Inspector.at = __i;", kind.input(), rows + usize::from(rows > 1), list.blank.is_some()).unwrap();
            if rows == 1 {
                items
                    .iter_mut()
                    .for_each(|leaf| leaf.label = "{__i}".into());
            } else {
                write!(
                    out,
                    "    __insp_put(__InspKind.Item, {field}u32, \"{} {{__i}}\", \"\");\n{drop}",
                    leaf.label
                )
                .unwrap();
            }
            self.rows(out, k, &format!("{base}[__i]"), list.first, &items, &[]);
            if rows == 1 {
                out.push_str(drop);
            }
            writeln!(
                out,
                "    __i += 1u32;\n    }}\n    __insp_page_end({count} as u32 * {}u32);\n}}",
                rows + usize::from(rows > 1)
            )
            .unwrap();
        }
        out.push_str("fn __insp_items() {\n    match __Inspector.list_key {\n");
        for (k, kind, list) in lists() {
            let (field, name) = (key(k, list.leaf + 1), &kind.code);
            if kind.resource {
                writeln!(out, "        {field} => {{ __insp_many{field}(); }}").unwrap();
                continue;
            }
            writeln!(out, "        {field} => {{ if let &__c = __Inspector.sel[{name}] {{ __insp_many{field}(&__c); }} else {{ __insp_leave(); }} }}").unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\nfn __insp_list_name() -> string {\n    match __Inspector.list_key {\n");
        for (k, kind, list) in lists() {
            writeln!(
                out,
                "        {} => {{ return \"{}\"; }}",
                key(k, list.leaf + 1),
                kind.leaves[list.leaf].label
            )
            .unwrap();
        }
        out.push_str("        _ => { return \"\"; }\n    }\n}\n");
    }

    fn details(&self, out: &mut String, kinds: &[Kind], listed: &[usize]) {
        for (k, kind) in kinds.iter().enumerate().filter(|(_, kind)| kind.record) {
            writeln!(out, "fn __insp_show{k}({}) {{", kind.input()).unwrap();
            if kind.variants.is_empty() {
                self.rows(out, k, kind.base(), 1, &kind.leaves, &kind.lists);
            } else {
                out.push_str("    match __c {\n");
                for variant in &kind.variants {
                    let (name, leaves) = (&variant.name, &kind.leaves[variant.leaves.clone()]);
                    let fields = if leaves.is_empty() { "" } else { "(__w)" };
                    writeln!(out, "    {name}{fields} => {{ __insp_put(__InspKind.Cycle, {}u32, \"state\", \"{name}\");", key(k, 1)).unwrap();
                    self.rows(out, k, "__w", variant.leaves.start + 2, leaves, &[]);
                    out.push_str("    }\n");
                }
                out.push_str("    }\n");
            }
            out.push_str("}\n");
        }
        out.push_str("fn __insp_resource() -> string {\n    match __Inspector.kind {\n");
        for (slot, &k) in listed
            .iter()
            .enumerate()
            .filter(|(_, k)| kinds[**k].resource)
        {
            writeln!(out, "        {slot} => {{ return \"{}\"; }}", kinds[k].name).unwrap();
        }
        out.push_str("        _ => { return \"\"; }\n    }\n}\nfn __insp_world() {\n    match __Inspector.kind {\n");
        for (slot, &k) in listed
            .iter()
            .enumerate()
            .filter(|(_, k)| kinds[**k].resource)
        {
            writeln!(out, "        {slot} => {{ __insp_show{k}(); }}").unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\n");
        out.push_str("fn __insp_details() {\n    let __s = __Inspector.seen;\n");
        // What the program declares comes before what the engine does.
        let mut shown: Vec<_> = (kinds.iter().enumerate())
            .filter(|(_, kind)| !kind.resource && kind.code != SITE)
            .collect();
        shown.sort_by_key(|(_, kind)| self.shared(kind));
        for (k, kind) in shown {
            let (name, head) = (&kind.name, if kind.movable { "Header" } else { "Frozen" });
            let note = if kind.record { "" } else { "tag" };
            let borrow = kind.borrow();
            let show = if kind.record {
                format!(" if !__InspectorShut.kinds[{k}] {{ __insp_show{k}({borrow}__c); }}")
            } else {
                String::new()
            };
            writeln!(out, "    if let {borrow}__c = __s[{}] {{ __insp_put(__InspKind.{head}, {}u32, \"{name}\", \"{note}\");{show} }}", kind.code, key(k, 0)).unwrap();
        }
        out.push_str("}\nfn __insp_choices() {\n    let __s = __Inspector.sel;\n");
        // A scene has no value yet for a field that must name an entity.
        let complete = |kind: &Kind| {
            self.facts.is_none() || !kind.blank.as_ref().is_some_and(|blank| blank.contains("__"))
        };
        let mut offered: Vec<_> = addable(kinds).filter(|(_, kind)| complete(kind)).collect();
        offered.sort_by_key(|(_, kind)| kind.name.to_lowercase());
        for (k, kind) in offered {
            let (name, holds) = (&kind.name, &kind.summary);
            writeln!(
                out,
                "    if !__s.has({}) {{ __insp_choice({}u32, \"{name}\", \"{holds}\"); }}",
                kind.code,
                key(k, 0)
            )
            .unwrap();
        }
        out.push_str("}\n");
    }

    fn edits(&self, out: &mut String, kinds: &[Kind]) {
        let mut writable = BTreeSet::new();
        for (k, kind) in kinds.iter().enumerate() {
            if !kind.variants.is_empty() {
                self.transitions(out, k, kind);
                writable.insert(k);
                continue;
            }
            let mut arms = String::new();
            let leaves = kind.leaves.iter().enumerate();
            for (at, leaf) in leaves.filter(|(_, leaf)| !leaf.frozen) {
                if let Some(edit) = self.edit(leaf, &place(kind.base(), &leaf.path)) {
                    writeln!(arms, "        {} => {{ {edit} }}", key(k, at + 1)).unwrap();
                }
            }
            for list in &kind.lists {
                let base = place(kind.base(), &kind.leaves[list.leaf].path);
                let count = match list.length {
                    Some(length) => format!("{length}u32"),
                    None => format!("{base}.count"),
                };
                for (at, leaf) in list.items.iter().enumerate() {
                    let item = format!("{base}[__Inspector.item]");
                    if let Some(edit) = self.edit(leaf, &place(&item, &leaf.path)) {
                        writeln!(
                            arms,
                            "        {} => {{ if __Inspector.item < {count} {{ {edit} }} }}",
                            key(k, list.first + at)
                        )
                        .unwrap();
                    }
                }
                if list.length.is_some() {
                    continue;
                }
                let push = match &list.blank {
                    Some(blank) => {
                        format!(
                            "if __Inspector.op == __InspOp.Push {{ {base}.push({blank}); }} else "
                        )
                    }
                    None => String::new(),
                };
                writeln!(arms, "        {} => {{ {push}if __Inspector.op == __InspOp.Drop && __Inspector.item < {base}.count {{ mut __i = __Inspector.item + 1u32; while __i < {base}.count {{ let __v = {base}[__i]; {base}[__i - 1u32] = __v; __i += 1u32; }} {base}.truncate({base}.count - 1u32); }} }}", key(k, list.leaf + 1)).unwrap();
            }
            if !arms.is_empty() {
                writable.insert(k);
                writeln!(out, "fn __insp_set{k}({}) {{\n    match __Inspector.key {{\n{arms}        _ => {{}}\n    }}\n}}", kind.input().replace('&', "&mut ")).unwrap();
            }
        }
        out.push_str(
            "fn __insp_apply() {\n    let __s = __Inspector.sel;\n    let __k = __Inspector.key >> ",
        );
        writeln!(out, "{FIELD_BITS}u32;\n    if __Inspector.op != __InspOp.Remove && __Inspector.op != __InspOp.Add {{\n        match __k {{").unwrap();
        for &k in &writable {
            let name = &kinds[k].code;
            if kinds[k].resource || !kinds[k].variants.is_empty() {
                writeln!(out, "            {k} => {{ __insp_set{k}(); }}").unwrap();
                continue;
            }
            if self.facts.is_some() || !self.shared(&kinds[k]) {
                writeln!(out, "            {k} => {{ if let &mut __c = __s[{name}] {{ __insp_set{k}(&mut __c); }} }}").unwrap();
                continue;
            }
            // Only beside a component of the lists. Without one the entity may
            // look like the scenery, which must stay fixed for the compiler.
            write!(out, "            {k} => {{ ").unwrap();
            for kind in kinds
                .iter()
                .filter(|kind| !kind.resource && !self.shared(kind))
            {
                let (name, borrow) = (name, if kind.record { "&" } else { "" });
                write!(out, "if let {borrow}__h, &mut __c = __s[{}, {name}] {{ __insp_set{k}(&mut __c); }} else ", kind.code).unwrap();
            }
            out.push_str("{ __Inspector.ok = false; } }\n");
        }
        out.push_str("            _ => {}\n        }\n    } else if __Inspector.op == __InspOp.Remove {\n        match __k {\n");
        for (k, kind) in kinds.iter().enumerate().filter(|(_, kind)| kind.movable) {
            writeln!(out, "            {k} => {{ __s.remove({}); }}", kind.code).unwrap();
        }
        out.push_str("            _ => {}\n        }\n    } else if __Inspector.op == __InspOp.Add {\n        match __k {\n");
        for (k, kind) in addable(kinds) {
            let value = match &**kind.blank.as_ref().unwrap() {
                "" => String::new(),
                value => format!(", {value}"),
            };
            writeln!(
                out,
                "            {k} => {{ __s.add({}{value}); }}",
                kind.code
            )
            .unwrap();
        }
        out.push_str("            _ => {}\n        }\n    }\n}\n");
    }

    /// Another variant is a transition, as in the program. The fields of the
    /// active one change in place.
    fn transitions(&self, out: &mut String, k: usize, kind: &Kind) {
        let code = &kind.code;
        writeln!(out, "fn __insp_set{k}() {{\n    let __s = __Inspector.sel;\n    if __Inspector.key != {}u32 {{", key(k, 1)).unwrap();
        for variant in kind.variants.iter().filter(|v| !v.leaves.is_empty()) {
            writeln!(
                out,
                "        if let &mut __w = __s[{code}.{}] {{\n            match __Inspector.key {{",
                variant.name
            )
            .unwrap();
            for at in variant.leaves.clone() {
                let leaf = &kind.leaves[at];
                if let Some(edit) = self.edit(leaf, &place("__w", &leaf.path)) {
                    writeln!(out, "                {} => {{ {edit} }}", key(k, at + 2)).unwrap();
                }
            }
            out.push_str("                _ => {}\n            }\n        }\n");
        }
        out.push_str("        return;\n    }\n    mut __n = 0u32;\n");
        writeln!(
            out,
            "    if let &__c = __s[{code}] {{\n        match __c {{"
        )
        .unwrap();
        // The variants that a value can be written for.
        let open: Vec<_> = (kind.variants.iter())
            .filter(|variant| variant.blank.is_some())
            .collect();
        let count = open.len().max(1);
        for variant in &kind.variants {
            let at = (open.iter().position(|v| v.name == variant.name)).unwrap_or(0);
            let (next, back) = ((at + 1) % count, (at + count - 1) % count);
            writeln!(out, "            {} => {{ __n = if __Inspector.op == __InspOp.Back {{ {back}u32 }} else {{ {next}u32 }}; }}", variant.name).unwrap();
        }
        out.push_str("        }\n    }\n    match __n {\n");
        for (at, variant) in open.iter().enumerate() {
            let fields = variant.blank.as_ref().unwrap();
            writeln!(
                out,
                "        {at} => {{ transition __s[{code}] -> {} {fields}; }}",
                variant.name
            )
            .unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\n");
    }

    /// The statements that change a leaf.
    fn edit(&self, leaf: &Leaf, place: &str) -> Option<String> {
        let bounded = |low: String, high: String, whole: bool, step: &str, ty: &str| {
            format!(
                "let __v = __insp_number({low}, {high}, {whole}, {step}); if __Inspector.ok {{ {place} = __v as {ty}; }}"
            )
        };
        if !leaf.states.is_empty() {
            let count = leaf.states.len();
            let mut arms = String::new();
            for (at, state) in leaf.states.iter().enumerate() {
                let (next, back) = (
                    &leaf.states[(at + 1) % count],
                    &leaf.states[(at + count - 1) % count],
                );
                write!(arms, " {state} => {{ if __Inspector.op == __InspOp.Back {{ transition {place} -> {back}; }} else {{ transition {place} -> {next}; }} }}").unwrap();
            }
            return Some(format!("match {place} {{{arms} }}"));
        }
        Some(match leaf.ty {
            Type::Bool => format!("{place} = !{place};"),
            Type::Enum(id) => format!("{place} = __insp_next{}({place});", id.index()),
            Type::String => format!("{place} = copy(__Inspector.text);"),
            Type::Entity => format!("{place} = __Inspector.aimed;"),
            Type::Duration => {
                format!("let __v = __insp_duration(); if __Inspector.ok {{ {place} = __v; }}")
            }
            _ if leaf.turn => {
                let axis = ["X", "Y", "Z"].iter().position(|a| *a == leaf.axis);
                format!("{place} = __insp_turn({place}, {}u32);", axis.unwrap_or(0))
            }
            Type::Float { bits: 32 } => {
                bounded("-3e38".into(), "3e38".into(), false, "0.01", "f32")
            }
            Type::Float { .. } => bounded("-1e300".into(), "1e300".into(), false, "0.01", "f64"),
            Type::Int { signed, bits } => {
                // Text goes through `f64`, exact up to 53 bits.
                let (low, high) = integer_bounds(signed, bits);
                let exact = 1i128 << 53;
                let (low, high) = (low.max(-exact), high.min(exact));
                let ty = format!("{}{bits}", if signed { 'i' } else { 'u' });
                bounded(format!("{low}.0"), format!("{high}.0"), true, "0.1", &ty)
            }
            _ => return None,
        })
    }

    /// The variant after or before each one, for the enums of the editable fields.
    fn enums(&self, out: &mut String, kinds: &[Kind]) {
        let mut used = HashMap::new();
        for leaf in kinds.iter().flat_map(|kind| {
            let items = kind.lists.iter().flat_map(|list| &list.items);
            kind.leaves.iter().chain(items)
        }) {
            if let (Type::Enum(id), false) = (leaf.ty, leaf.frozen) {
                used.insert(id.index(), id);
            }
        }
        for (index, id) in used.into_iter().collect::<BTreeMap<_, _>>() {
            let count = self.hir.declarations[index].variants.len() as u32;
            let name = self.code(id);
            writeln!(
                out,
                "fn __insp_next{index}(__v: {name}) -> {name} {{\n    match __v {{"
            )
            .unwrap();
            for at in 0..count {
                let [from, next, back] =
                    [at, at + 1, at + count - 1].map(|at| self.variant(id, at % count));
                writeln!(out, "        {from} => {{ if __Inspector.op == __InspOp.Back {{ return {back}; }} return {next}; }}").unwrap();
            }
            out.push_str("    }\n}\n");
        }
    }
}

/// Whether an engine component describes something that a scene places. The
/// others belong to the interface, to the input or to code.
fn placed(name: &str) -> bool {
    !name.starts_with("Ui")
        && !name.ends_with("Mesh")
        && !matches!(name, "WindowInput" | "WindowSize" | "MeshData" | "MeshPose")
}

/// Leaves with an axis share the row of their neighbors.
fn joined(previous: &Leaf, leaf: &Leaf) -> bool {
    !leaf.axis.is_empty() && !previous.axis.is_empty() && previous.label == leaf.label
}

fn place(base: &str, path: &str) -> String {
    match path.as_bytes().first() {
        None | Some(b'[') => format!("{base}{path}"),
        _ => format!("{base}.{path}"),
    }
}

fn number(ty: Type) -> bool {
    matches!(ty, Type::Int { .. } | Type::Float { .. } | Type::Duration)
}

/// The key of a row: a component, then zero or one of its fields.
fn key(kind: usize, field: usize) -> u32 {
    ((kind as u32) << FIELD_BITS) | field as u32
}

fn addable(kinds: &[Kind]) -> impl Iterator<Item = (usize, &Kind)> {
    (kinds.iter().enumerate()).filter(|(_, kind)| kind.movable && kind.blank.is_some())
}
