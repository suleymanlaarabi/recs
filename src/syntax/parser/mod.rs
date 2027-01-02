//! The parser. It also expands scenes and the syntax that becomes ordinary
//! declarations.
mod decl;
mod expr;
mod guide;
mod machine;
mod names;
mod optional;
mod persist;
mod prefab_value;
mod private;
mod resource;
mod scene;

pub use guide::guide;
pub use scene::{
    Alias as SceneAlias, Item as SceneItem, Iteration as SceneIteration, Scene, Scenes,
};
mod stmt;
mod surface;
mod time;
mod track;

use crate::hash::HashMap;

use crate::source::{Diagnostic, Diagnostics, FileId, Source, Span};

use super::ast::*;
use super::lexer::{Kind, Lexer, Token};

/// Parse one source file, returning an AST only when syntax analysis succeeds.
pub fn parse<'a>(source: &Source<'a>) -> Result<Ast<'a>, Vec<Diagnostic>> {
    let mut parser = run_files(source, false);
    parser.append_engine();
    parser.expand_field_types();
    parser.expand_rounding();
    parser.expand_optional();
    parser.expand_hooks();
    parser.expand_machines();
    parser.expand_scenes();
    finish(parser)
}

/// Parse a source and keep each representable root scene loop as one instance.
pub fn parse_compact<'a>(source: &Source<'a>) -> Result<Ast<'a>, Vec<Diagnostic>> {
    parse_selected(source, &[])
}

pub(crate) fn parse_selected<'a>(
    source: &Source<'a>,
    expanded: &[Span],
) -> Result<Ast<'a>, Vec<Diagnostic>> {
    let mut expanded = expanded.to_vec();
    let mut splits = HashMap::default();
    let mut built = Vec::new();
    loop {
        let mut parser = run_files(source, false);
        parser.compact = true;
        parser.built = built;
        parser.splits = splits;
        parser.expanded_ranges.clone_from(&expanded);
        parser.append_engine();
        parser.expand_field_types();
        parser.expand_rounding();
        parser.expand_optional();
        parser.expand_hooks();
        parser.expand_machines();
        parser.expand_scenes();
        if parser.ast.expanded_ranges.is_empty() && parser.new_splits.is_empty() {
            return finish(parser);
        }
        expanded.append(&mut parser.ast.expanded_ranges);
        splits = parser.splits;
        built = parser.built;
        for (span, cut) in parser.new_splits {
            splits.entry(span).or_default().push(cut);
        }
    }
}

/// Parse one source file and keep every declaration that parsed, even when
/// syntax errors are reported. Editor tooling uses this on incomplete code.
/// A statement missing its terminator or a block missing its closing brace
/// may still be kept for editor features.
///
/// Scenes are sampled rather than fully expanded: each scene loop runs its
/// first iteration and each prefab expands its own children at its first
/// instance, so every template is named and typed at a cost independent of
/// the size of the initial world. Diagnostics of the expansion are those of
/// the sample; `parse` reports them for the whole world.
pub fn parse_partial<'a>(source: &Source<'a>) -> (Ast<'a>, Vec<Diagnostic>) {
    let mut parser = run_files(source, true);
    let source_count = parser.ast.declarations.len();
    parser.append_engine();
    parser.expand_field_types();
    parser.expand_rounding();
    parser.expand_optional();
    parser.expand_hooks();
    parser.expand_machines();
    let original_scenes = parser.expand_scenes();
    parser.ast.editor_scenes = Some(Box::new((source_count, original_scenes)));
    (parser.ast, parser.diagnostics.finish())
}

fn finish<'a>(parser: Parser<'a, impl TokenStream>) -> Result<Ast<'a>, Vec<Diagnostic>> {
    let diagnostics = parser.diagnostics.finish();
    if diagnostics.is_empty() {
        Ok(parser.ast)
    } else {
        Err(diagnostics)
    }
}

// Keep one symbol table and AST, but end each file at its own EOF.
fn run_files<'a>(source: &Source<'a>, partial: bool) -> Parser<'a, Lexer<'a>> {
    let end = |index: usize| {
        source
            .files
            .get(index)
            .map_or(source.text().len(), |file| file.start - 1)
    };
    let mut parser = Parser::new(source, Lexer::range(source, 0, end(1)));
    parser.partial = partial;
    // The syntax of the engine is known to every file, whichever imports it.
    for (index, file) in source.files.iter().enumerate() {
        let text = &source.text()[file.start..end(index + 1)];
        let Ok(part) = Source::new(source.id(), "", text) else {
            continue;
        };
        let engine = crate::syntax::imports(&part)
            .find(|import| !import.quoted && matches!(import.target(text), "engine" | "ui"));
        if let Some(import) = engine {
            let start = file.start as u32;
            parser.ast.engine = Some(Span {
                start: import.span.start + start,
                end: import.span.end + start,
                ..import.span
            });
            break;
        }
    }
    parser.find_privates();
    parser.find_names();
    parser.settle();
    parser.imports_end = source.files.first().map_or(0, |file| file.imports_end);
    parser.declarations();
    for (index, file) in source.files.iter().enumerate().skip(1) {
        parser.tokens = Lexer::range(source, file.start, end(index + 1));
        parser.current = parser.tokens.next(&mut parser.diagnostics);
        parser.next = parser.tokens.next(&mut parser.diagnostics);
        parser.previous_end = file.start as u32;
        parser.lookahead.clear();
        parser.settle();
        parser.imports_end = file.imports_end;
        parser.declarations();
    }
    let mut done = 0;
    while let Some(part) = parser.next_instance(done) {
        done += 1;
        parser.tokens = Lexer::range(source, part.start, part.end);
        parser.current = parser.tokens.next(&mut parser.diagnostics);
        parser.next = parser.tokens.next(&mut parser.diagnostics);
        parser.previous_end = part.start as u32;
        parser.lookahead.clear();
        parser.settle();
        parser.declarations();
    }
    parser.end_instances();
    parser.expand_time_scale();
    parser.expand_resources();
    parser.expand_persist();
    parser
}

pub(super) trait TokenStream {
    fn next(&mut self, diagnostics: &mut Diagnostics) -> Token;
}

impl TokenStream for Lexer<'_> {
    #[inline]
    fn next(&mut self, diagnostics: &mut Diagnostics) -> Token {
        Lexer::next(self, diagnostics)
    }
}

type Parsed<T> = Result<T, Failed>;

#[derive(Debug)]
struct Failed;

// Prefix expressions, grouped expressions and nested bodies share this budget.
const MAX_DEPTH: u16 = 128;

struct Parser<'a, T> {
    ast: Ast<'a>,
    symbols: HashMap<&'a str, Symbol>,
    tokens: T,
    source: &'a str,
    /// The same text with the files it comes from, which a path is relative to.
    linked: Source<'a>,
    file: FileId,
    diagnostics: Diagnostics,
    current: Token,
    next: Token,
    lookahead: std::collections::VecDeque<Token>,
    previous_end: u32,
    imports_end: usize,
    depth: u16,
    partial: bool,
    compact: bool,
    /// The `where` of the rows of a system.
    row_guard: Option<ExprId>,
    /// The variants and fields that the rows of a system take.
    row_tags: Vec<machine::Tagged>,
    expanded_ranges: Vec<Span>,
    splits: HashMap<Span, Vec<u32>>,
    new_splits: Vec<(Span, u32)>,
    synthetic: Option<Span>,
    readers: Vec<optional::Reader>,
    /// The functions of `track.ecs`, once a track needs them.
    /// The private names of each file, by their text.
    privates: HashMap<&'a str, Vec<private::Private>>,
    names: names::Names<'a>,
    machines: machine::Machines,
    resources: resource::Resources,
    /// Each `prefab<B>` written: the base and the name of the type.
    prefab_types: Vec<(Symbol, Name)>,
    scenes: scene::Scenes,
    /// Meshes already built from this source, kept when it is parsed again.
    built: Vec<std::rc::Rc<crate::geometry::Custom>>,
}

impl<'a, Stream: TokenStream> Parser<'a, Stream> {
    fn new(source: &Source<'a>, mut tokens: Stream) -> Self {
        let mut diagnostics = Diagnostics::default();
        let current = tokens.next(&mut diagnostics);
        let next = tokens.next(&mut diagnostics);
        Self {
            ast: Ast {
                origin: Some((source.id(), source.text())),
                ..Ast::default()
            },
            symbols: HashMap::default(),
            tokens,
            source: source.text(),
            linked: *source,
            file: source.id(),
            diagnostics,
            current,
            next,
            lookahead: Default::default(),
            previous_end: 0,
            imports_end: 0,
            depth: 0,
            partial: false,
            compact: false,
            row_guard: None,
            row_tags: Vec::new(),
            expanded_ranges: Vec::new(),
            splits: HashMap::default(),
            new_splits: Vec::new(),
            synthetic: None,
            readers: Vec::new(),
            privates: HashMap::default(),
            names: Default::default(),
            machines: Default::default(),
            resources: Default::default(),
            prefab_types: Vec::new(),
            scenes: scene::Scenes::default(),
            built: Vec::new(),
        }
    }

    fn declarations(&mut self) {
        let mut local_engine = None;
        let mut local_ui = None;
        while !self.at(Kind::Eof) {
            // `struct Speed(value: f32);`: this end of line means nothing here.
            if self.eat(Kind::Semicolon) {
                continue;
            }
            let start = self.current.start;
            if let Some(end) = self.generic_end(start) {
                while !self.at(Kind::Eof) && self.current.start < end {
                    self.skip();
                }
                self.settle();
                continue;
            }
            if self.private_word().is_err() {
                self.recover_declaration();
                continue;
            }
            if self.at(Kind::Name)
                && matches!(self.next.kind, Kind::Name | Kind::Quote)
                && &self.source[self.current.span(self.file).range()] == "use"
            {
                self.bump();
                if self
                    .use_directive(start, &mut local_engine, &mut local_ui)
                    .is_err()
                {
                    self.recover_declaration();
                }
            } else if self.next.kind == Kind::Name
                && (self.word("save") || self.word("settings") || self.word("profile"))
            {
                if self.persist_group().is_err() {
                    self.recover_declaration();
                }
            } else if self.scene_group_start() {
                match self.scene_group() {
                    Ok(group) => self.scenes.groups.push(group),
                    Err(_) => self.recover_declaration(),
                }
            } else if self.at(Kind::Exclusive) {
                if self.exclusion().is_err() {
                    self.recover_declaration();
                }
            } else if self.resource_word() && self.next.kind == Kind::Name {
                if self.resource().is_err() {
                    self.recover_declaration();
                }
            } else if self.at(Kind::On)
                && matches!(self.next.kind, Kind::Enter | Kind::Exit)
                && [Kind::Name, Kind::Dot, Kind::Name, Kind::LParen]
                    .into_iter()
                    .enumerate()
                    .all(|(index, kind)| self.ahead(index + 2) == kind)
            {
                self.bump();
                let entering = self.bump().kind == Kind::Enter;
                let hook = self
                    .state_variant()
                    .and_then(|(machine, variant)| self.machine_hook(machine, variant, entering));
                if hook.is_err() {
                    self.recover_declaration();
                }
            } else if let Ok(kind) = self.declaration() {
                let span = self.span_from(start);
                self.ast.declarations.push(Node { span, kind });
            } else {
                self.recover_declaration();
            }
        }
    }

    /// `exclusive(A, B);`
    fn exclusion(&mut self) -> Parsed<()> {
        self.bump();
        self.require(Kind::LParen, "write exclusive(A, B);")?;
        let mut components = vec![self.name()?];
        while self.eat(Kind::Comma) && !self.at(Kind::RParen) {
            components.push(self.name()?);
        }
        self.require(Kind::RParen, "expected ) to close the list")?;
        self.statement_end("end the declaration with ;")?;
        self.ast.exclusions.push(components);
        Ok(())
    }

    fn use_directive(
        &mut self,
        start: u32,
        local_engine: &mut Option<Span>,
        local_ui: &mut Option<Span>,
    ) -> Parsed<()> {
        let name = self.bump();
        let mut target = name.span(self.file);
        if name.kind == Kind::Quote {
            if self.at(Kind::Text) {
                self.bump();
            }
            target.end = self.current.end;
            self.require(
                Kind::Quote,
                "write a literal import path followed by a closing quote",
            )?;
        }
        self.require(Kind::Semicolon, "write ; after the import target")?;
        let span = self.span_from(start);
        let name = &self.source[target.range()];
        if name == "persist" {
            self.ast.persist_import.get_or_insert(span);
        } else if name == "ui" {
            if let Some(first) = *local_ui {
                self.diagnostics.push(
                    Diagnostic::new("E208", span, "ui is already in scope")
                        .note(first, "first imported here"),
                );
            }
            *local_ui = Some(span);
            self.ast.ui.get_or_insert(span);
            self.ast.engine.get_or_insert(span);
        } else if name != "engine" {
            if target.end as usize > self.imports_end {
                self.diagnostics.push(
                    Diagnostic::new("E208", target, "unresolved import").help(
                        "place file and dependency imports at the start of the file and compile the entry file",
                    ),
                );
            }
        } else if let Some(first) = *local_engine {
            self.diagnostics.push(
                Diagnostic::new("E208", span, "engine is already in scope")
                    .note(first, "first imported here"),
            );
        } else {
            *local_engine = Some(span);
            self.ast.engine.get_or_insert(span);
        }
        Ok(())
    }

    /// Add a declaration that the program did not write.
    pub(super) fn hide(&mut self, span: Span, kind: Decl) {
        let id = DeclId::from_index(self.ast.declarations.len());
        self.ast.hidden.insert(id);
        self.ast.declarations.push(Node { span, kind });
    }

    fn append_engine(&mut self) {
        self.engine_declarations();
        let generated = self.ast.declarations.len();
        self.expand_kept();
        if self.ast.engine.is_some() {
            self.precede_engine(generated);
        }
    }

    /// Move the declarations from `generated` on before those of the engine:
    /// what a save keeps belongs to the program.
    fn precede_engine(&mut self, generated: usize) {
        let first = self.ast.engine_start;
        let added = self.ast.declarations.len() - generated;
        if added == 0 {
            return;
        }
        self.ast.declarations[first..].rotate_right(added);
        self.ast.engine_start += added;
        let moved = |id: DeclId| {
            let index = id.index();
            DeclId::from_index(if index < first {
                index
            } else if index < generated {
                index + added
            } else {
                index - (generated - first)
            })
        };
        let ast = &mut self.ast;
        for node in &mut ast.declarations {
            if let Decl::Handler {
                trigger: Trigger::Membership { event, .. },
                ..
            } = &mut node.kind
            {
                *event = moved(*event);
            }
        }
        for (root, _) in &mut self.scenes.roots {
            *root = moved(DeclId::from_index(*root)).index();
        }
        for field in &mut ast.persist {
            field.id = moved(field.id);
        }
        for (_, id) in &mut ast.persist_api {
            *id = moved(*id);
        }
        for (_, id) in &mut ast.persist_pairs {
            *id = moved(*id);
        }
        for surface in &mut ast.surfaces {
            surface.shade = moved(surface.shade);
            surface.paint = moved(surface.paint);
        }
        for (id, _) in &mut ast.resources {
            *id = moved(*id);
        }
        for id in &mut ast.kept {
            *id = moved(*id);
        }
        ast.kept_tables = ast.kept_tables.iter().map(|&id| moved(id)).collect();
        ast.hidden = ast.hidden.iter().map(|&id| moved(id)).collect();
    }

    fn engine_declarations(&mut self) {
        let Some(anchor) = self.ast.engine else {
            return;
        };
        let source = if self.ast.ui.is_some() {
            super::engine::UI
        } else if self.needs_hierarchy() {
            super::engine::TREE
        } else {
            super::engine::BASE
        };
        let engine = Source::new(super::engine::file(self.file), "<engine>", source)
            .expect("engine source fits in a file");
        let mut parser = Parser::new(&engine, Lexer::new(&engine));
        std::mem::swap(&mut self.ast, &mut parser.ast);
        std::mem::swap(&mut self.symbols, &mut parser.symbols);
        parser.synthetic = Some(anchor);
        parser.partial = self.partial;
        parser.ast.engine_start = parser.ast.declarations.len();
        let first = parser.ast.expressions.len();
        parser.declarations();
        // The optional synchronous routing function is resolved and type
        // checked like a direct call in the library dispatch system.
        if parser.ast.ui.is_some()
            && let Some(&symbol) = parser.symbols.get("route_ui")
            && parser.ast.declarations[..parser.ast.engine_start]
                .iter()
                .any(|d| matches!(d.kind,Decl::Function{name,..} if name.symbol==symbol))
        {
            let default = parser.symbols["__engine_route_default"];
            for expr in &mut parser.ast.expressions[first..] {
                if let Expr::Name(name) = &mut expr.kind
                    && name.symbol == default
                {
                    name.symbol = symbol;
                }
            }
        }
        let issues = parser.diagnostics.finish();
        assert!(issues.is_empty(), "invalid engine declarations: {issues:?}");
        self.ast = parser.ast;
        self.symbols = parser.symbols;
        self.scenes.roots.extend(parser.scenes.roots);
        self.scenes.reactive.extend(parser.scenes.reactive);
        self.expand_surfaces(anchor);
    }

    fn at(&self, kind: Kind) -> bool {
        self.current.kind == kind
    }

    fn ahead(&mut self, distance: usize) -> Kind {
        while self.lookahead.len() < distance - 1 {
            self.lookahead
                .push_back(self.tokens.next(&mut self.diagnostics));
        }
        self.lookahead[distance - 2].kind
    }

    fn bump(&mut self) -> Token {
        let token = self.skip();
        self.settle();
        token
    }

    /// The next token as it is written.
    fn skip(&mut self) -> Token {
        let token = self.current;
        self.previous_end = token.end;
        self.current = self.next;
        self.next = self
            .lookahead
            .pop_front()
            .unwrap_or_else(|| self.tokens.next(&mut self.diagnostics));
        token
    }

    fn eat(&mut self, kind: Kind) -> bool {
        if !self.at(kind) {
            return false;
        }
        self.bump();
        true
    }

    fn require(&mut self, kind: Kind, help: &'static str) -> Parsed<()> {
        if self.eat(kind) {
            Ok(())
        } else {
            self.expected(help)
        }
    }

    #[cold]
    fn expected<T>(&mut self, help: &'static str) -> Parsed<T> {
        self.error("E201", "unexpected token", help)
    }

    #[cold]
    fn error<T>(
        &mut self,
        code: &'static str,
        message: &'static str,
        help: &'static str,
    ) -> Parsed<T> {
        self.error_at(self.current, code, message, help)
    }

    #[cold]
    fn error_at<T>(
        &mut self,
        token: Token,
        code: &'static str,
        message: &'static str,
        help: &'static str,
    ) -> Parsed<T> {
        if token.kind != Kind::Invalid {
            self.diagnostics
                .push(Diagnostic::new(code, token.span(self.file), message).help(help));
        }
        Err(Failed)
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth == MAX_DEPTH {
            return self.error(
                "E202",
                "syntax nesting limit reached",
                "split the expression or body into smaller parts",
            );
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn span_from(&self, start: u32) -> Span {
        self.synthetic.unwrap_or_else(|| self.raw_span_from(start))
    }

    fn raw_span_from(&self, start: u32) -> Span {
        Span {
            file: self.file,
            start,
            end: self.previous_end.max(start),
        }
    }

    fn name(&mut self) -> Parsed<Name> {
        if !self.at(Kind::Name) {
            let source = self.source;
            let word = &source[self.current.span(self.file).range()];
            if word.starts_with(|c: char| c.is_ascii_alphabetic()) && !crate::syntax::is_name(word) {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E201",
                        self.current.span(self.file),
                        format!("`{word}` is a reserved word"),
                    )
                    .help("choose another name"),
                );
                return Err(Failed);
            }
            return self.expected("expected an identifier");
        }
        let token = self.bump();
        Ok(self.intern(token))
    }

    /// A name read after a dot, such as a variant: a private declaration or
    /// one of a second library with the same word does not change it.
    fn member_name(&mut self) -> Parsed<Name> {
        if !self.at(Kind::Name) || self.synthetic.is_some() {
            return self.name();
        }
        let span = self.bump().span(self.file);
        let text = &self.source[span.range()];
        let symbol = *self.symbols.entry(text).or_insert_with(|| {
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(span);
            symbol
        });
        Ok(Name { symbol, span })
    }

    pub(super) fn intern(&mut self, token: Token) -> Name {
        let span = token.span(self.file);
        let text = &self.source[span.range()];
        if self.synthetic.is_none() {
            if let Some(symbol) = self
                .chosen_symbol(span.start)
                .or_else(|| self.bound_symbol(text))
                .or_else(|| self.ast.private_at(text))
            {
                return Name { symbol, span };
            }
            if !self.privates.is_empty()
                && let Some(symbol) = self.private_symbol(text, span)
            {
                return Name { symbol, span };
            }
            self.ambiguous_name(text, span);
        }
        let symbol = *self.symbols.entry(text).or_insert_with_key(|_| {
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(span);
            symbol
        });
        Name {
            symbol,
            span: self.synthetic.unwrap_or(span),
        }
    }

    fn expression_node(&mut self, start: u32, kind: Expr) -> ExprId {
        let id = ExprId::from_index(self.ast.expressions.len());
        let span = if matches!(kind, Expr::Number(_)) {
            self.raw_span_from(start)
        } else {
            self.span_from(start)
        };
        self.ast.expressions.push(Node { span, kind });
        id
    }

    fn statement_node(&mut self, start: u32, kind: Stmt) -> StmtId {
        let id = StmtId::from_index(self.ast.statements.len());
        let span = self.span_from(start);
        self.ast.statements.push(Node { span, kind });
        id
    }

    fn declaration_start(&self) -> bool {
        match self.current.kind {
            Kind::Mut => true,
            Kind::Name => {
                matches!(self.next.kind, Kind::LBrace | Kind::Colon)
                    || (self.word("mesh")
                        || self.word("surface")
                        || self.word("bind")
                        || self.word("track"))
                        && self.next.kind == Kind::Name
                    || self.resource_word()
            }
            kind => declaration_keyword(kind),
        }
    }

    #[cold]
    fn recover_declaration(&mut self) {
        while !self.at(Kind::Eof) && !self.declaration_start() {
            self.bump();
        }
    }

    /// Runs `work`. If it fails, drops the items it left pending in `table`,
    /// so an enclosing list does not take them.
    fn pending<T, R>(
        &mut self,
        table: impl for<'table> Fn(&'table mut Ast<'a>) -> &'table mut Lists<T>,
        work: impl FnOnce(&mut Self) -> Parsed<R>,
    ) -> Parsed<R> {
        let mark = table(&mut self.ast).mark();
        let result = work(self);
        if result.is_err() {
            table(&mut self.ast).discard(mark);
        }
        result
    }

    fn separated<T>(
        &mut self,
        end: ListEnd,
        allow_empty: bool,
        table: impl for<'table> Fn(&'table mut Ast<'a>) -> &'table mut Lists<T>,
        mut item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<List<T>> {
        let mark = table(&mut self.ast).mark();
        if !allow_empty || !end.at(self.current.kind) {
            loop {
                match item(self) {
                    Ok(item) => table(&mut self.ast).push(item),
                    Err(Failed) => self.recover_list(end),
                }
                if !self.eat(Kind::Comma) {
                    if self.list_fence(end) {
                        break;
                    }
                    let _: Parsed<()> = self.expected("expected a comma between list items");
                    self.recover_list(end);
                    if !self.eat(Kind::Comma) {
                        break;
                    }
                }
                if end.at(self.current.kind) {
                    break;
                }
            }
        }
        let list = table(&mut self.ast).finish(mark);
        if let ListEnd::Token(kind) = end {
            self.require(kind, end.help())?;
        }
        Ok(list)
    }

    fn list_fence(&self, end: ListEnd) -> bool {
        let kind = self.current.kind;
        end.at(kind)
            || matches!(end, ListEnd::LoopBindings) && (self.word("where") || self.word("from"))
            || matches!(
                kind,
                Kind::Eof
                    | Kind::Semicolon
                    | Kind::RParen
                    | Kind::RBrace
                    | Kind::RBracket
                    | Kind::InterpolationEnd
            )
            || declaration_keyword(kind)
    }

    #[cold]
    fn recover_list(&mut self, end: ListEnd) {
        let mut delimiters = Vec::new();
        loop {
            let kind = self.current.kind;
            match kind {
                Kind::Eof | Kind::Semicolon => return,
                kind if declaration_keyword(kind) => return,
                Kind::Comma if delimiters.is_empty() => return,
                _ if delimiters.is_empty() && self.list_fence(end) => return,
                Kind::LParen => delimiters.push(Kind::RParen),
                Kind::LBracket => delimiters.push(Kind::RBracket),
                Kind::LBrace => delimiters.push(Kind::RBrace),
                Kind::Interpolate => delimiters.push(Kind::InterpolationEnd),
                Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::InterpolationEnd
                    if delimiters.pop() != Some(kind) =>
                {
                    return;
                }
                _ => {}
            }
            self.bump();
        }
    }
}

#[derive(Clone, Copy)]
enum ListEnd {
    Token(Kind),
    LoopBindings,
}

impl ListEnd {
    fn at(self, kind: Kind) -> bool {
        match self {
            Self::Token(end) => kind == end,
            Self::LoopBindings => matches!(kind, Kind::LBrace | Kind::In),
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::Token(Kind::RParen) => "expected ) to close the list",
            Self::Token(Kind::RBrace) => "expected } to close the list",
            _ => "expected the end of the list",
        }
    }
}

fn declaration_keyword(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Struct
            | Kind::Tag
            | Kind::Relation
            | Kind::Event
            | Kind::Const
            | Kind::Prefab
            | Kind::Fn
            | Kind::Inline
            | Kind::Query
            | Kind::Enum
            | Kind::Phase
            | Kind::System
            | Kind::On
    )
}
