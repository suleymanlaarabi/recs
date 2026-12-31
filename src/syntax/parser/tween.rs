//! `animate` tracks, sequences and easing.
use super::*;

pub(super) struct Target {
    path: Vec<Name>,
    mix: Option<Name>,
    start: Name,
}

struct Segment {
    path: Vec<Name>,
    mix: Option<Name>,
    goal: ExprId,
    length: ExprId,
    curve: u32,
    cycles: u32,
    reverse: bool,
    begin: u64,
    end: u64,
}

fn overlaps(a: &[Name], b: &[Name]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.symbol == b.symbol)
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn keyword(&mut self, word: &'static str) -> Parsed<()> {
        if !self.word(word) {
            return self.expected(word);
        }
        self.bump();
        Ok(())
    }

    pub(super) fn ease(&mut self) -> Parsed<u32> {
        for (i, word) in [
            "Linear",
            "EaseIn",
            "EaseOut",
            "EaseInOut",
            "Elastic",
            "Bounce",
            "Step",
        ]
        .iter()
        .enumerate()
        {
            if self.word(word) {
                self.bump();
                return Ok(i as u32);
            }
        }
        let smooth = self.word("Smooth");
        if smooth || self.word("cubic") {
            self.bump();
            // `Smooth` is the curve of `smoothstep`.
            let (a, b) = if smooth {
                (0.0, 1.0)
            } else {
                self.require(Kind::LParen, "expected cubic(a, b)")?;
                let a = self.control_point()?;
                self.require(Kind::Comma, "expected two control points")?;
                let b = self.control_point()?;
                self.require(Kind::RParen, "expected ) after control points")?;
                (a, b)
            };
            let coeff = [3.0 * a, 3.0 * b - 6.0 * a, 1.0 + 3.0 * (a - b)];
            let id = self
                .ast
                .curves
                .iter()
                .position(|v| *v == coeff)
                .unwrap_or_else(|| {
                    self.ast.curves.push(coeff);
                    self.ast.curves.len() - 1
                });
            return Ok(7 + id as u32);
        }
        self.expected(
            "expected Linear, EaseIn, EaseOut, EaseInOut, Smooth, Elastic, Bounce, Step or cubic(a, b)",
        )
    }

    fn control_point(&mut self) -> Parsed<f64> {
        let sign = if self.eat(Kind::Minus) { -1.0 } else { 1.0 };
        if let Kind::Number(Number::Integer | Number::Decimal) = self.current.kind {
            let token = self.bump();
            if let Ok(value) = self.source[token.span(self.file).range()].parse::<f64>()
                && value.abs() <= f32::MAX as f64
            {
                return Ok(value * sign);
            }
        }
        self.expected("expected a finite cubic control point")
    }

    fn call_track(
        &mut self,
        span: Span,
        entity: ExprId,
        segment: Segment,
        delay: ExprId,
        append: bool,
    ) -> Stmt {
        let source_target = self.partial.then(|| (segment.path.clone(), segment.mix));
        let start = match self
            .tracks
            .iter()
            .find(|t| t.path.len() == segment.path.len() && overlaps(&t.path, &segment.path))
        {
            Some(target) => {
                if target.mix.map(|n| n.symbol) != segment.mix.map(|n| n.symbol) {
                    self.diagnostics.push(Diagnostic::new(
                        "E209",
                        span,
                        "choose one interpolator per field",
                    ));
                }
                target.start
            }
            None => {
                let start = self.fresh(span);
                self.tracks.push(Target {
                    path: segment.path,
                    start,
                    mix: segment.mix,
                });
                start
            }
        };
        let callee = self.node(span, Expr::Name(start));
        if let Some(target) = source_target {
            self.ast.editor_tracks.insert(callee, target);
        }
        let curve = self.node(span, Expr::Number(Number::Generated(segment.curve)));
        let cycles = self.node(span, Expr::Number(Number::Generated(segment.cycles)));
        let reverse = self.node(span, Expr::Bool(segment.reverse));
        let append = self.node(span, Expr::Bool(append));
        let args = self.ast.args.store([
            entity,
            segment.goal,
            segment.length,
            delay,
            curve,
            cycles,
            reverse,
            append,
        ]);
        Stmt::Expr(self.node(span, Expr::Call { callee, args }))
    }

    fn count(&mut self) -> Parsed<u32> {
        if self.at(Kind::Number(Number::Integer)) {
            let token = self.bump();
            if let Ok(n @ 1..) = self.source[token.span(self.file).range()].parse::<u32>() {
                return Ok(n);
            }
        }
        self.expected("expected a positive repetition count")
    }

    pub(super) fn tween(&mut self) -> Parsed<Stmt> {
        let start = self.bump().start;
        self.bump();
        let mut target = self.expr()?;
        let mut path = Vec::new();
        while let Expr::Member { base, field } = self.ast.expression(target).kind {
            path.push(field);
            target = base;
        }
        let Expr::Access {
            base,
            key: WorldKey::Component(component),
        } = self.ast.expression(target).kind
        else {
            return self
                .expected("write tween(entity[Component].field, to: value, over: duration)");
        };
        path.push(component);
        path.reverse();
        let mut goal = None;
        let mut length = None;
        let mut delay = None;
        let mut curve = 0;
        let mut cycles = 1;
        let mut reverse = false;
        let mut mix = None;
        let mut seen = std::collections::HashSet::new();
        while self.eat(Kind::Comma) {
            let key = self.name()?;
            if !seen.insert(key.symbol) {
                return self.expected("duplicate tween option");
            }
            self.require(Kind::Colon, "expected : after the tween option")?;
            match &self.source[key.span.range()] {
                "using" => mix = Some(self.name()?),
                "to" => goal = Some(self.expr()?),
                "over" => length = Some(self.expr()?),
                "delay" => delay = Some(self.expr()?),
                "ease" => curve = self.ease()?,
                "repeat" => cycles = self.count()?,
                "ping_pong" => {
                    reverse = true;
                    self.require(Kind::True, "use ping_pong: true")?;
                }
                _ => return self.expected("unknown tween option"),
            }
        }
        self.require(Kind::RParen, "expected ) after tween")?;
        let (Some(goal), Some(length)) = (goal, length) else {
            return self.expected("tween requires to: and over:");
        };
        let span = self.span_from(start);
        let delay = delay.unwrap_or_else(|| self.node(span, Expr::Number(Number::Generated(0))));
        Ok(self.call_track(
            span,
            base,
            Segment {
                path,
                mix,
                goal,
                length,
                curve,
                cycles,
                reverse,
                begin: 0,
                end: 0,
            },
            delay,
            false,
        ))
    }

    // Recognize named options without taking over positional user calls.
    pub(super) fn tween_options(&mut self) -> bool {
        let mut depth = 0;
        for i in 2.. {
            match self.ahead(i) {
                Kind::LParen | Kind::LBrace | Kind::LBracket => depth += 1,
                Kind::RParen | Kind::RBrace | Kind::RBracket if depth == 0 => return false,
                Kind::RParen | Kind::RBrace | Kind::RBracket => depth -= 1,
                Kind::Comma if depth == 0 => return self.ahead(i + 2) == Kind::Colon,
                Kind::Eof => return false,
                _ => {}
            }
        }
        unreachable!()
    }

    fn resolve_plays(&mut self) {
        let Some(&play) = self.symbols.get("play") else {
            return;
        };
        let clips: std::collections::HashSet<_> = self
            .ast
            .animations
            .iter()
            .map(|&id| {
                let Decl::Function { name, .. } = self.ast.declaration(id).kind else {
                    unreachable!()
                };
                name.symbol
            })
            .collect();
        for index in 0..self.ast.expressions.len() {
            let Expr::Call { callee, args } = self.ast.expressions[index].kind else {
                continue;
            };
            if !matches!(self.ast.expression(callee).kind,Expr::Name(n) if n.symbol == play) {
                continue;
            }
            let &[entity, clip] = self.ast.args(args) else {
                continue;
            };
            if let Expr::Name(n) = self.ast.expression(clip).kind
                && clips.contains(&n.symbol)
            {
                let args = self.ast.args.store([entity]);
                self.ast.expressions[index].kind = Expr::Call { callee: clip, args };
            }
        }
    }

    pub(super) fn clip_duration(&mut self) -> Parsed<(ExprId, u64)> {
        if let Kind::Number(
            n @ (Number::Seconds
            | Number::Milliseconds
            | Number::Microseconds
            | Number::Nanoseconds),
        ) = self.current.kind
        {
            let token = self.bump();
            let text = &self.source[token.span(self.file).range()];
            if let Some(value) = crate::syntax::duration_literal(text, n) {
                return Ok((self.expression_node(token.start, Expr::Number(n)), value));
            }
        }
        self.expected("expected a duration literal")
    }

    fn sequence(&mut self, tracks: &mut Vec<Segment>, begin: u64, parallel: bool) -> Parsed<u64> {
        self.require(Kind::LBrace, "expected { before animation steps")?;
        let mut end = begin;
        while !self.eat(Kind::RBrace) {
            let at = if parallel { begin } else { end };
            let next = if self.word("parallel") || self.word("sequence") {
                let group = self.word("parallel");
                self.bump();
                self.nested(|p| p.sequence(tracks, at, group))?
            } else if self.word("keyframes") {
                self.bump();
                let mut path = vec![self.name()?];
                while self.eat(Kind::Dot) {
                    path.push(self.name()?);
                }
                self.require(Kind::LBrace, "expected { before keys")?;
                let mut last = None;
                while !self.eat(Kind::RBrace) {
                    let (key, offset) = self.clip_duration()?;
                    if last.is_some_and(|prev| offset <= prev) {
                        return self.expected("key times must increase");
                    }
                    let Some(end) = at.checked_add(offset) else {
                        return self.expected("clip duration overflow");
                    };
                    let begin = at + last.unwrap_or(0);
                    self.require(Kind::Colon, "expected : after key time")?;
                    let goal = self.expr()?;
                    let curve = if self.word("ease") {
                        self.bump();
                        self.ease()?
                    } else {
                        0
                    };
                    let length = self.node(
                        self.ast.expression(key).span,
                        Expr::Number(Number::GeneratedDuration(end - begin)),
                    );
                    tracks.push(Segment {
                        path: path.clone(),
                        mix: None,
                        goal,
                        length,
                        curve,
                        cycles: 1,
                        reverse: false,
                        begin,
                        end,
                    });
                    last = Some(offset);
                    self.eat(Kind::Comma);
                }
                let Some(duration) = last else {
                    return self.expected("expected at least one key");
                };
                at + duration
            } else if self.word("wait") {
                self.bump();
                let (_, length) = self.clip_duration()?;
                let Some(next) = at.checked_add(length) else {
                    return self.expected("clip duration overflow");
                };
                next
            } else {
                self.keyword("tween")?;
                let mut path = vec![self.name()?];
                while self.eat(Kind::Dot) {
                    path.push(self.name()?);
                }
                self.keyword("to")?;
                let goal = self.expr()?;
                self.keyword("over")?;
                let (length, nanos) = self.clip_duration()?;
                let mut curve = 0;
                let mut cycles = 1;
                let mut reverse = false;
                let mut mix = None;
                loop {
                    if self.word("using") {
                        self.bump();
                        mix = Some(self.name()?);
                    } else if self.word("ease") {
                        self.bump();
                        curve = self.ease()?;
                    } else if self.word("repeat") {
                        self.bump();
                        cycles = self.count()?;
                    } else if self.word("ping_pong") {
                        self.bump();
                        reverse = true;
                    } else {
                        break;
                    }
                }
                let Some(next) = nanos
                    .checked_mul(u64::from(cycles))
                    .and_then(|n| n.checked_mul(if reverse { 2 } else { 1 }))
                    .and_then(|n| n.checked_add(at))
                else {
                    return self.expected("clip duration overflow");
                };

                tracks.push(Segment {
                    path,
                    mix,
                    goal,
                    length,
                    curve,
                    cycles,
                    reverse,
                    begin: at,
                    end: next,
                });
                next
            };
            end = end.max(next);
            self.eat(Kind::Semicolon);
        }
        Ok(end)
    }

    pub(super) fn animation(&mut self) -> Parsed<Decl> {
        let start = self.bump().start;
        if self.ast.engine.is_none() {
            return self.expected("import engine or ui before animation");
        }
        let name = self.name()?;
        let mut tracks = Vec::new();
        let duration = self.nested(|p| p.sequence(&mut tracks, 0, false))?;
        tracks.sort_by_key(|s| s.begin);
        for (i, t) in tracks.iter().enumerate() {
            if tracks[..i].iter().any(|prev| {
                overlaps(&t.path, &prev.path)
                    && (prev.end > t.begin || prev.path.len() != t.path.len())
            }) {
                self.diagnostics.push(Diagnostic::new(
                    "E209",
                    t.path[0].span,
                    "overlapping animation targets",
                ));
                return Err(Failed);
            }
        }
        let span = self.span_from(start);
        let id = self.fresh(span);
        let entity = self.known_name("entity", span);
        let ty = TypeRef {
            span,
            name: entity,
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let params = self.ast.fields.store([Field {
            name: id,
            ty,
            constant: false,
            default: None,
        }]);
        let mut used = std::collections::HashSet::new();
        let mut stmts = Vec::new();
        for track in tracks {
            let append = !used.insert(track.path.iter().map(|n| n.symbol).collect::<Vec<_>>());
            let entity = self.node(span, Expr::Name(id));
            let delay = self.node(span, Expr::Number(Number::GeneratedDuration(track.begin)));
            let stmt = self.call_track(span, entity, track, delay, append);
            stmts.push(self.statement_node(start, stmt));
        }
        let body = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store(stmts),
        });
        let clip = DeclId::from_index(self.ast.declarations.len());
        self.ast.animations.push(clip);
        if self.partial {
            self.ast.editor_clips.insert(clip, (duration, used.len()));
        }
        Ok(Decl::Function {
            name,
            constant: false,
            inline: false,
            operator: None,
            params,
            result: None,
            body,
        })
    }

    // Instantiate one typed engine loop per distinct destination. Its ordinary
    // point assignment participates in borrow, effect and dirty-field analysis.
    pub(super) fn expand_tweens(&mut self, anchor: Span) {
        if !self.ast.animations.is_empty() {
            self.resolve_plays();
        }
        if self.tracks.is_empty() {
            return;
        }
        let text = crate::syntax::engine::SOURCE;
        let file = crate::syntax::engine::file(self.file);
        let source = Source::new(file, "<animation>", text).unwrap();
        let first = text.len() - crate::syntax::engine::TWEEN.len();
        let template = first
            + crate::syntax::engine::TWEEN
                .find("fn __track_start")
                .unwrap();
        let structs: HashMap<_, _> = self
            .ast
            .declarations()
            .filter_map(|(id, node)| match node.kind {
                Decl::Struct { name, fields } => Some((name.symbol, (id, fields))),
                _ => None,
            })
            .collect();
        for target in std::mem::take(&mut self.tracks) {
            let component = target.path[0];
            let Some(&(owner, _)) = structs.get(&component.symbol) else {
                self.diagnostics.push(Diagnostic::new(
                    "E209",
                    component.span,
                    "expected a component type",
                ));
                continue;
            };
            if let Some(mix) = target.mix {
                let mut functions = self
                    .ast
                    .declarations()
                    .filter_map(|(_, n)| match n.kind {
                        Decl::Function { name, constant, .. } if name.symbol == mix.symbol => {
                            Some(constant)
                        }
                        _ => None,
                    })
                    .peekable();
                if functions.peek().is_none() || !functions.all(|pure| pure) {
                    self.diagnostics.push(Diagnostic::new(
                        "E209",
                        mix.span,
                        "using requires a const fn interpolator",
                    ));
                    continue;
                }
            }
            let mut ty = component;
            let mut dimensions = List::default();
            let mut valid = true;
            for field in &target.path[1..] {
                if !self.ast.args(dimensions).is_empty() {
                    self.diagnostics.push(Diagnostic::new(
                        "E209",
                        field.span,
                        "expected a record before this field",
                    ));
                    valid = false;
                    break;
                }
                let Some(f) = structs.get(&ty.symbol).and_then(|(_, fields)| {
                    self.ast
                        .fields(*fields)
                        .iter()
                        .find(|f| f.name.symbol == field.symbol)
                }) else {
                    self.diagnostics.push(Diagnostic::new(
                        "E209",
                        field.span,
                        "unknown animation field",
                    ));
                    valid = false;
                    break;
                };
                dimensions = f.ty.dims;
                ty = f.ty.name;
            }
            if !valid {
                continue;
            }
            let kind = if !self.ast.args(dimensions).is_empty()
                || !structs
                    .get(&ty.symbol)
                    .is_some_and(|(id, _)| id.index() >= self.ast.engine_start)
            {
                ""
            } else {
                ["Vec2", "Vec3", "Quat", "Color", "UiPaint", "UiLength"]
                    .into_iter()
                    .find(|k| self.symbols.get(k) == Some(&ty.symbol))
                    .unwrap_or("")
            };
            let start = if self.ast.tweens.is_empty() {
                first
            } else {
                template
            };
            let mut p = Parser::new(&source, Lexer::range(&source, start, text.len()));
            p.synthetic = Some(anchor);
            std::mem::swap(&mut self.ast, &mut p.ast);
            std::mem::swap(&mut self.symbols, &mut p.symbols);
            for key in [
                "__track_tick",
                "__track_next",
                "__track_value",
                "__track_missing",
                "__track_progress",
                "__field",
            ] {
                let local = p.fresh(anchor);
                p.symbols.insert(key, local.symbol);
            }
            p.symbols.insert("__track_start", target.start.symbol);
            p.symbols.insert("__Component", component.symbol);
            p.symbols.insert("__Value", ty.symbol);
            let expr_start = p.ast.expressions.len();
            let header = p.ast.declarations.len();
            p.declarations();
            assert!(p.diagnostics.is_empty(), "invalid animation template");
            let decl = p.ast.declarations.len() - 6;
            if start == first && p.ast.ui.is_some() {
                let target = p.known_name("UiCollectionInputs", anchor);
                let Decl::Phase { ref mut order, .. } = p.ast.declarations[header].kind else {
                    unreachable!()
                };
                let mut orders = p.ast.orders.get(*order).to_vec();
                orders.push(Order {
                    span: anchor,
                    direction: Direction::Before,
                    target,
                });
                *order = p.ast.orders.store(orders);
            }
            if !p.ast.args(dimensions).is_empty() {
                for (offset, slot) in [(0, 1), (2, 0)] {
                    let Decl::Function {
                        ref mut params,
                        ref mut result,
                        ..
                    } = p.ast.declarations[decl + offset].kind
                    else {
                        unreachable!()
                    };
                    let mut fields = p.ast.fields.get(*params).to_vec();
                    fields[slot].ty.dims = dimensions;
                    *params = p.ast.fields.store(fields);
                    if let Some(result) = result {
                        result.dims = dimensions;
                    }
                }
            }
            let placeholder = p.symbols["__field"];
            for i in expr_start..p.ast.expressions.len() {
                if let Expr::Member { mut base, field } = p.ast.expressions[i].kind
                    && field.symbol == placeholder
                {
                    for &field in &target.path[1..] {
                        base = p.node(anchor, Expr::Member { base, field });
                    }
                    p.ast.expressions[i].kind = Expr::Group(base);
                }
            }
            if let Some(mix) = target.mix {
                let value = p.symbols["__track_value"];
                let progress = Name {
                    symbol: p.symbols["__track_progress"],
                    span: anchor,
                };
                for i in expr_start..p.ast.expressions.len() {
                    let Expr::Call { callee, args } = p.ast.expressions[i].kind else {
                        continue;
                    };
                    if !matches!(p.ast.expression(callee).kind,Expr::Name(n) if n.symbol==value) {
                        continue;
                    }
                    let current = p.ast.args(args)[0];
                    let from = p.node(anchor, Expr::Call { callee, args });
                    let yes = p.node(anchor, Expr::Bool(true));
                    let to_args = p.ast.args.store([current, yes]);
                    let to = p.node(
                        anchor,
                        Expr::Call {
                            callee,
                            args: to_args,
                        },
                    );
                    let progress = p.node(anchor, Expr::Name(progress));
                    let x = p.node(
                        anchor,
                        Expr::Call {
                            callee: progress,
                            args: List::default(),
                        },
                    );
                    let callee = p.node(mix.span, Expr::Name(mix));
                    let args = p.ast.args.store([from, to, x]);
                    p.ast.expressions[i].kind = Expr::Call { callee, args };
                }
            }
            p.ast.tweens.push(Tween {
                tick: DeclId::from_index(p.ast.declarations.len() - 1),
                span: component.span,
                custom: target.mix.is_some(),
                start: DeclId::from_index(decl),
                component: owner,
                path: target.path.iter().map(|n| n.symbol).collect(),
                kind,
            });
            self.ast = p.ast;
            self.symbols = p.symbols;
            self.scenes.roots.extend(p.scenes.roots);
        }
    }
}
