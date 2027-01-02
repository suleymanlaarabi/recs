//! `recs edit`: the build of a scene that the editor changes, and the text that
//! follows. Each entity written in the source gets a `__Site` with its number,
//! so the running world can name the line that made it. A query reads it, so the
//! compiler folds none of these entities. A resource has a number too: its lines
//! are its fields. `scene.ecs` is the editor itself.
use super::editor::{self, Facts, SITE, Said, Saved, Shape};
use crate::source::{FileId, Program, render_diagnostics};
use crate::syntax::ast::{Ast, Decl, WorldKey};
use crate::syntax::{TokenKind as Kind, scene_properties};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

mod text;
use text::{Names, lex, parts};

const SHELL: &str = concat!(include_str!("scene.ecs"), include_str!("scene/tree.ecs"));
/// What the edited scene itself names, known before the editor is written. The
/// second camera draws the arrows over the scene.
const MARKS: &str = "use engine;
struct __Site(id: u32 = 0u32, facts: u32 = 0u32)
__edit_eye : Camera3d {}
__edit_over : Camera3d {}
";
/// The layer of the arrows.
const VIEWS: &str = "(View, __edit_eye): {order: 1000} \
    (View, __edit_over): {order: 1001, layers: 9223372036854775808u64, overlay: true} ";

/// The sources of an edited scene, and the changes made to them.
pub struct Scene {
    files: Vec<(PathBuf, String)>,
    sites: Vec<Site>,
    /// The components by the number that the editor prints.
    saved: Vec<Saved>,
    changes: Vec<Change>,
    done: usize,
    asked: Option<Asked>,
}

/// An entity of the source, or a resource.
struct Site {
    file: usize,
    /// The place after its brace.
    at: usize,
    /// Its lines are the fields of a resource with their first value.
    resource: bool,
    lines: Vec<Line>,
    /// The properties that its prefab gives a name.
    names: Arc<Vec<Property>>,
}

/// A component or a property written in an entity.
#[derive(Clone)]
struct Line {
    name: String,
    whole: Range<usize>,
    value: Option<Range<usize>>,
}

/// A property, its component, and its field unless it is the whole value.
#[derive(Clone)]
struct Property {
    name: String,
    component: String,
    field: Option<String>,
}

/// A change to the text, and what it does to the lines of the entity.
struct Part {
    range: Range<usize>,
    new: String,
    effect: Effect,
}

enum Effect {
    /// A value inside a line.
    Value,
    /// A line, with its name and its place in the new text.
    Line(String, usize),
    /// The line with this name had no value.
    Valued(String),
    Gone(String),
}

struct Change {
    site: usize,
    at: usize,
    old: String,
    new: String,
    before: Vec<Line>,
    after: Vec<Line>,
}

/// What the lines that the editor prints one by one ask for.
#[derive(Default)]
struct Asked {
    /// The entity, the component and the field. Without them, these are the
    /// values before the change.
    target: Option<[usize; 3]>,
    was: Vec<String>,
    now: Vec<String>,
}

/// Turn the program into its edit build. Its systems do not run.
pub fn edit(program: &mut Program) -> Result<Scene, String> {
    let starts: Vec<_> = (program.files())
        .map(|(path, start)| (path.to_owned(), start))
        .collect();
    let (systems, window, mut sites, facts, names, held) = {
        let source = program.source(FileId(0));
        let failure = |diagnostics: Vec<_>| {
            let mut out = String::new();
            render_diagnostics(&mut out, &source, &diagnostics).unwrap();
            out
        };
        let ast = crate::parse_compact(&source).map_err(failure)?;
        let hir = crate::lower_compact(&source).map_err(failure)?;
        let (window, _) = editor::window(&hir, &source)
            .ok_or("recs: edit: the program needs a Window in its scene")?;
        let text = source.text();
        let mut systems: Vec<Range<usize>> = Vec::new();
        for (_, node) in ast.declarations() {
            let range = node.span.range();
            if matches!(node.kind, Decl::System { .. } | Decl::Handler { .. })
                && let Some(text) = text.get(range.clone())
                && let head = text.strip_prefix("private ").unwrap_or(text)
                && (head.starts_with("system ") || head.starts_with("on "))
                && let Some(body) = body(text)
            {
                systems.push(range.start + body.start..range.start + body.end);
            }
        }
        let named = |at: u32, name: &str| {
            (text[at as usize..].strip_prefix(name))
                .is_some_and(|rest| !rest.starts_with(|c: char| c == '_' || c.is_alphanumeric()))
        };
        // A window without a name of its own is called after its prefab.
        let window = (ast.sites.iter().find(|site| named(site.name, window)))
            .or_else(|| ast.sites.iter().find(|site| named(site.name, "Window")))
            .ok_or("recs: edit: the window must be written in the scene")?
            .at as usize;
        let (mut sites, facts, names) = read(&ast, &source, &starts);
        let held = resources(&ast, &source, &starts, &mut sites);
        (systems, window, sites, facts, names, held)
    };
    let text = program.source(FileId(0)).text().to_owned();
    let mut files = Vec::new();
    for (i, (path, start)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(text.len(), |next| next.1 - 1);
        files.push((path.clone(), text[*start..end].to_owned()));
    }
    for range in systems {
        program.blank(range);
    }
    let mut known: Vec<Facts> = Vec::new();
    let mut places: HashMap<Facts, usize> = HashMap::new();
    let marks: Vec<_> = (facts.into_iter().enumerate())
        .map(|(id, facts)| {
            let index = *places.entry(facts).or_insert_with_key(|facts| {
                known.push(facts.clone());
                known.len() - 1
            });
            let at = starts[sites[id].file].1 + sites[id].at;
            let views = if at == window { VIEWS } else { "" };
            (at, format!(" {SITE}: {{{id}u32, {index}u32}} {views}"))
        })
        .collect();
    for (at, mark) in marks.into_iter().rev() {
        program.rewrite(at..at, &mark);
    }
    program.link_generated("marks.ecs", MARKS)?;
    let resources = (held.into_iter())
        .map(|(name, site, facts)| {
            known.push(facts);
            (name, site, known.len() - 1)
        })
        .collect();
    let said = Said {
        facts: known,
        names,
        resources,
    };
    let saved = editor::link(program, SHELL, Some(&said))?;
    sites.shrink_to_fit();
    Ok(Scene {
        files,
        sites,
        saved,
        changes: Vec::new(),
        done: 0,
        asked: None,
    })
}

/// The name at a place of the text.
fn word(text: &str, at: u32) -> &str {
    let rest = &text[at as usize..];
    let end = rest.find(|c: char| c != '_' && !c.is_alphanumeric());
    &rest[..end.unwrap_or(rest.len())]
}

/// The names of the program that a written value can use.
fn names<'a>(ast: &Ast<'_>, source: &crate::source::Source<'a>) -> Names<'a> {
    let spelling = |symbol| ast.spelling(source, symbol).unwrap_or("");
    let entities = ast.sites.iter().map(|site| word(source.text(), site.name));
    let mut names = Names {
        entities: entities.collect(),
        types: HashSet::new(),
        variants: HashSet::new(),
    };
    for (_, node) in ast.declarations() {
        match node.kind {
            Decl::Struct { name, .. } => {
                names.types.insert(spelling(name.symbol));
            }
            Decl::Enum { name, variants } => {
                names.types.insert(spelling(name.symbol));
                let variants = ast.variants(variants).iter();
                (names.variants).extend(variants.map(|name| spelling(name.symbol)));
            }
            _ => {}
        }
    }
    names
}

/// The resources of the source, added to the sites: the name of each one, its
/// number, and the fields whose first value is code.
fn resources(
    ast: &Ast<'_>,
    source: &crate::source::Source<'_>,
    starts: &[(PathBuf, usize)],
    sites: &mut Vec<Site>,
) -> Vec<(String, usize, Facts)> {
    let text = source.text();
    let names = names(ast, source);
    let mut found: Vec<(String, usize, Facts)> = Vec::new();
    for (id, path) in ast.grouped() {
        let Some((group, field)) = path.split_once('.') else {
            continue;
        };
        let node = ast.declaration(id);
        let value = match node.kind {
            Decl::Global { value, .. } => ast.expression(value).span.range(),
            Decl::State { initial, .. } => initial.span.range(),
            _ => continue,
        };
        // A buffer without a first value has nothing to write over.
        let whole = node.span.range().start..value.end;
        if field.contains('.') || value.start <= whole.start {
            continue;
        }
        let Some(written) = text.get(value.clone()) else {
            continue;
        };
        let file = starts.partition_point(|(_, start)| *start <= whole.start) - 1;
        let (path, start) = &starts[file];
        // The standard library is not a file of the user.
        if !path.is_file() {
            continue;
        }
        let at = (found.iter().position(|(name, ..)| name == group)).unwrap_or_else(|| {
            found.push((group.to_owned(), sites.len(), Facts::default()));
            sites.push(Site {
                file,
                at: whole.start - start,
                resource: true,
                lines: Vec::new(),
                names: Arc::default(),
            });
            found.len() - 1
        });
        let (_, site, facts) = &mut found[at];
        if !names.literal(written) {
            (facts.computed).push((group.to_owned(), Some(field.to_owned())));
        }
        sites[*site].lines.push(Line {
            name: field.to_owned(),
            whole: whole.start - start..whole.end - start,
            value: Some(value.start - start..value.end - start),
        });
    }
    found
}

/// The entities of the source in their order, and what each one says.
fn read(
    ast: &Ast<'_>,
    source: &crate::source::Source<'_>,
    starts: &[(PathBuf, usize)],
) -> (Vec<Site>, Vec<Facts>, Vec<(usize, String)>) {
    let text = source.text();
    let spelling = |symbol| ast.spelling(source, symbol).unwrap_or("");
    let word = |at: u32| word(text, at);
    let names = names(ast, source);
    let mut records: HashMap<&str, Vec<&str>> = HashMap::new();
    for (_, node) in ast.declarations() {
        if let Decl::Struct { name, fields } = node.kind {
            let fields = ast.fields(fields).iter();
            let fields = fields.map(|field| spelling(field.name.symbol)).collect();
            records.insert(spelling(name.symbol), fields);
        }
    }
    let mut order: Vec<_> = ast.sites.iter().collect();
    order.sort_by_key(|site| site.at);
    order.dedup_by_key(|site| site.at);
    let mut properties = HashMap::new();
    let mut sites = Vec::new();
    let mut all = Vec::new();
    let mut given = Vec::new();
    for site in order {
        let exposed = (properties.entry(site.base))
            .or_insert_with(|| Arc::new(exposed(ast, site.base, &spelling, &records)));
        let exposed = Arc::clone(exposed);
        let file = starts.partition_point(|(_, start)| *start <= site.at as usize) - 1;
        let start = starts[file].1;
        let mut facts = Facts::default();
        let mut lines = Vec::new();
        for entry in ast.entries(site.entries) {
            let whole = entry.span.range();
            let (WorldKey::Component(_), Some(written)) = (entry.key, text.get(whole.clone()))
            else {
                continue;
            };
            let colon = entry.value.and_then(|_| written.find(':'));
            let name = written[..colon.unwrap_or(written.len())].trim().to_owned();
            let value = colon.map(|colon| {
                let rest = &written[colon + 1..];
                whole.end - rest.trim_start().len()..whole.end
            });
            let literal = value.clone().is_none_or(|at| names.literal(&text[at]));
            match exposed.iter().find(|property| property.name == name) {
                Some(property) if !literal => {
                    (facts.computed).push((property.component.clone(), property.field.clone()));
                }
                Some(_) => {}
                None if name == "look_at" => {
                    (facts.computed).push(("Transform3d".into(), Some("rotation".into())));
                }
                None => {
                    facts.written.push(name.clone());
                    if let Some(at) = value.clone().filter(|_| !literal) {
                        let fields = records.get(&*name).map_or(&[][..], |fields| fields);
                        match parts(&text[at.clone()], Kind::LBrace) {
                            Some((_, list)) => {
                                for (i, (field, part)) in list.into_iter().enumerate() {
                                    if !names
                                        .literal(&text[at.start + part.start..at.start + part.end])
                                    {
                                        let field =
                                            field.or_else(|| Some((*fields.get(i)?).into()));
                                        facts.computed.push((name.clone(), field));
                                    }
                                }
                            }
                            None => facts.computed.push((name.clone(), None)),
                        }
                    }
                }
            }
            let local = |range: Range<usize>| range.start - start..range.end - start;
            lines.push(Line {
                name,
                whole: local(whole),
                value: value.map(local),
            });
        }
        // `door : Cube {}`, or `door {}` without a prefab.
        let name = word(site.name);
        if name != spelling(site.base) || name.starts_with(|c: char| c.is_lowercase()) {
            given.push((sites.len(), name.to_owned()));
        }
        facts.computed.sort();
        facts.written.sort();
        sites.push(Site {
            file,
            at: site.at as usize - start,
            resource: false,
            lines,
            names: exposed,
        });
        all.push(facts);
    }
    (sites, all, given)
}

/// The properties that an entity of a prefab accepts.
fn exposed<'a>(
    ast: &Ast<'_>,
    prefab: crate::syntax::ast::Symbol,
    spelling: &impl Fn(crate::syntax::ast::Symbol) -> &'a str,
    records: &HashMap<&str, Vec<&str>>,
) -> Vec<Property> {
    let mut found: Vec<Property> = Vec::new();
    let mut add = |name: &str, component: &str, field: Option<&str>| {
        if !found.iter().any(|property| property.name == name) {
            found.push(Property {
                name: name.into(),
                component: component.into(),
                field: field.map(str::to_owned),
            });
        }
    };
    let mut at = Some(prefab);
    for _ in 0..64 {
        let Some(symbol) = at else { break };
        let Some((base, own)) = ast.exposures.get(&symbol) else {
            // A component of the engine used as a prefab.
            let root = spelling(symbol);
            let list = scene_properties(|name| name == root);
            let fields = records.get(root).map_or(&[][..], |fields| fields);
            for name in list.iter().filter(|name| fields.contains(name)) {
                add(name, root, Some(name));
            }
            if !list.is_empty() && root != "Window" {
                for name in ["position", "rotation", "scale"] {
                    add(name, "Transform3d", Some(name));
                }
            }
            break;
        };
        for &(name, component, field) in own {
            add(spelling(name), spelling(component), field.map(spelling));
        }
        at = *base;
    }
    found
}

impl Scene {
    /// Follow a line that the editor printed, unless it is one of the program.
    /// The file is written as soon as the change is complete.
    pub fn follow(&mut self, line: &str) -> Option<Result<(), String>> {
        let Some(rest) = line.strip_prefix("@edit ") else {
            // The rest of a text with several lines.
            let asked = self.asked.as_mut()?;
            let values = if asked.target.is_some() {
                &mut asked.now
            } else {
                &mut asked.was
            };
            let last = values.last_mut()?;
            last.push('\n');
            last.push_str(line);
            return Some(Ok(()));
        };
        if let Some(value) = rest.strip_prefix("=") {
            let asked = self.asked.as_mut()?;
            let value = value.strip_prefix(' ').unwrap_or(value).to_owned();
            if asked.target.is_some() {
                asked.now.push(value);
            } else {
                asked.was.push(value);
            }
            return Some(Ok(()));
        }
        let mut words = rest.split_whitespace();
        let head = words.next().unwrap_or("");
        let ids: Vec<usize> = words.filter_map(|word| word.parse().ok()).collect();
        let done = match (head, &*ids) {
            ("was", _) => {
                self.asked = Some(Asked::default());
                Ok(())
            }
            ("set", &[site, kind, field]) => {
                if let Some(asked) = &mut self.asked {
                    asked.target = Some([site, kind, field]);
                }
                Ok(())
            }
            ("end", _) => match self.asked.take() {
                Some(Asked {
                    target: Some(target),
                    was,
                    now,
                }) => {
                    let change = self.set(target, &was, &now);
                    self.write(target[0], change)
                }
                _ => Ok(()),
            },
            ("add", &[site, kind]) => {
                let change = self.add(site, kind);
                self.write(site, change)
            }
            ("drop", &[site, kind]) => {
                let change = self.drop(site, kind);
                self.write(site, change)
            }
            ("undo", _) if self.done > 0 => {
                self.done -= 1;
                self.apply(self.done, true)
            }
            ("redo", _) if self.done < self.changes.len() => {
                self.done += 1;
                self.apply(self.done - 1, false)
            }
            _ => Ok(()),
        };
        Some(done.map_err(|error| format!("recs: edit: {error}")))
    }

    /// Where the value of a field goes, and its text.
    fn set(
        &self,
        [site, kind, field]: [usize; 3],
        was: &[String],
        now: &[String],
    ) -> Result<Part, String> {
        let part = |range, new| Part {
            range,
            new,
            effect: Effect::Value,
        };
        let (site, saved) = self.find(site, kind)?;
        let text = &self.files[site.file].1;
        let whole: usize = (saved.fields.iter())
            .filter_map(|(_, shape)| Some(shape.as_ref()?.size()))
            .sum();
        if was.len() != whole || now.len() != whole {
            return Err(format!("{} has other values than expected", saved.name));
        }
        // The values of each field that has some.
        let mut at = 0;
        let mut fields: Vec<(&str, Option<(&Shape, Range<usize>)>)> = Vec::new();
        for (name, shape) in &saved.fields {
            let held = shape.as_ref().map(|shape| {
                let range = at..at + shape.size();
                at = range.end;
                (shape, range)
            });
            fields.push((name, held));
        }
        let (name, Some((shape, range))) = fields[field].clone() else {
            return Err(format!("a scene cannot write this field of {}", saved.name));
        };
        let all = now;
        let (was, now) = (&was[range.clone()], &now[range]);
        if site.resource {
            let line = site.lines.iter().find(|line| line.name == name);
            let value = (line.and_then(|line| line.value.clone()))
                .ok_or_else(|| format!("{}.{name} has no first value", saved.name))?;
            let new = shape.again(&text[value.clone()], was, now)?;
            return Ok(part(value, new));
        }
        let fits = |property: &&Property| {
            property.component == saved.name
                && match &property.field {
                    Some(field) => field == name,
                    None => saved.unit,
                }
        };
        let property = site.names.iter().find(fits);
        // The line that says it now: a property, else the component.
        if let Some(property) = property
            && let Some(line) = site.lines.iter().rfind(|line| line.name == property.name)
            && let Some(value) = line.value.clone()
        {
            let new = shape.again(&text[value.clone()], was, now)?;
            return Ok(part(value, new));
        }
        let Some(line) = site.lines.iter().rfind(|line| line.name == saved.name) else {
            // The prefab gives the component, or the engine does.
            let line = match property {
                Some(property) => format!("{}: {}", property.name, shape.text(now)?),
                None if saved.unit => format!("{}: {}", saved.name, shape.text(now)?),
                None => entire(saved, &fields, all)?,
            };
            return Ok(self.insert(site, &line));
        };
        let Some(value) = line.value.clone() else {
            let end = line.whole.end;
            let new = if saved.unit {
                format!(": {}", shape.text(now)?)
            } else {
                format!(": {{{name}: {}}}", shape.text(now)?)
            };
            return Ok(Part {
                range: end..end,
                new,
                effect: Effect::Valued(saved.name.clone()),
            });
        };
        let old = &text[value.clone()];
        if saved.unit {
            return Ok(part(value, shape.again(old, was, now)?));
        }
        let (inside, list) =
            parts(old, Kind::LBrace).ok_or_else(|| format!("code computes {}", saved.name))?;
        let named = list.iter().any(|(name, _)| name.is_some());
        let written = if named {
            (list.iter()).find(|(given, _)| given.as_deref() == Some(name))
        } else {
            list.get(field)
        };
        let base = value.start;
        if let Some((_, at)) = written {
            let new = shape.again(&old[at.clone()], was, now)?;
            return Ok(part(base + at.start..base + at.end, new));
        }
        let new = shape.text(now)?;
        if named || list.is_empty() {
            let end = base + list.last().map_or(inside.start, |(_, part)| part.end);
            let comma = if list.is_empty() { "" } else { ", " };
            return Ok(part(end..end, format!("{comma}{name}: {new}")));
        }
        // Values in order, then one further away: give them their names.
        let given: Vec<_> = (list.iter().zip(&fields))
            .map(|((_, part), (name, _))| format!("{name}: {}", &old[part.clone()]))
            .collect();
        let new = format!("{}, {name}: {new}", given.join(", "));
        Ok(part(base + inside.start..base + inside.end, new))
    }

    fn add(&self, site: usize, kind: usize) -> Result<Part, String> {
        let (site, saved) = self.find(site, kind)?;
        let line = match saved.blank.as_deref() {
            None => return Err(format!("a scene cannot add {}", saved.name)),
            Some("") => saved.name.clone(),
            Some(value) => format!("{}: {value}", saved.name),
        };
        Ok(self.insert(site, &line))
    }

    fn drop(&self, site: usize, kind: usize) -> Result<Part, String> {
        let (site, saved) = self.find(site, kind)?;
        let line = (site.lines.iter().rfind(|line| line.name == saved.name))
            .ok_or_else(|| format!("{} comes from a prefab", saved.name))?;
        let text = &self.files[site.file].1;
        let Range { mut start, mut end } = line.whole;
        let rest = &text[end..];
        let after = rest.trim_start_matches([' ', '\t']);
        if after.starts_with(['\n', '\r']) {
            let before = text[..start].trim_end_matches([' ', '\t']);
            start = before.strip_suffix('\n').unwrap_or(before).len();
        } else {
            end += rest.len() - after.len();
        }
        Ok(Part {
            range: start..end,
            new: String::new(),
            effect: Effect::Gone(saved.name.clone()),
        })
    }

    fn find(&self, site: usize, kind: usize) -> Result<(&Site, &Saved), String> {
        (self.sites.get(site).zip(self.saved.get(kind))).ok_or_else(|| "unknown entity".into())
    }

    /// A line after the brace of an entity. The next one shows how the body is
    /// laid out.
    fn insert(&self, site: &Site, line: &str) -> Part {
        let text = &self.files[site.file].1;
        // A value before `(View, camera)` would be a call.
        let mut at = site.at;
        while let Some(pair) = pair(&text[at..]) {
            at += pair;
        }
        let rest = &text[at..];
        let below = rest
            .split_once('\n')
            .filter(|(first, _)| first.trim().is_empty());
        let (before, after) = match below {
            Some((_, next)) => {
                let body = next.trim_start_matches([' ', '\t']);
                let mut indent = next[..next.len() - body.len()].to_owned();
                if body.starts_with('}') {
                    indent.push_str("    ");
                }
                (format!("\n{indent}"), "")
            }
            None => (
                " ".into(),
                if rest.starts_with([' ', '\t']) {
                    ""
                } else {
                    " "
                },
            ),
        };
        let end = line.find(':').unwrap_or(line.len());
        Part {
            range: at..at,
            new: format!("{before}{line}{after}"),
            effect: Effect::Line(line[..end].into(), before.len()),
        }
    }

    /// Make a change, and keep it for undo. One that cannot be written counts
    /// too: the editor undoes it like the others.
    fn write(&mut self, site: usize, part: Result<Part, String>) -> Result<(), String> {
        self.changes.truncate(self.done);
        self.done += 1;
        let before = self
            .sites
            .get(site)
            .map_or(Vec::new(), |site| site.lines.clone());
        let mut change = Change {
            site,
            at: 0,
            old: String::new(),
            new: String::new(),
            after: before.clone(),
            before,
        };
        let part = match part {
            Ok(part) => part,
            Err(error) => {
                self.changes.push(change);
                return Err(format!("{error}. This change is not in the file"));
            }
        };
        let Range { start, end } = part.range;
        change.at = start;
        change.old = self.files[self.sites[site].file].1[start..end].to_owned();
        change.new = part.new;
        let size = change.new.len();
        let place = |at: usize| {
            if at >= end {
                at + size - (end - start)
            } else {
                at
            }
        };
        for line in &mut change.after {
            line.whole = place(line.whole.start)..place(line.whole.end);
            line.value = line.value.clone().map(|at| place(at.start)..place(at.end));
        }
        match part.effect {
            Effect::Value => {}
            Effect::Line(name, at) => {
                let text = change.new[at..].trim_end();
                let whole = start + at..start + at + text.len();
                let value = text.find(':').map(|colon| {
                    let value = text[colon + 1..].trim_start().len();
                    whole.end - value..whole.end
                });
                change.after.push(Line { name, whole, value });
            }
            Effect::Valued(name) => {
                if let Some(line) = change.after.iter_mut().rfind(|line| line.name == name) {
                    line.value = Some(start + 2..start + size);
                }
            }
            Effect::Gone(name) => {
                if let Some(at) = change.after.iter().rposition(|line| line.name == name) {
                    change.after.remove(at);
                }
            }
        }
        self.changes.push(change);
        self.apply(self.done - 1, false)
    }

    fn apply(&mut self, index: usize, back: bool) -> Result<(), String> {
        let change = &self.changes[index];
        let (from, to, lines) = if back {
            (&change.new, &change.old, &change.before)
        } else {
            (&change.old, &change.new, &change.after)
        };
        if from == to {
            return Ok(());
        }
        let file = self.sites[change.site].file;
        let (path, text) = &mut self.files[file];
        let failure = |path: &PathBuf, error| format!("{}: {error}", path.display());
        let on_disk = std::fs::read_to_string(&*path).map_err(|error| failure(path, error))?;
        if on_disk != *text {
            return Err(format!(
                "{} changed outside of the editor, nothing was written: start it again",
                path.display()
            ));
        }
        let end = change.at + from.len();
        text.replace_range(change.at..end, to);
        let place = |at: &mut usize| {
            if *at >= end {
                *at = *at + to.len() - from.len();
            }
        };
        for site in self.sites.iter_mut().filter(|site| site.file == file) {
            // What goes in after a brace belongs to its entity.
            if site.at > change.at {
                place(&mut site.at);
            }
            for line in &mut site.lines {
                place(&mut line.whole.start);
                place(&mut line.whole.end);
                if let Some(value) = &mut line.value {
                    place(&mut value.start);
                    place(&mut value.end);
                }
            }
        }
        self.sites[change.site].lines = lines.clone();
        std::fs::write(&*path, text).map_err(|error| failure(path, error))
    }
}

/// The end of a relation such as `(View, camera): {order: 1}` at the start.
fn pair(text: &str) -> Option<usize> {
    if !text.trim_start().starts_with('(') {
        return None;
    }
    let mut depth = 0;
    let list = lex(text);
    for (i, token) in list.iter().enumerate() {
        match token.kind {
            Kind::LParen | Kind::LBrace => depth += 1,
            Kind::RParen | Kind::RBrace => depth -= 1,
            _ => {}
        }
        if depth == 0
            && token.kind != Kind::Colon
            && !matches!(list.get(i + 1)?.kind, Kind::Colon)
            && !(token.kind == Kind::Name && list.get(i + 1)?.kind == Kind::LBrace)
        {
            return Some(token.end as usize);
        }
    }
    None
}

/// A component that replaces the one of the prefab: all its fields.
fn entire(
    saved: &Saved,
    fields: &[(&str, Option<(&Shape, Range<usize>)>)],
    values: &[String],
) -> Result<String, String> {
    let mut out = Vec::new();
    for (name, held) in fields.iter().filter(|(name, _)| !name.starts_with("__")) {
        let Some((shape, range)) = held else {
            return Err(format!(
                "{} comes from a prefab, and a scene cannot write its field {name}",
                saved.name
            ));
        };
        out.push(format!("{name}: {}", shape.text(&values[range.clone()])?));
    }
    Ok(format!("{}: {{{}}}", saved.name, out.join(", ")))
}

/// The inside of the last block of a declaration. Its name and its order stay:
/// other declarations can name it.
fn body(text: &str) -> Option<Range<usize>> {
    let mut depth = 0;
    let mut open = None;
    for token in &lex(text) {
        match token.kind {
            Kind::LBrace => {
                if depth == 0 {
                    open = Some(token.end as usize);
                }
                depth += 1;
            }
            Kind::RBrace => depth -= 1,
            _ => {}
        }
    }
    Some(open?..text.rfind('}')?).filter(|body| body.start <= body.end)
}
