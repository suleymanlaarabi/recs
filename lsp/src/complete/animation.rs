//! Completion also works before the parser can lower an unfinished track.
use super::*;
use recs::syntax::Token;

const OPTIONS: &[(&str, &str, &str)] = &[
    ("to", "${1:value}", "T"),
    ("over", "${1:250ms}", "duration"),
    ("ease", "${1:EaseOut}", "curve"),
    ("delay", "${1:100ms}", "duration"),
    ("repeat", "${1:2}", "u32"),
    ("ping_pong", "true", "true"),
    ("using", "${1:mix}", "const fn(T, T, f32) -> T"),
];

fn words<'a>(text: &'a str, tokens: &[Token]) -> Vec<&'a str> {
    tokens
        .iter()
        .map(|t| &text[t.start as usize..t.end as usize])
        .collect()
}

// Only delimiters at the call's own depth separate named arguments.
fn arguments<'a>(tokens: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut args = vec![vec![]];
    let mut depth = 0i32;
    for &word in tokens {
        if word == "," && depth == 0 {
            args.push(vec![]);
            continue;
        }
        match word {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        args.last_mut().unwrap().push(word);
    }
    args
}

fn target(ix: &Index, path: &[&str]) -> Type {
    let Some((root, tail)) = path.split_first() else {
        return Type::Error;
    };
    let mut ty = ix.type_name(root);
    for pair in tail.strip_prefix(&["]"]).unwrap_or(tail).chunks_exact(2) {
        if pair[0] != "." {
            break;
        }
        let Some(id) = ix.record(ty).and_then(|d| ix.member(d, pair[1])) else {
            return Type::Error;
        };
        ty = ix.def(id).ty;
    }
    ty
}

fn open_blocks(tokens: &[Token]) -> Vec<usize> {
    let mut stack = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        match t.kind {
            K::LParen | K::LBrace | K::LBracket | K::Interpolate => stack.push(i),
            K::RParen | K::RBrace | K::RBracket | K::InterpolationEnd => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack
}

pub(super) fn context<'a>(text: &'a str, tokens: &[Token], start: u32) -> Option<Vec<&'a str>> {
    let tokens = &tokens[..tokens.partition_point(|t| t.end <= start && t.kind != K::Eof)];
    let word = |i: usize| {
        tokens
            .get(i)
            .map(|t| &text[t.start as usize..t.end as usize])
    };
    let stack = open_blocks(tokens);
    for &i in stack.iter().rev() {
        match tokens[i].kind {
            K::LParen if i > 0 && matches!(word(i - 1), Some("tween" | "play")) => {
                return Some(words(text, &tokens[i - 1..]));
            }
            K::LParen => return None,
            K::LBrace if i >= 2 && word(i - 2) == Some("animation") => {
                return Some(words(text, &tokens[i - 2..]));
            }
            _ => {}
        }
    }
    None
}

impl Collector<'_> {
    fn components_to_animate(&mut self, direct: bool, entity: Option<&str>) {
        let known = entity
            .and_then(|e| self.ix.lookup(e))
            .map(|d| &self.ix.def(d).listed);
        for id in self.defs(&[DefKind::Struct]) {
            if self.ix.snapshots.contains(&id) {
                continue;
            }
            let d = self.ix.def(id);
            let priority = if known.is_some_and(|list| list.contains(&d.name)) {
                1200
            } else if !d.library {
                1000
            } else {
                800
            };
            let close = direct && !self.followed_by(']');
            let item = self.def_item(id, priority);
            if close {
                item.insert = Some(format!("{}]", item.label));
            }
        }
    }

    fn option_value(&mut self, name: &str, ty: Type, direct: bool) {
        match name {
            "ease" => {
                for curve in [
                    "Linear",
                    "EaseIn",
                    "EaseOut",
                    "EaseInOut",
                    "Smooth",
                    "Bounce",
                    "Elastic",
                    "Step",
                ] {
                    self.keyword(curve, curve, 900);
                }
                self.keyword("cubic", "cubic(${1:0.1}, ${2:0.9})", 850);
            }
            "using" => {
                for id in self.defs(&[DefKind::Function]) {
                    let d = self.ix.def(id);
                    if !self.ix.const_functions.contains(&id) || d.params.len() != 3 {
                        continue;
                    }
                    let p = |i: usize| self.ix.local(d.params[i]).ty;
                    if (ty == Type::Error || ty == d.ty)
                        && p(0) == d.ty
                        && p(1) == d.ty
                        && p(2) == (Type::Float { bits: 32 })
                    {
                        self.def_item(id, 950);
                    }
                }
            }
            "ping_pong" => self.keyword("true", "true", 950),
            "repeat" => {
                for n in ["2", "3", "4"] {
                    self.add(n, CompletionItemKind::VALUE, 900);
                }
            }
            "over" | "wait" | "delay" => {
                for duration in ["100ms", "250ms", "500ms", "1s"] {
                    self.add(duration, CompletionItemKind::VALUE, 2000);
                }
                if direct {
                    self.values(Type::Duration, false, false);
                }
            }
            "to" => {
                match self.ix.display(ty).as_str() {
                    "Color" => {
                        self.add("#ffffff", CompletionItemKind::COLOR, 2100);
                    }
                    "UiPaint" => {
                        self.add("#ffffffff", CompletionItemKind::COLOR, 2100);
                    }
                    _ => {}
                }
                self.values(ty, false, false);
            }
            _ => {}
        }
    }

    pub(super) fn animation(&mut self, w: &[&str]) -> bool {
        if w[0] == "animation" {
            return self.clip(&w[3..]);
        }
        if self
            .ix
            .lookup(w[0])
            .is_some_and(|d| self.ix.def(d).kind == DefKind::Function)
            && !w.contains(&"[")
        {
            return false;
        }
        let args = arguments(&w[2..]);
        let arg = args.last().unwrap();
        if args.len() == 1 {
            if w[0] == "tween"
                && let Some(i) = arg.iter().rposition(|&s| s == "[")
            {
                let path = &arg[i + 1..];
                if path.is_empty() {
                    self.components_to_animate(true, i.checked_sub(1).map(|p| arg[p]));
                } else if path.last() == Some(&".") {
                    self.members(target(self.ix, path), None, false);
                } else {
                    return false;
                }
            } else if arg.is_empty() {
                for &id in &self.completion.locals {
                    if self.ix.local(id).ty == Type::Entity {
                        self.local_item(id, 1000, Type::Entity);
                    }
                }
                for id in self.defs(&[
                    DefKind::Entity,
                    DefKind::Const,
                    DefKind::Mut,
                    DefKind::Derive,
                ]) {
                    if self.ix.def(id).kind != DefKind::Entity && self.ix.def(id).ty != Type::Entity
                    {
                        continue;
                    }
                    self.def_item(id, 900);
                }
            } else {
                return false;
            }
        } else if w[0] == "play" {
            for id in self.defs(&[DefKind::Animation]) {
                self.def_item(id, 1000);
            }
        } else {
            let path = args[0].rsplit(|&s| s == "[").next().unwrap();
            let ty = target(self.ix, path);
            if arg.is_empty() {
                for (i, &(name, default, kind)) in OPTIONS.iter().enumerate() {
                    if args[1..].iter().any(|a| a.first() == Some(&name)) {
                        continue;
                    }
                    let body = if self.followed_by(':') {
                        name.into()
                    } else {
                        format!("{name}: {default}")
                    };
                    self.keyword(name, &body, 1000 - i as i32);
                    self.items.last_mut().unwrap().detail = Some(if name == "to" {
                        self.ix.display(ty)
                    } else {
                        kind.into()
                    });
                }
            } else if let [name, ":"] = arg.as_slice() {
                self.option_value(name, ty, true);
            } else {
                return false;
            }
        }
        true
    }

    fn clip(&mut self, w: &[&str]) -> bool {
        let step = w
            .iter()
            .rposition(|s| matches!(*s, "tween" | "keyframes" | "wait" | "parallel" | "sequence"));
        let part = step.map_or(&[][..], |i| &w[i..]);
        let last = w.last().copied();
        let keys = part.first() == Some(&"keyframes") && part.contains(&"{");
        if let Some(open) = part.iter().rposition(|&s| s == "{")
            && part[open + 1..].iter().all(|&s| s != "}")
            && ((keys && part[..open].contains(&"{")) || part[..open].contains(&"to"))
        {
            return false;
        }
        if keys && matches!(last, Some("{" | ",")) {
            self.keyword("key", "${1:100ms}: ${2:value} ease ${3:EaseOut}", 950);
            return true;
        }
        if matches!(last, Some("tween" | "keyframes")) {
            self.components_to_animate(false, None);
            return true;
        }
        let path = part.get(1..).unwrap_or_default();
        let ty = target(self.ix, path);
        if last == Some(".") {
            if part.contains(&"to") || keys {
                return false;
            }
            self.members(ty, None, false);
            return true;
        }
        if let Some(name @ ("ease" | "over" | "to" | "wait" | "repeat" | "using")) = last {
            self.option_value(name, ty, false);
            return true;
        }
        if keys && last == Some(":") {
            self.option_value("to", ty, false);
            return true;
        }
        if !matches!(last, None | Some("{" | "}" | ";")) {
            if keys {
                self.keyword("ease", "ease ${1:EaseOut}", 950);
                return true;
            }
            if part.first() == Some(&"tween") {
                if !part.contains(&"to") {
                    self.keyword("to", "to ${1:value} over ${2:250ms}", 1000);
                    return true;
                }
                if !part.contains(&"over") {
                    self.keyword("over", "over ${1:250ms}", 1000);
                    return true;
                }
                for (word, body) in [
                    ("ease", "ease ${1:EaseOut}"),
                    ("repeat", "repeat ${1:2}"),
                    ("ping_pong", "ping_pong"),
                    ("using", "using ${1:mix}"),
                ] {
                    if !part.contains(&word) {
                        self.keyword(word, body, 980);
                    }
                }
            }
        }
        for (word, body) in [
            (
                "tween",
                "tween ${1:Transform3d.position.y} to ${2:1} over ${3:250ms} ease ${4:EaseOut}",
            ),
            ("wait", "wait ${1:100ms}"),
            (
                "keyframes",
                "keyframes ${1:Transform3d.position.y} {\n\t0ms: ${2:0},\n\t${3:250ms}: ${4:1} ease ${5:EaseOut}\n}",
            ),
            ("parallel", "parallel {\n\t$0\n}"),
            ("sequence", "sequence {\n\t$0\n}"),
        ] {
            self.keyword(word, body, 900);
        }
        true
    }
}

pub(crate) fn signature(ix: &Index, text: &str, offset: u32) -> Option<crate::hints::Signature> {
    ix.engine_import?;
    let source = Source::new(FileId(0), "", text.get(..offset as usize)?).ok()?;
    let tokens = recs::syntax::tokens(&source);
    let w = context(text, &tokens, offset)?;
    let args = arguments(&w[2..]);
    let (params, active) = match w[0] {
        "play" => (
            vec!["entity".into(), "clip: animation".into()],
            (args.len() - 1).min(1),
        ),
        "tween" => {
            let path = args[0].rsplit(|&s| s == "[").next()?;
            let ty = target(ix, path);
            let name = if ty == Type::Error {
                "T".into()
            } else {
                ix.display(ty)
            };
            let mut params = vec![format!("target: {name}")];
            for &(key, _, kind) in OPTIONS {
                params.push(format!("{key}: {}", kind.replace('T', &name)));
            }
            let active = if args.len() == 1 {
                0
            } else {
                let key = args.last()?.first();
                OPTIONS
                    .iter()
                    .position(|(n, _, _)| Some(n) == key)
                    .or_else(|| {
                        OPTIONS
                            .iter()
                            .position(|(n, _, _)| !args[1..].iter().any(|a| a.first() == Some(n)))
                    })
                    .map_or(0, |i| i + 1)
            };
            (params, active)
        }
        _ => return None,
    };
    Some(crate::hints::make_signature(
        format!("{}(", w[0]),
        params,
        ")".into(),
        docs::animation(w[0]).map(str::to_owned),
        active as u32,
    ))
}
