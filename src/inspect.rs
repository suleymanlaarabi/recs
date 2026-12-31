//! `recs run --state`: a generated `Shutdown` system prints the selected state.
//! It uses ordinary queries, so storage and scheduling need no special case.
mod control;
mod editor;
mod interface;
mod mesh;
mod play;
mod surfaces;
pub use control::control;
pub use editor::panel;
pub use interface::Interface;
pub use mesh::{meshes, triangles};
pub use play::{Expectation, Image, Scenario, stage};
pub use surfaces::{Conflict, Conflicts, conflicts, probe};

use crate::source::{FileId, Program, Source, render_diagnostics};
use crate::syntax::ast::{Ast, Decl, Name, TypeRef};
use std::collections::HashMap;
use std::fmt::Write;

/// Rows printed per component. The total is always printed.
const ROWS: u32 = 20;
/// Nested records deeper than this print as `…`.
const DEPTH: usize = 4;
/// Before the name of a mesh: the tag that the parser adds to each entity
/// placed from this mesh, when the program declares it.
pub(crate) const PLACED: &str = "__Placed_";

/// Append a system that prints each name of the comma-separated list: a
/// component, tag, state or global variable.
pub fn print_state(program: &mut Program, names: &str) -> Result<(), String> {
    let source = program.source(FileId(0));
    let ast = crate::parse_compact(&source).map_err(|diagnostics| {
        let mut out = String::new();
        render_diagnostics(&mut out, &source, &diagnostics).unwrap();
        out
    })?;
    let mut printer = Printer {
        ast: &ast,
        source: &source,
        declarations: HashMap::new(),
        tags: String::new(),
    };
    for (_, node) in ast.declarations() {
        let (Decl::Struct { name, .. }
        | Decl::Tag { name }
        | Decl::State { name, .. }
        | Decl::Enum { name, .. }
        | Decl::Global { name, .. }) = node.kind
        else {
            continue;
        };
        if ast.grouped_global(name.symbol).is_none() {
            printer.declarations.insert(printer.text(name), node.kind);
        }
    }
    for (id, path) in ast.grouped() {
        printer.declarations.insert(path, ast.declaration(id).kind);
    }
    let mut body = String::new();
    for name in names.split(',').map(str::trim) {
        printer.print(name, &mut body)?;
    }
    let tags = printer.tags;
    let system = format!("{tags}system __recs_print_state in Shutdown {{\n{body}}}\n");
    program.append(&system);
    Ok(())
}

struct Printer<'a> {
    ast: &'a Ast<'a>,
    source: &'a Source<'a>,
    declarations: HashMap<&'a str, Decl>,
    /// Declarations of the tags of the printed meshes.
    tags: String,
}

impl<'a> Printer<'a> {
    fn text(&self, name: Name) -> &'a str {
        self.ast.spelling(self.source, name.symbol).unwrap_or("")
    }

    fn print(&mut self, name: &str, out: &mut String) -> Result<(), String> {
        match self.declarations.get(name) {
            Some(Decl::Struct { fields, .. }) => {
                let value = self.record(*fields, "__v", 0);
                let binding = if value.contains("{__v") {
                    format!("&__v: {name}")
                } else {
                    name.to_owned()
                };
                rows(out, name, &binding, &format!(" {value}"));
            }
            Some(Decl::Tag { .. }) => rows(out, name, name, ""),
            Some(Decl::State { variants, .. }) => {
                for &variant in self.ast.variants(*variants) {
                    let variant = self.text(variant);
                    writeln!(
                        out,
                        "    if {name}.{variant} {{ println(\"{name} = {variant}\"); }}"
                    )
                    .unwrap();
                }
            }
            // A bound field of a resource is read like the others.
            Some(Decl::Global { ty, .. } | Decl::Derive { ty, .. }) => {
                let value = match ty {
                    Some(ty) => self.value(*ty, name, 0),
                    None => format!("{{{name}}}"),
                };
                writeln!(out, "    println(\"{name} = {value}\");").unwrap();
            }
            _ if self.meshes().any(|mesh| mesh == name) => {
                let tag = format!("{PLACED}{name}");
                let binding = format!("{tag}, __t: Transform3d");
                let value = " position {__t.position.x} {__t.position.y} {__t.position.z}";
                rows(out, name, &binding, value);
                writeln!(self.tags, "tag {tag}()").unwrap();
            }
            _ => {
                let close = self
                    .declarations
                    .iter()
                    .filter(|(_, decl)| !matches!(decl, Decl::Enum { .. }))
                    .map(|(known, _)| *known)
                    .chain(self.meshes())
                    .map(|known| (distance(name, known), known))
                    .filter(|(cost, _)| *cost <= 1 + name.len() / 4)
                    .min();
                let hint = close.map_or_else(String::new, |(_, known)| {
                    format!(", did you mean `{known}`?")
                });
                return Err(format!(
                    "recs: --state: `{name}` is not a component, tag, state, global or placed mesh{hint}"
                ));
            }
        }
        Ok(())
    }

    /// The meshes that the program places or spawns.
    fn meshes(&self) -> impl Iterator<Item = &'a str> {
        let (ast, source) = (self.ast, self.source);
        ast.placed
            .iter()
            .filter_map(move |&mesh| ast.spelling(source, mesh))
    }

    fn record(
        &self,
        fields: crate::syntax::ast::List<crate::syntax::ast::Field>,
        path: &str,
        depth: usize,
    ) -> String {
        let fields: Vec<_> = self
            .ast
            .fields(fields)
            .iter()
            .filter(|field| !self.text(field.name).starts_with("__"))
            .map(|field| {
                let name = self.text(field.name);
                let value = self.value(field.ty, &format!("{path}.{name}"), depth + 1);
                format!("{name}: {value}")
            })
            .collect();
        format!("\\{{{}\\}}", fields.join(", "))
    }

    /// The interpolated text of a value, inside a string literal.
    fn value(&self, ty: TypeRef, path: &str, depth: usize) -> String {
        if ty.buffer {
            return format!("{{{path}.count}} items");
        }
        if !self.ast.args(ty.dims).is_empty() || depth > DEPTH {
            return "…".into();
        }
        let name = self.text(ty.name);
        match self.declarations.get(name) {
            Some(Decl::Struct { fields, .. }) => self.record(*fields, path, depth),
            Some(Decl::Enum { .. }) => format!("{{{path}}}"),
            _ if name == "string" => format!("\\\"{{{path}}}\\\""),
            _ if matches!(name, "bool" | "f32" | "f64" | "duration" | "entity")
                || name
                    .strip_prefix(['i', 'u'])
                    .is_some_and(|bits| matches!(bits, "8" | "16" | "32" | "64")) =>
            {
                format!("{{{path}}}")
            }
            _ => "…".into(),
        }
    }
}

fn rows(out: &mut String, name: &str, binding: &str, value: &str) {
    write!(
        out,
        "    mut __n_{name} = 0u32;
    println(\"{name}:\");
    for __id: entity, {binding} {{
        if __n_{name} < {ROWS} {{ println(\"  #{{__id}}{value}\"); }}
        __n_{name} += 1;
    }}
    println(\"  total {{__n_{name}}}\");
"
    )
    .unwrap();
}

/// Edit distance, for a misspelled name.
fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let cost = corner + usize::from(!x.eq_ignore_ascii_case(&y));
            corner = row[j + 1];
            row[j + 1] = cost.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
