//! Completion of `use` paths and dependency names.
use std::collections::HashSet;
use std::path::Path;

use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, TextEdit};
use recs::source::{ImportResolver, Source, decode_import_path};
use recs::syntax::{TokenKind as K, token_iter};

use super::Request;
use crate::model::Span;

/// Complete leading imports before indexing or type-checking the buffer.
pub(super) fn complete(
    request: &Request<'_>,
    source: &Source<'_>,
    offset: u32,
) -> Option<Vec<CompletionItem>> {
    let text = request.text;
    let mut tokens = token_iter(source).peekable();
    let mut imported = HashSet::new();
    let mut active = None;
    while let Some(keyword) = tokens.next() {
        if keyword.kind != K::Name || &text[keyword.start as usize..keyword.end as usize] != "use" {
            break;
        }
        let Some(target) = tokens.peek().copied() else {
            break;
        };
        let quoted = target.kind == K::Quote;
        let (end, close) = match target.kind {
            K::Name => {
                tokens.next();
                (target.end, None)
            }
            K::Quote => {
                tokens.next();
                let content = tokens.next_if(|token| token.kind == K::Text);
                match tokens.next_if(|token| token.kind == K::Quote) {
                    Some(close) => (close.end, Some(close.start)),
                    None => (
                        content.map_or(target.end, |token| line_end(text, token.start)),
                        None,
                    ),
                }
            }
            _ => (offset, None),
        };
        let from = target.start.min(offset);
        let empty = target.start >= offset
            && (matches!(target.kind, K::Eof | K::Semicolon)
                || text[offset as usize..target.start as usize].contains(['\n', '\r']));
        let gap = &text[keyword.end as usize..from.max(keyword.end) as usize];
        if keyword.end < offset
            && offset <= close.unwrap_or(end)
            && gap.chars().all(char::is_whitespace)
            && (empty || matches!(target.kind, K::Name | K::Quote))
        {
            let quoted = quoted && target.start < offset;
            let prefix_start = from + u32::from(quoted);
            let end = if empty { offset } else { end };
            active = Some((
                Span { start: from, end },
                quoted,
                &text[prefix_start as usize..offset as usize],
            ));
        } else if matches!(target.kind, K::Name | K::Quote) {
            imported.insert(&text[target.start as usize..end as usize]);
        }
        if tokens.next_if(|token| token.kind == K::Semicolon).is_none() {
            break;
        }
    }

    let (span, quoted, prefix) = active?;
    let range = request.lines.range(text, span);
    let semicolon = text[span.end as usize..].trim_start().starts_with(';');
    let mut items = Vec::new();
    let mut add = |label: &str, detail: String, kind, mut new_text: String| {
        if imported.contains(new_text.as_str()) {
            return;
        }
        let filter_text = (kind != CompletionItemKind::MODULE).then(|| new_text.clone());
        if kind != CompletionItemKind::FOLDER && !semicolon {
            new_text.push(';');
        }
        items.push(CompletionItem {
            label: label.to_owned(),
            kind: Some(kind),
            detail: Some(detail),
            filter_text,
            sort_text: Some(format!(
                "{}{label}",
                if kind == CompletionItemKind::MODULE {
                    0
                } else {
                    1
                }
            )),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
            ..CompletionItem::default()
        });
    };
    if !quoted {
        for name in ["engine", "ui", "persist", "std"] {
            if name.starts_with(prefix) {
                add(
                    name,
                    "Built-in module".into(),
                    CompletionItemKind::MODULE,
                    name.into(),
                );
            }
        }
        if let Some(path) = request.path {
            let resolver = ImportResolver::new(path);
            if let Ok(dependencies) = resolver.dependencies() {
                for (name, target) in dependencies.filter(|(name, _)| name.starts_with(prefix)) {
                    add(
                        name,
                        target.display().to_string(),
                        CompletionItemKind::MODULE,
                        name.into(),
                    );
                }
            };
        }
    }
    if let Some(path) = request.path.filter(|_| quoted || prefix.is_empty())
        && let Some(prefix) = decode_import_path(prefix)
    {
        files(path, &prefix, &mut add);
    }
    Some(items)
}

fn files(
    path: &Path,
    prefix: &str,
    add: &mut impl FnMut(&str, String, CompletionItemKind, String),
) {
    if Path::new(prefix).is_absolute() || prefix.contains(['\n', '\r', '\0']) {
        return;
    }
    let base = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (dir, stem) = prefix
        .rsplit_once('/')
        .map_or(("", prefix), |(dir, stem)| (&prefix[..dir.len() + 1], stem));
    let display_dir = if dir.is_empty() && prefix.is_empty() {
        "./"
    } else {
        dir
    };
    let mut children = Vec::new();
    if "../".starts_with(stem) && (dir.is_empty() || !stem.is_empty()) {
        children.push(("../".into(), true));
    }
    if let Ok(entries) = std::fs::read_dir(base.join(dir)) {
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with(stem) || name.starts_with('.') && !stem.starts_with('.') {
                continue;
            }
            let Ok(mut ty) = entry.file_type() else {
                continue;
            };
            if ty.is_symlink() {
                let Ok(metadata) = std::fs::metadata(entry.path()) else {
                    continue;
                };
                ty = metadata.file_type();
            }
            if ty.is_dir() {
                children.push((format!("{name}/"), true));
            } else if ty.is_file()
                && Path::new(&name).extension().is_some_and(|ext| ext == "ecs")
                && (!matches!(dir, "" | "./") || Some(name.as_ref()) != path.file_name())
            {
                children.push((name, false));
            }
        }
    }
    children.sort_unstable();
    for (name, directory) in children {
        let dir = if name == "../" && display_dir == "./" {
            ""
        } else {
            display_dir
        };
        let label = format!("{dir}{name}");
        let mut insert = String::from("\"");
        for ch in label.chars() {
            match ch {
                '\n' => insert.push_str("\\n"),
                '\r' => insert.push_str("\\r"),
                '\t' => insert.push_str("\\t"),
                '\\' | '"' | '{' | '}' => {
                    insert.push('\\');
                    insert.push(ch);
                }
                _ => insert.push(ch),
            }
        }
        let kind = if directory {
            CompletionItemKind::FOLDER
        } else {
            insert.push('"');
            CompletionItemKind::FILE
        };
        add(
            &label,
            if directory {
                "Directory"
            } else {
                "RECS source"
            }
            .into(),
            kind,
            insert,
        );
    }
}

fn line_end(text: &str, start: u32) -> u32 {
    text[start as usize..]
        .find(['\n', '\r'])
        .map_or(text.len() as u32, |len| start + len as u32)
}
