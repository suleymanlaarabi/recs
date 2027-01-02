//! What `recs edit` writes back: the functions that keep, restore and print a
//! field of a component, whatever its type, and the description that the other
//! side needs to turn the printed values into source text.
use super::{FIELD_BITS, Kind, Writer, key};
use crate::ir::Type;
use std::collections::HashMap;
use std::fmt::Write;

/// How a value is written in a scene.
#[derive(Clone, Debug)]
pub enum Shape {
    Number,
    /// Seconds.
    Duration,
    /// A number of degrees.
    Angle,
    /// A bool.
    Plain,
    Text,
    /// A variant, after the name of its enum unless that is empty.
    Enum(String),
    /// The name of an entity of the scene.
    Entity,
    /// Red, green and blue bytes.
    Color,
    /// Fields in order. Without names, they are written in order.
    Record(Vec<(String, Shape)>, bool),
    List(Vec<Shape>),
    /// An enum of entities: each variant with its fields. The values are the
    /// name of the variant, then the fields of all of them.
    State(String, Vec<(String, Shape)>),
}

/// A component that the editor can write.
pub struct Saved {
    pub name: String,
    /// The fields with the shape of those that a scene can give.
    pub fields: Vec<(String, Option<Shape>)>,
    /// Written as one value instead of a list of fields.
    pub unit: bool,
    /// What follows the name when the component is added. Empty for a tag.
    pub blank: Option<String>,
}

/// What the source says of an entity. Entities alike share one.
#[derive(Clone, Default, Eq, Hash, PartialEq)]
pub struct Facts {
    /// The fields that code computes. Without a name: the whole component.
    pub computed: Vec<(String, Option<String>)>,
    /// The components that the entity itself writes.
    pub written: Vec<String>,
}

/// What the source says of an edited scene.
pub struct Said {
    pub facts: Vec<Facts>,
    /// The entities that a line gives a name, by their number.
    pub names: Vec<(usize, String)>,
    /// The resources: their name, their number among the entities, and their facts.
    pub resources: Vec<(String, usize, usize)>,
}

impl Writer<'_> {
    /// What the tree on the left shows: the entities of each component and of
    /// each prefab, and the names of the source.
    pub(super) fn groups(&self, out: &mut String, kinds: &[Kind], listed: &[usize], said: &Said) {
        // Without the parts of the editor itself.
        for &k in listed
            .iter()
            .filter(|&&k| !kinds[k].resource && kinds[k].id.is_some())
        {
            writeln!(
                out,
                "query __InspHeld{k}(__id: entity, {}, {})",
                kinds[k].code,
                super::SITE
            )
            .unwrap();
        }
        out.push_str("fn __insp_members(slot: u32) {\n    match slot {\n");
        for (slot, &k) in listed
            .iter()
            .enumerate()
            .filter(|(_, k)| kinds[**k].id.is_some())
        {
            writeln!(
                out,
                "        {slot} => {{ for __id in __InspHeld{k} {{ __insp_member(__id); }} }}"
            )
            .unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\n");
        let mut made: Vec<_> = self.made.iter().enumerate().collect();
        made.sort_by_key(|(_, name)| name.to_lowercase());
        for (n, name) in &made {
            writeln!(
                out,
                "query __InspMade{n}(__id: entity, {}{name})",
                super::MADE
            )
            .unwrap();
        }
        out.push_str("fn __insp_prefabs() {\n");
        for (n, name) in &made {
            writeln!(
                out,
                "    __insp_prefab({n}u32, \"{name}\", __InspMade{n}.count as u32);"
            )
            .unwrap();
        }
        out.push_str("}\nfn __insp_makes(slot: u32) {\n    match slot {\n");
        for (n, _) in &made {
            writeln!(
                out,
                "        {n} => {{ for __id in __InspMade{n} {{ __insp_member(__id); }} }}"
            )
            .unwrap();
        }
        out.push_str("        _ => {}\n    }\n}\n");
        for (head, empty) in [("name", "\"\""), ("count", "0u32")] {
            let ty = if head == "name" { "string" } else { "u32" };
            writeln!(
                out,
                "fn __insp_group_{head}(made: bool, at: u32) -> {ty} {{\n    if made {{ match at {{"
            )
            .unwrap();
            for (n, name) in &made {
                let value = if head == "name" {
                    format!("\"{name}\"")
                } else {
                    format!("__InspMade{n}.count as u32")
                };
                writeln!(out, "        {n} => {{ return {value}; }}").unwrap();
            }
            out.push_str("        _ => {}\n    } } else { match at {\n");
            for (slot, &k) in listed.iter().enumerate() {
                let value = match (head, kinds[k].id.is_none()) {
                    ("name", _) => format!("\"{}\"", kinds[k].name),
                    (_, true) => continue,
                    _ => format!("__InspHeld{k}.count as u32"),
                };
                writeln!(out, "        {slot} => {{ return {value}; }}").unwrap();
            }
            writeln!(out, "        _ => {{}}\n    }} }}\n    return {empty};\n}}").unwrap();
        }
        // The most derived prefab comes first.
        out.push_str("fn __insp_copies(__e: entity) -> u32 {\n");
        for (n, name) in self.made.iter().enumerate() {
            writeln!(
                out,
                "    if __e.has({}{name}) {{ return __InspMade{n}.count as u32; }}",
                super::MADE
            )
            .unwrap();
        }
        out.push_str(
            "    return 0u32;\n}\nfn __edit_name(site: u32) -> string {\n    match site {\n",
        );
        for (site, name) in &said.names {
            writeln!(out, "        {site} => {{ return \"{name}\"; }}").unwrap();
        }
        out.push_str("        _ => {}\n    }\n    return \"\";\n}\n");
        let [mut sites, mut facts] = [const { String::new() }; 2];
        for (k, kind) in kinds.iter().enumerate().filter(|(_, kind)| kind.resource) {
            if let Some((_, site, fact)) = said.resources.iter().find(|held| held.0 == kind.name) {
                writeln!(sites, "        {k} => {{ return {site}u32; }}").unwrap();
                writeln!(facts, "        {k} => {{ return {fact}u32; }}").unwrap();
            }
        }
        for (head, arms) in [("site", sites), ("facts", facts)] {
            writeln!(out, "fn __edit_resource_{head}(kind: u32) -> u32 {{\n    match kind {{\n{arms}        _ => {{}}\n    }}\n    return __INSP_NONE;\n}}").unwrap();
        }
    }

    fn shape(&self, ty: Type) -> Option<Shape> {
        Some(match ty {
            Type::Bool => Shape::Plain,
            Type::Int { .. } | Type::Float { .. } => Shape::Number,
            Type::Duration => Shape::Duration,
            Type::String => Shape::Text,
            Type::Entity => Shape::Entity,
            Type::Enum(id) => {
                let name = self.name(id);
                let name = if name.contains('<') { "" } else { name };
                Shape::Enum(name.into())
            }
            Type::Record(id) => {
                let name = self.name(id);
                if name == "Quat" {
                    let angle = || (String::new(), Shape::Angle);
                    return Some(Shape::Record(vec![angle(), angle(), angle()], false));
                }
                if name == "Color" {
                    return Some(Shape::Color);
                }
                let mut fields = Vec::new();
                for index in self.hir.declarations[id.index()].fields.clone() {
                    let name = self.field(index);
                    if name.is_empty() || name.starts_with("__") {
                        return None;
                    }
                    let ty = self.hir.fields[index as usize].ty;
                    fields.push((name.to_owned(), self.shape(ty)?));
                }
                let named = fields.iter().any(|(name, _)| name.len() > 1);
                Shape::Record(fields, named)
            }
            Type::Array(id) => {
                let array = &self.hir.arrays[id.index()];
                if array.length > 64 {
                    return None;
                }
                let item = self.shape(array.element)?;
                Shape::List(vec![item; array.length as usize])
            }
            _ => return None,
        })
    }

    /// The variants of an enum of entities, when all their fields can be written.
    #[allow(clippy::type_complexity)]
    fn state(
        &self,
        kind: &Kind,
    ) -> Option<(Shape, Vec<(String, Vec<(String, Type, String, String)>)>)> {
        if kind.variants.is_empty() {
            return None;
        }
        let mut shapes = Vec::new();
        let mut all = Vec::new();
        for variant in &kind.variants {
            let mut held = Vec::new();
            let mut fields = Vec::new();
            for (name, ty) in &variant.fields {
                held.push((name.clone(), self.shape(*ty)?));
                fields.push((name.clone(), *ty, self.spell(*ty)?, self.blank(*ty)?));
            }
            let named = held.iter().any(|(name, _)| name.len() > 1);
            shapes.push((variant.name.clone(), Shape::Record(held, named)));
            all.push((variant.name.clone(), fields));
        }
        Some((Shape::State(kind.name.clone(), shapes), all))
    }

    /// The name of a type in the generated code.
    fn spell(&self, ty: Type) -> Option<String> {
        Some(match ty {
            Type::Bool => "bool".into(),
            Type::String => "string".into(),
            Type::Duration => "duration".into(),
            Type::Entity => "entity".into(),
            Type::Int { signed, bits } => format!("{}{bits}", if signed { 'i' } else { 'u' }),
            Type::Float { bits } => format!("f{bits}"),
            Type::Enum(id) | Type::Record(id) => self.code(id).into(),
            Type::Array(id) => {
                let array = &self.hir.arrays[id.index()];
                let length = match array.index {
                    Some(names) => self.code(names).into(),
                    None => array.length.to_string(),
                };
                format!("[{}; {length}]", self.spell(array.element)?)
            }
            _ => return None,
        })
    }

    /// One line for each value of a field, in the order of its shape.
    fn tell(&self, out: &mut String, ty: Type, at: &str) {
        let line = |out: &mut String, value: &str| {
            writeln!(out, "    println(\"@edit = {{{value}}}\");").unwrap();
        };
        match ty {
            Type::Duration => line(out, &format!("{at}.seconds()")),
            Type::Entity => line(out, &format!("__insp_label({at})")),
            Type::Record(id) if self.name(id) == "Quat" => {
                for axis in ["x", "y", "z"] {
                    line(out, &format!("__insp_angles({at}).{axis}"));
                }
            }
            Type::Record(id) => {
                for index in self.hir.declarations[id.index()].fields.clone() {
                    let inner = format!("{at}.{}", self.field(index));
                    self.tell(out, self.hir.fields[index as usize].ty, &inner);
                }
            }
            Type::Array(id) => {
                let array = &self.hir.arrays[id.index()];
                for item in 0..array.length {
                    let index = match array.index {
                        Some(names) => self.variant(names, item),
                        None => item.to_string(),
                    };
                    self.tell(out, array.element, &format!("{at}[{index}]"));
                }
            }
            _ => line(out, at),
        }
    }

    /// The functions of `scene.ecs` that know the components.
    pub(super) fn saved(&self, out: &mut String, kinds: &[Kind], facts: &[Facts]) -> Vec<Saved> {
        let mut all = Vec::new();
        let mut types: Vec<String> = Vec::new();
        let mut slot = |ty: String| {
            types
                .iter()
                .position(|known| *known == ty)
                .unwrap_or_else(|| {
                    types.push(ty);
                    types.len() - 1
                })
        };
        let [mut field, mut keep, mut put, mut spread, mut tell] = [const { String::new() }; 5];
        let [mut add, mut drop, mut lose, mut regain] = [const { String::new() }; 4];
        let mut position = u32::MAX;
        for (k, kind) in kinds.iter().enumerate() {
            let code = &kind.code;
            let mut saved = Saved {
                name: kind.name.clone(),
                fields: Vec::new(),
                unit: false,
                blank: None,
            };
            if kind.movable {
                saved.blank = (kind.blank.as_ref())
                    .filter(|blank| !blank.contains("__"))
                    .map(|blank| {
                        let fields = blank.find('{');
                        match fields {
                            Some(at) if kind.variants.is_empty() => blank[at..].to_owned(),
                            _ => blank.clone(),
                        }
                    });
            }
            // The fields: their name, type, and place in the component.
            let mut parts: Vec<(String, Type, String)> = Vec::new();
            // The variants of the states of a resource.
            let mut states: HashMap<&str, &[String]> = HashMap::new();
            if kind.resource {
                let held = self.resources.iter().find(|(name, _)| *name == kind.name);
                for (name, id, variants, bound) in held.into_iter().flat_map(|(_, held)| held) {
                    let ty = match self.hir.declarations[id.index()].result {
                        Some(ty) if variants.is_empty() && !bound => ty,
                        _ => Type::Unit,
                    };
                    if !variants.is_empty() {
                        states.insert(name, variants);
                    }
                    parts.push(((*name).into(), ty, format!("{code}.{name}")));
                }
            }
            if let Some(id) = kind.id.filter(|_| kind.name == "Color") {
                saved.unit = true;
                parts.push((String::new(), Type::Record(id), "__c".into()));
            } else if let Some(id) = kind.id.filter(|_| kind.variants.is_empty() && kind.record) {
                for index in self.hir.declarations[id.index()].fields.clone() {
                    let name = self.field(index);
                    let ty = self.hir.fields[index as usize].ty;
                    parts.push((name.into(), ty, format!("__c.{name}")));
                }
            }
            let state = self.state(kind);
            if let Some((shape, variants)) = &state {
                // One value: its variant and the fields that come with it.
                saved.unit = true;
                saved.fields = vec![(String::new(), Some(shape.clone()))];
                let id = key(k, 0);
                writeln!(field, "        {k} => {{ return {id}u32; }}").unwrap();
                let mut held = String::new();
                for (n, (_, fields)) in variants.iter().enumerate() {
                    for (i, (_, _, spelled, _)) in fields.iter().enumerate() {
                        write!(held, ", v{n}_{i}: {spelled}").unwrap();
                    }
                }
                writeln!(out, "struct __EditState{k}(at: u32, n: u32{held})").unwrap();
                let [mut stores, mut names, mut copies] = [const { String::new() }; 3];
                let [mut puts, mut returns] = [const { String::new() }; 2];
                for (n, (variant, fields)) in variants.iter().enumerate() {
                    let bound = if fields.is_empty() { "" } else { "(__w)" };
                    let mut values = String::new();
                    let mut told = String::new();
                    for (m, (_, others)) in variants.iter().enumerate() {
                        for (i, (name, ty, _, blank)) in others.iter().enumerate() {
                            if m == n {
                                write!(values, ", v{m}_{i}: copy(__w.{name})").unwrap();
                                self.tell(&mut told, *ty, &format!("__w.{name}"));
                            } else {
                                write!(values, ", v{m}_{i}: {blank}").unwrap();
                                let size = self.shape(*ty).map_or(0, |shape| shape.size());
                                told.push_str(&"    println(\"@edit = \");\n".repeat(size));
                            }
                        }
                    }
                    let made = |from: &dyn Fn(usize, &str) -> String| {
                        let fields: Vec<_> = (fields.iter().enumerate())
                            .map(|(i, (name, ..))| format!("{name}: copy({})", from(i, name)))
                            .collect();
                        match fields.is_empty() {
                            true => format!("{code}.{variant}"),
                            false => format!("{code}.{variant} {{{}}}", fields.join(", ")),
                        }
                    };
                    write!(stores, " {variant}{bound} => {{ spawn {{ __EditState{k}: {{at: at, n: {n}u32{values}}} }}; }}").unwrap();
                    write!(
                        names,
                        " {variant}{bound} => {{ println(\"@edit = {variant}\");\n{told} }}"
                    )
                    .unwrap();
                    let shown = made(&|_, name| format!("__w.{name}"));
                    write!(copies, " {variant}{bound} => {{ for __id: entity, &__m: __Site, {code} {{ if __m.id == site && __id != __s {{ __id.add({code}, {shown}); }} }} }}").unwrap();
                    let kept = made(&|i, _| format!("__k.v{n}_{i}"));
                    for (text, term) in [(&mut puts, ""), (&mut returns, "!")] {
                        write!(text, " if __k.n == {n}u32 {{ for __id: entity, &__m: __Site, {term}{code} {{ if __m.id == site {{ __id.add({code}, {kept}); }} }} }}").unwrap();
                    }
                }
                let read = |arms: &str| {
                    let borrow = kind.borrow();
                    format!("if let {borrow}__c = __s[{code}] {{ match __c {{{arms} }} }}")
                };
                writeln!(keep, "        {id} => {{ {} }}", read(&stores)).unwrap();
                writeln!(lose, "        {k} => {{ __edit_keep({id}u32, at); }}").unwrap();
                writeln!(put, "        {id} => {{ for &__k: __EditState{k} {{ if __k.at == at {{{puts} }} }} }}").unwrap();
                writeln!(regain, "        {k} => {{ for &__k: __EditState{k} {{ if __k.at == at {{{returns} }} }} }}").unwrap();
                writeln!(spread, "        {id} => {{ {} }}", read(&copies)).unwrap();
                writeln!(tell, "        {k} => {{ {} }}", read(&names)).unwrap();
            }
            let mut lines = String::new();
            for (f, (name, ty, at)) in parts.iter().enumerate() {
                // A state changes by transition: its place among the variants is kept.
                if let Some(variants) = states.get(&**name) {
                    saved
                        .fields
                        .push((name.clone(), Some(Shape::Enum(String::new()))));
                    let t = slot("u32".into());
                    let id = key(k, f);
                    let [mut names, mut stores, mut puts] = [const { String::new() }; 3];
                    for (n, variant) in variants.iter().enumerate() {
                        write!(names, " {variant} => {{ println(\"@edit = {variant}\"); }}")
                            .unwrap();
                        write!(stores, " {variant} => {{ __v = {n}u32; }}").unwrap();
                        write!(
                            puts,
                            " if __w.v == {n}u32 {{ transition {at} -> {variant}; }}"
                        )
                        .unwrap();
                    }
                    writeln!(lines, "    match {at} {{{names} }}").unwrap();
                    writeln!(keep, "        {id} => {{ mut __v = 0u32; match {at} {{{stores} }} spawn {{ __EditWas{t}: {{at: at, v: __v}} }}; }}").unwrap();
                    writeln!(put, "        {id} => {{ for &__w: __EditWas{t} {{ if __w.at == at {{{puts} }} }} }}").unwrap();
                    continue;
                }
                let parts = (!name.starts_with("__"))
                    .then(|| Some((self.shape(*ty)?, self.spell(*ty)?, self.blank(*ty)?)))
                    .flatten();
                let Some((shape, spelled, blank)) = parts else {
                    saved.fields.push((name.clone(), None));
                    continue;
                };
                saved.fields.push((name.clone(), Some(shape)));
                self.tell(&mut lines, *ty, at);
                let t = slot(spelled.clone());
                let id = key(k, f);
                if kind.name == "Transform3d" && name == "position" {
                    position = id;
                }
                let set = |value: &str| {
                    if saved.unit {
                        let set = |part| format!("__c.{part} = {value}.{part};");
                        ["r", "g", "b"].map(set).join(" ")
                    } else if matches!(ty, Type::String | Type::Record(_) | Type::Array(_)) {
                        format!("{at} = copy({value});")
                    } else {
                        format!("{at} = {value};")
                    }
                };
                let read = if matches!(ty, Type::String | Type::Record(_) | Type::Array(_)) {
                    format!("copy({at})")
                } else {
                    at.clone()
                };
                if kind.resource {
                    writeln!(
                        keep,
                        "        {id} => {{ spawn {{ __EditWas{t}: {{at: at, v: {read}}} }}; }}"
                    )
                    .unwrap();
                    writeln!(put, "        {id} => {{ for &__w: __EditWas{t} {{ if __w.at == at {{ {} }} }} }}", set("__w.v")).unwrap();
                    continue;
                }
                writeln!(keep, "        {id} => {{ if let &__c = __s[{code}] {{ spawn {{ __EditWas{t}: {{at: at, v: {read}}} }}; }} }}").unwrap();
                writeln!(put, "        {id} => {{ for &__w: __EditWas{t} {{ if __w.at == at {{ for &__m: __Site, &mut __c: {code} {{ if __m.id == site {{ {} }} }} }} }} }}", set("__w.v")).unwrap();
                writeln!(spread, "        {id} => {{ mut __v: {spelled} = {blank}; if let &__c = __s[{code}] {{ __v = {read}; }} for &__m: __Site, &mut __c: {code} {{ if __m.id == site {{ {} }} }} }}", set("__v")).unwrap();
            }
            if kind.resource && !lines.is_empty() {
                writeln!(out, "fn __edit_tell{k}() {{\n{lines}}}").unwrap();
                writeln!(tell, "        {k} => {{ __edit_tell{k}(); }}").unwrap();
            } else if !lines.is_empty() {
                writeln!(out, "fn __edit_tell{k}(__c: &{code}) {{\n{lines}}}").unwrap();
                writeln!(
                    tell,
                    "        {k} => {{ if let &__c = __s[{code}] {{ __edit_tell{k}(&__c); }} }}"
                )
                .unwrap();
            }
            // Each leaf and each item of a list belongs to a field.
            if kind.variants.is_empty() && !kind.leaves.is_empty() {
                let of = |path: &str| {
                    let end = path.find(['.', '[']).unwrap_or(path.len());
                    let found = parts.iter().position(|(name, ..)| *name == path[..end]);
                    let found = if saved.unit { Some(0) } else { found };
                    found.filter(|&f| saved.fields[f].1.is_some())
                };
                write!(field, "        {k} => {{").unwrap();
                let single = (kind.leaves.iter().enumerate())
                    .map(|(i, leaf)| (i + 1, i + 1, of(&leaf.path)));
                let lists = (kind.lists.iter()).map(|list| {
                    (
                        list.first,
                        list.first + list.items.len() - 1,
                        of(&kind.leaves[list.leaf].path),
                    )
                });
                let mut ranges: Vec<(usize, usize, Option<usize>)> = Vec::new();
                for (from, to, f) in single.chain(lists) {
                    match ranges.last_mut() {
                        Some(last) if last.2 == f && last.1 + 1 == from => last.1 = to,
                        _ => ranges.push((from, to, f)),
                    }
                }
                for (from, to, f) in ranges {
                    if let Some(f) = f {
                        write!(
                            field,
                            " if at >= {from}u32 && at <= {to}u32 {{ return {}u32; }}",
                            key(k, f)
                        )
                        .unwrap();
                    }
                }
                field.push_str(" }\n");
            }
            if let Some(blank) = kind.blank.as_ref().filter(|_| saved.blank.is_some()) {
                let value = if blank.is_empty() {
                    String::new()
                } else {
                    format!(", {blank}")
                };
                writeln!(add, "        {k} => {{ for __id: entity, &__m: __Site, !{code} {{ if __m.id == site {{ __id.add({code}{value}); }} }} }}").unwrap();
            }
            if kind.movable {
                writeln!(drop, "        {k} => {{ for __id: entity, &__m: __Site, {code} {{ if __m.id == site {{ __id.remove({code}); }} }} }}").unwrap();
                let whole = saved.fields.iter().all(|(_, shape)| shape.is_some());
                if kind.record && kind.variants.is_empty() && whole {
                    writeln!(out, "struct __EditLost{k}(at: u32, v: {code})").unwrap();
                    writeln!(lose, "        {k} => {{ if let &__c = __s[{code}] {{ spawn {{ __EditLost{k}: {{at: at, v: copy(__c)}} }}; }} }}").unwrap();
                    writeln!(regain, "        {k} => {{ for &__w: __EditLost{k} {{ if __w.at == at {{ for __id: entity, &__m: __Site, !{code} {{ if __m.id == site {{ __id.add({code}, copy(__w.v)); }} }} }} }} }}").unwrap();
                } else if state.is_none() && saved.blank.is_some() {
                    writeln!(regain, "        {k} => {{ __edit_add({k}u32, site); }}").unwrap();
                }
            }
            all.push(saved);
        }
        for (t, ty) in types.iter().enumerate() {
            writeln!(out, "struct __EditWas{t}(at: u32, v: {ty})").unwrap();
        }
        writeln!(out, "const __EDIT_POSITION: u32 = {position}u32;").unwrap();
        writeln!(out, "fn __edit_field(key: u32) -> u32 {{\n    let at = key & {}u32;\n    match key >> {FIELD_BITS}u32 {{\n{field}        _ => {{}}\n    }}\n    return __INSP_NONE;\n}}", (1 << FIELD_BITS) - 1).unwrap();
        // Another entity can be chosen before the change is complete.
        let chosen = "let __s = __Edit.of;";
        for (head, arms) in [
            ("keep(field: u32, at: u32)", keep),
            ("put(field: u32, at: u32, site: u32)", put),
            ("spread(field: u32, site: u32)", spread),
        ] {
            writeln!(out, "fn __edit_{head} {{\n    {chosen}\n    match field {{\n{arms}        _ => {{}}\n    }}\n}}").unwrap();
        }
        for (head, arms) in [
            ("tell(kind: u32)", tell),
            ("add(kind: u32, site: u32)", add),
            ("drop(kind: u32, site: u32)", drop),
            ("lose(kind: u32, at: u32)", lose),
            ("regain(kind: u32, at: u32, site: u32)", regain),
        ] {
            writeln!(out, "fn __edit_{head} {{\n    {chosen}\n    match kind {{\n{arms}        _ => {{}}\n    }}\n}}").unwrap();
        }
        // What the source of each entity computes, and what it writes.
        let [mut computed, mut written] = [const { String::new() }; 2];
        for (n, facts) in facts.iter().enumerate() {
            let mut tests = Vec::new();
            for (k, saved) in all.iter().enumerate() {
                for (f, (name, _)) in saved.fields.iter().enumerate() {
                    let is = |(component, field): &(String, Option<String>)| {
                        *component == saved.name
                            && field
                                .as_ref()
                                .is_none_or(|field| field == name || saved.unit)
                    };
                    if facts.computed.iter().any(is) {
                        tests.push(format!("field == {}u32", key(k, f)));
                    }
                }
            }
            if !tests.is_empty() {
                writeln!(
                    computed,
                    "        {n} => {{ return {}; }}",
                    tests.join(" || ")
                )
                .unwrap();
            }
            let tests: Vec<_> = (all.iter().enumerate())
                .filter(|(_, saved)| facts.written.contains(&saved.name))
                .map(|(k, _)| format!("kind == {k}u32"))
                .collect();
            if !tests.is_empty() {
                writeln!(
                    written,
                    "        {n} => {{ return {}; }}",
                    tests.join(" || ")
                )
                .unwrap();
            }
        }
        writeln!(out, "fn __edit_computed(facts: u32, field: u32) -> bool {{\n    match facts {{\n{computed}        _ => {{}}\n    }}\n    return false;\n}}").unwrap();
        writeln!(out, "fn __edit_written(facts: u32, kind: u32) -> bool {{\n    match facts {{\n{written}        _ => {{}}\n    }}\n    return false;\n}}").unwrap();
        all
    }
}
