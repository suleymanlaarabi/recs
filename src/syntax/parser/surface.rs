//! A `surface` is a component and the pure function that shades its entities.
use super::*;
use crate::syntax::engine;

impl<'a, T: TokenStream> Parser<'a, T> {
    /// `surface Name(fields) { body }` declares the component `Name` and the
    /// overload `shade(self: Name, p: SurfacePoint) -> Material`, whose body
    /// reads the fields by their own names.
    pub(super) fn surface_declaration(&mut self) -> Parsed<Decl> {
        self.bump();
        let start = self.current.start;
        let name = self.name()?;
        let fields = if self.at(Kind::LParen) {
            self.fields(decl::FieldContext::Fields)?
        } else {
            List::default()
        };
        let struct_span = self.span_from(start);
        let body = self.block()?;
        if self.ast.engine.is_none() {
            self.diagnostics.push(
                Diagnostic::new("E209", name.span, "a surface needs the engine")
                    .help("write use engine; at the start of the file"),
            );
        }
        self.ast.declarations.push(Node {
            span: struct_span,
            kind: Decl::Struct { name, fields },
        });
        let own = self.fresh(name.span);
        let mut statements = Vec::new();
        for field in self.ast.fields(fields).to_vec() {
            let base = self.node(field.name.span, Expr::Name(own));
            let value = self.node(
                field.name.span,
                Expr::Member {
                    base,
                    field: field.name,
                },
            );
            statements.push(StmtId::from_index(self.ast.statements.len()));
            self.ast.statements.push(Node {
                span: field.name.span,
                kind: Stmt::Bind {
                    mutable: false,
                    name: field.name,
                    ty: None,
                    value,
                },
            });
        }
        let block = body.index();
        statements.extend_from_slice(self.ast.instructions.get(self.ast.blocks[block].kind));
        self.ast.blocks[block].kind = self.ast.instructions.store(statements);
        let point = self.known_name("p", name.span);
        let point_type = self.known_name("SurfacePoint", name.span);
        let material = self.known_name("Material", name.span);
        let ty = |name: Name| TypeRef {
            span: name.span,
            name,
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let params = [(own, name), (point, point_type)].map(|(name, kind)| Field {
            name,
            ty: ty(kind),
            default: None,
            constant: false,
        });
        let params = self.ast.fields.store(params);
        self.ast.surfaces.push(Surface {
            component: name,
            shade: DeclId::from_index(self.ast.declarations.len()),
            paint: DeclId::from_index(0),
        });
        Ok(Decl::Function {
            name: self.known_name("shade", name.span),
            // It reads resources, so it is no compile-time value.
            constant: false,
            inline: false,
            operator: None,
            params,
            result: Some(ty(material)),
            body,
        })
    }

    /// Declare the library of surfaces, then the systems that hand the values
    /// of each one to the renderer.
    pub(super) fn expand_surfaces(&mut self, anchor: Span) {
        if self.ast.surfaces.is_empty() {
            return;
        }
        let text = engine::SOURCE;
        let source = Source::new(engine::file(self.file), "<surface>", text).unwrap();
        let first = engine::UI.len();
        let end = first + engine::SURFACE.len();
        let template = first + engine::SURFACE.find("// Repeated").unwrap();
        for index in 0..=self.ast.surfaces.len() {
            let (from, to) = if index == 0 {
                (first, template)
            } else {
                (template, end)
            };
            let mut p = Parser::new(&source, Lexer::range(&source, from, to));
            p.synthetic = Some(anchor);
            std::mem::swap(&mut self.ast, &mut p.ast);
            std::mem::swap(&mut self.symbols, &mut p.symbols);
            let paint = p.ast.declarations.len();
            if let Some(index) = index.checked_sub(1) {
                for key in [
                    "__surface_rows",
                    "__surface_changes",
                    "__surface_paint",
                    "__surface_repaint",
                ] {
                    let local = p.fresh(anchor);
                    p.symbols.insert(key, local.symbol);
                }
                let component = p.ast.surfaces[index].component;
                p.symbols.insert("__Component", component.symbol);
                p.ast.surfaces[index].paint = DeclId::from_index(paint);
            }
            p.declarations();
            if !p.diagnostics.is_empty() {
                panic!("invalid surface declarations: {:?}", p.diagnostics.finish());
            }
            self.ast = p.ast;
            self.symbols = p.symbols;
        }
    }
}
