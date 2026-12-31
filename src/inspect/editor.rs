//! `recs run --inspect`: a panel over the game that shows, edits, adds and
//! removes the components of its entities. The panel is `editor.ecs`. This file
//! writes the functions that name the components of the program. They are
//! ordinary RECS code, so edits publish like those of any system.
use crate::ir::{DeclarationKind, Engine, FieldId, Hir, Known, StaticKey, Type, integer_bounds};
use crate::source::{Diagnostic, FileId, Program, Source, render_diagnostics};
use crate::syntax::ast::{Decl, DeclId, Name};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::ops::Range;

const PANEL: &str = include_str!("editor.ecs");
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
}

struct Kind {
    name: String,
    record: bool,
    leaves: Vec<Leaf>,
    lists: Vec<List>,
    /// The program declares it, and the compiler does not depend on its place.
    movable: bool,
    /// The value before any edit, when one can be written.
    blank: Option<String>,
    /// A global variable holds the value until the component is added.
    draft: bool,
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
    let (text, screen) = {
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
        let mut fields = HashMap::new();
        for (_, node) in ast.declarations() {
            if let Decl::Struct { name, fields: list } = node.kind {
                let names = ast.fields(list).iter().map(|field| spelling(field.name));
                fields.insert(spelling(name), names.collect());
            }
        }
        Writer {
            hir: &hir,
            source: &source,
            fields,
        }
        .write()?
    };
    if let Some((range, name)) = screen {
        program.rewrite(range, name);
    }
    program.link_generated("inspector.ecs", &text)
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
    fields: HashMap<&'a str, Vec<&'a str>>,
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

    #[allow(clippy::type_complexity)]
    fn write(&self) -> Result<(String, Option<(Range<usize>, &'static str)>), String> {
        let kinds = self.kinds();
        let listed: Vec<usize> = (0..kinds.len())
            .filter(|&k| kinds[k].movable || !self.shared(&kinds[k]))
            .collect();
        if listed.is_empty() {
            return Err(
                "recs: --inspect: the program puts no component of its own on an entity".into(),
            );
        }
        let (window, named) = self
            .window()
            .ok_or("recs: --inspect: the program needs a Window in its scene")?;
        let mut out = PANEL
            .replace("@SCREEN@", window)
            .replace("@KINDS@", &listed.len().to_string());
        self.lists(&mut out, &kinds, &listed);
        self.labels(&mut out, &kinds, &listed);
        let count = kinds.len();
        writeln!(
            out,
            "resource __InspectorShut(kinds: [bool; {count}] = [false; {count}])"
        )
        .unwrap();
        self.details(&mut out, &kinds);
        self.items(&mut out, &kinds);
        self.edits(&mut out, &kinds);
        self.enums(&mut out, &kinds);
        Ok((out, named))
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
            if name.is_empty()
                || name.starts_with("__")
                || (library && !SHARED.contains(&name))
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
            let mut lists = Vec::new();
            let mut first = leaves.len() + 1;
            for (at, leaf) in leaves.iter().enumerate().filter(|(_, leaf)| !leaf.frozen) {
                let (Type::Buffer(shape) | Type::Array(shape)) = leaf.ty else {
                    continue;
                };
                let array = &hir.arrays[shape.index()];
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
            let ignored = hir
                .engine
                .as_ref()
                .is_none_or(|engine| engine.ignores(hir, id));
            let draft = record && self.plain(Type::Record(id));
            let defaults = || {
                let mut fields = hir.declarations[index].fields.clone();
                fields.all(|field| hir.fields[field as usize].has_default)
            };
            let blank = match draft {
                true => self.blank(Type::Record(id)),
                false => defaults().then(|| "{}".into()),
            };
            kinds.push(Kind {
                name: name.into(),
                record,
                leaves,
                lists,
                movable: !library && ignored && bound.is_empty(),
                blank,
                draft,
            });
        }
        kinds
    }

    fn field(&self, index: u32) -> &'a str {
        let owner = self.hir.fields[index as usize].owner;
        let first = self.hir.declarations[owner.index()].fields.start;
        let names = self.fields.get(self.name(owner));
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
            label: label.replace('[', " ").replace(']', ""),
            axis: String::new(),
            turn: false,
            tint: None,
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
        let first = self.hir.declarations[id.index()].variants.start;
        let variant = &self.hir.variant_names[(first + index) as usize];
        format!("{}.{variant}", self.name(id))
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
                    Some(names) => self.name(names).into(),
                    None => array.length.to_string(),
                };
                format!("[{}; {length}]", self.blank(array.element)?)
            }
            Type::Record(id) => {
                let mut fields = Vec::new();
                for index in self.hir.declarations[id.index()].fields.clone() {
                    let field = &self.hir.fields[index as usize];
                    if !field.has_default {
                        fields.push(format!("{}: {}", self.field(index), self.blank(field.ty)?));
                    }
                }
                format!("{} {{{}}}", self.name(id), fields.join(", "))
            }
            _ => return None,
        })
    }

    /// Whether a global variable can hold a draft of the type.
    fn plain(&self, ty: Type) -> bool {
        match ty {
            Type::Record(id) => (self.hir.declarations[id.index()].fields.clone())
                .all(|field| self.plain(self.hir.fields[field as usize].ty)),
            Type::Array(id) => self.plain(self.hir.arrays[id.index()].element),
            Type::Bool | Type::String | Type::Duration | Type::Entity => true,
            Type::Int { .. } | Type::Float { .. } | Type::Enum(_) => true,
            _ => false,
        }
    }

    fn lists(&self, out: &mut String, kinds: &[Kind], listed: &[usize]) {
        let name = |k: usize| &kinds[k].name;
        for &k in listed {
            writeln!(out, "query __InspHave{k}(__id: entity, {})", name(k)).unwrap();
        }
        out.push_str("fn __insp_kinds() {\n");
        for (slot, &k) in listed.iter().enumerate() {
            let name = name(k);
            writeln!(
                out,
                "    __insp_type({slot}u32, \"{name}\", __InspHave{k}.count as u32, {});",
                !kinds[k].record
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
            "        _ => {}\n    }\n}\nfn __insp_find() {\n    match __Inspector.kind {\n",
        );
        let find = |slot: usize, k: usize| {
            format!(
                "for __i, __id in __InspHave{k} {{ if __id == __Inspector.wanted {{ __Inspector.sel = __id; __Inspector.kind = {slot}u32; __Inspector.first = __i as u32 / __INSP_PAGE * __INSP_PAGE; break; }} }}"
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
        for &k in listed {
            writeln!(out, "    for __id in __InspHave{k} {{ if __ui_index(__id) == slot {{ __Inspector.hit = __id; return true; }} }}").unwrap();
        }
        out.push_str("    return false;\n}\n");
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
            let base = place("__c", &leaf.path);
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
            writeln!(out, "fn __insp_many{field}(__c: &{}) {{\n    let __n = __insp_page({count}, max(1u32, __INSP_ROWS / {}u32), {});\n    mut __i = __Inspector.from;\n    while __i < __n {{\n    __Inspector.at = __i;", kind.name, rows + usize::from(rows > 1), list.blank.is_some()).unwrap();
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
            out.push_str("    __i += 1u32;\n    }\n}\n");
        }
        out.push_str("fn __insp_items() {\n    match __Inspector.list_key {\n");
        for (k, kind, list) in lists() {
            let (field, name) = (key(k, list.leaf + 1), &kind.name);
            let draft = match kind.draft && kind.movable && kind.blank.is_some() {
                true => {
                    format!(
                        "if __insp_drafting() {{ __insp_many{field}(&__Draft{k}.value); }} else "
                    )
                }
                false => String::new(),
            };
            writeln!(out, "        {field} => {{ {draft}if let &__c = __Inspector.sel[{name}] {{ __insp_many{field}(&__c); }} else {{ __insp_leave(); }} }}").unwrap();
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

    fn details(&self, out: &mut String, kinds: &[Kind]) {
        for (k, kind) in kinds.iter().enumerate().filter(|(_, kind)| kind.record) {
            writeln!(out, "fn __insp_show{k}(__c: &{}) {{", kind.name).unwrap();
            self.rows(out, k, "__c", 1, &kind.leaves, &kind.lists);
            out.push_str("}\n");
        }
        out.push_str("fn __insp_details() {\n    let __s = __Inspector.sel;\n");
        for (k, kind) in kinds.iter().enumerate() {
            let (name, head) = (&kind.name, if kind.movable { "Header" } else { "Frozen" });
            let note = if kind.record { "" } else { "tag" };
            let (borrow, show) = if kind.record {
                (
                    "&",
                    format!(" if !__InspectorShut.kinds[{k}] {{ __insp_show{k}(&__c); }}"),
                )
            } else {
                ("", String::new())
            };
            writeln!(out, "    if let {borrow}__c = __s[{name}] {{ __insp_put(__InspKind.{head}, {}u32, \"{name}\", \"{note}\");{show} }}", key(k, 0)).unwrap();
        }
        out.push_str("}\nfn __insp_choices() {\n    let __s = __Inspector.sel;\n");
        for (k, kind) in addable(kinds) {
            let name = &kind.name;
            writeln!(out, "    if let __c = __s[{name}] {{}} else {{ __insp_put(__InspKind.Choice, {}u32, \"{name}\", \"Choose\"); }}", key(k, 0)).unwrap();
        }
        out.push_str("}\nfn __insp_filling() {\n    match __Inspector.draft {\n");
        for (k, kind) in addable(kinds) {
            let show = if kind.draft {
                format!(" if !__InspectorShut.kinds[{k}] {{ __insp_show{k}(&__Draft{k}.value); }}")
            } else {
                String::new()
            };
            writeln!(
                out,
                "        {} => {{ __insp_put(__InspKind.Frozen, {}u32, \"{}\", \"\");{show} }}",
                key(k, 0),
                key(k, 0),
                kind.name
            )
            .unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\nfn __insp_begin(key: u32) {\n    match key {\n");
        for (k, kind) in addable(kinds).filter(|(_, kind)| kind.draft) {
            writeln!(
                out,
                "        {} => {{ __Draft{k}.value = {}; }}",
                key(k, 0),
                kind.blank.as_ref().unwrap()
            )
            .unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\n");
        for (k, kind) in addable(kinds).filter(|(_, kind)| kind.draft) {
            writeln!(
                out,
                "resource __Draft{k}(value: {} = {})",
                kind.name,
                kind.blank.as_ref().unwrap()
            )
            .unwrap();
        }
    }

    fn edits(&self, out: &mut String, kinds: &[Kind]) {
        let mut writable = BTreeSet::new();
        for (k, kind) in kinds.iter().enumerate() {
            let mut arms = String::new();
            let leaves = kind.leaves.iter().enumerate();
            for (at, leaf) in leaves.filter(|(_, leaf)| !leaf.frozen) {
                if let Some(edit) = self.edit(leaf, &place("__c", &leaf.path)) {
                    writeln!(arms, "        {} => {{ {edit} }}", key(k, at + 1)).unwrap();
                }
            }
            for list in &kind.lists {
                let base = place("__c", &kind.leaves[list.leaf].path);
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
                writeln!(out, "fn __insp_set{k}(__c: &mut {}) {{\n    match __Inspector.key {{\n{arms}        _ => {{}}\n    }}\n}}", kind.name).unwrap();
            }
        }
        out.push_str(
            "fn __insp_apply() {\n    let __s = __Inspector.sel;\n    let __k = __Inspector.key >> ",
        );
        writeln!(out, "{FIELD_BITS}u32;\n    let __set = __Inspector.op != __InspOp.Remove && __Inspector.op != __InspOp.Add;\n    if __set && !__insp_drafting() {{\n        match __k {{").unwrap();
        for &k in &writable {
            let name = &kinds[k].name;
            if !self.shared(&kinds[k]) {
                writeln!(out, "            {k} => {{ if let &mut __c = __s[{name}] {{ __insp_set{k}(&mut __c); }} }}").unwrap();
                continue;
            }
            // Only beside a component of the lists. Without one the entity may
            // look like the scenery, which must stay fixed for the compiler.
            write!(out, "            {k} => {{ ").unwrap();
            for kind in kinds.iter().filter(|kind| !self.shared(kind)) {
                let (name, borrow) = (name, if kind.record { "&" } else { "" });
                write!(out, "if let {borrow}__h, &mut __c = __s[{}, {name}] {{ __insp_set{k}(&mut __c); }} else ", kind.name).unwrap();
            }
            out.push_str("{ __Inspector.ok = false; } }\n");
        }
        out.push_str(
            "            _ => {}\n        }\n    } else if __set {\n        match __k {\n",
        );
        for (k, _) in addable(kinds).filter(|(k, kind)| kind.draft && writable.contains(k)) {
            writeln!(
                out,
                "            {k} => {{ __insp_set{k}(&mut __Draft{k}.value); }}"
            )
            .unwrap();
        }
        out.push_str("            _ => {}\n        }\n    } else if __Inspector.op == __InspOp.Remove {\n        match __k {\n");
        for (k, kind) in kinds.iter().enumerate().filter(|(_, kind)| kind.movable) {
            writeln!(out, "            {k} => {{ __s.remove({}); }}", kind.name).unwrap();
        }
        out.push_str("            _ => {}\n        }\n    } else if __Inspector.op == __InspOp.Add {\n        match __k {\n");
        for (k, kind) in addable(kinds) {
            let value = match (kind.record, kind.draft) {
                (_, true) => format!(", copy(__Draft{k}.value)"),
                (true, _) => ", {}".into(),
                _ => String::new(),
            };
            writeln!(
                out,
                "            {k} => {{ __s.add({}{value}); }}",
                kind.name
            )
            .unwrap();
        }
        out.push_str("            _ => {}\n        }\n    }\n}\n");
    }

    /// The statements that change a leaf.
    fn edit(&self, leaf: &Leaf, place: &str) -> Option<String> {
        let bounded = |low: String, high: String, whole: bool, step: &str, ty: &str| {
            format!(
                "let __v = __insp_number({low}, {high}, {whole}, {step}); if __Inspector.ok {{ {place} = __v as {ty}; }}"
            )
        };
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
            let name = self.name(id);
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
