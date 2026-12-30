//! Color swatches of `#rrggbb` literals.
use lsp_types::{Color, ColorInformation, ColorPresentation, Range, TextEdit};
use recs::source::{FileId, Source};
use recs::syntax::{TokenKind, tokens};

use crate::model::Span;
use crate::text::Lines;

pub(crate) fn rgb(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

pub(crate) fn document(text: &str, lines: &Lines) -> Vec<ColorInformation> {
    let Ok(source) = Source::new(FileId(0), "", text) else {
        return Vec::new();
    };
    tokens(&source)
        .into_iter()
        .filter_map(|token| {
            if token.kind != TokenKind::Hex {
                return None;
            }
            let [red, green, blue] = rgb(&text[token.start as usize..token.end as usize])?
                .map(|byte| f32::from(byte) / 255.0);
            Some(ColorInformation {
                range: lines.range(text, Span::new(token.start, token.end)),
                color: Color {
                    red,
                    green,
                    blue,
                    alpha: 1.0,
                },
            })
        })
        .collect()
}

pub(crate) fn presentation(color: Color, range: Range) -> Option<ColorPresentation> {
    if color.alpha != 1.0 {
        return None;
    }
    let [red, green, blue] = [color.red, color.green, color.blue]
        .map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8);
    let label = format!("#{red:02x}{green:02x}{blue:02x}");
    Some(ColorPresentation {
        text_edit: Some(TextEdit {
            range,
            new_text: label.clone(),
        }),
        label,
        ..ColorPresentation::default()
    })
}
