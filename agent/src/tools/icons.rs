//! Icons of a game, painted by the service on one sheet: one picture costs the
//! same for one icon as for nine, and they share their style.
use crate::draft::Draft;
use crate::model::{Failure, Model, Usage};
use serde_json::Value;
use std::sync::atomic::AtomicBool;

const MOST: usize = 9;
/// The side of an icon: twice the largest size on a screen.
const SIDE: usize = 192;
/// Fainter pixels are not part of a drawing.
const SEEN: u8 = 24;

/// Pixels in RGBA.
struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

/// Paint the icons, save each in the assets of the game, and give what to tell
/// the model with a view of the sheet.
pub fn draw(
    model: &mut dyn Model,
    draft: &Draft,
    arguments: &Value,
    stop: &AtomicBool,
) -> Result<(String, Vec<u8>, Usage), String> {
    let word = |value: &Value| crate::items::squeeze(value.as_str().unwrap_or(""));
    let icons: Vec<_> = arguments["icons"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|icon| {
            (
                crate::plan::slug(&word(&icon["name"])),
                word(&icon["shows"]),
            )
        })
        .collect();
    if icons.is_empty() || icons.len() > MOST {
        return Err(format!(
            "ask for one to {MOST} icons, you asked for {}",
            icons.len()
        ));
    }
    let columns = (1..).find(|n| n * n >= icons.len()).unwrap();
    let rows = icons.len().div_ceil(columns);
    let mut sentence = format!(
        "A sprite sheet of exactly {} game icons in a strict grid of {columns} columns and {rows} rows of equal cells. One icon in the middle of each cell, with wide empty margins: nothing crosses a cell. \
         Transparent background. No text, frame, line or shadow on the ground. Bold clean silhouettes, readable at 40 pixels. One style for all: {}.",
        icons.len(),
        word(&arguments["style"])
    );
    for (row, icons) in icons.chunks(columns).enumerate() {
        sentence += &format!(
            " Row {}: {}.",
            row + 1,
            icons
                .iter()
                .map(|(_, shows)| &**shows)
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    let (png, used) = model
        .draw(&sentence, stop)
        .map_err(|failure| match failure {
            Failure::Cancelled => "stopped".to_owned(),
            why => format!("no icon was painted ({why}): use IconName"),
        })?;
    let sheet = read(&png)?;
    let mut out = String::from("painted, each a square with a transparent ground:\n");
    for ((name, shows), cell) in icons.iter().zip(cells(&sheet, columns, rows)) {
        let Some(icon) = cut(&sheet, cell) else {
            out += &format!("MISSING: {name}, use an IconName for it\n");
            continue;
        };
        let file = draft
            .asset(name, &write(&icon)?)
            .map_err(|e| format!("cannot save the icon: {e}"))?;
        out += &format!("{file}: {shows}\n");
    }
    out += "Image { source: \"assets/NAME.png\" fit: Contain width: 40 height: 40 }\n";
    Ok((out, crate::tools::run::shrink(&png, 512)?, used))
}

fn read(png: &[u8]) -> Result<Picture, String> {
    let bad = |e: &dyn std::fmt::Display| format!("cannot read the painted sheet: {e}");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().map_err(|e| bad(&e))?;
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the sheet is too large")?
    ];
    let info = reader.next_frame(&mut pixels).map_err(|e| bad(&e))?;
    if info.color_type != png::ColorType::Rgba {
        return Err(bad(&"it has no colors"));
    }
    Ok(Picture {
        width: info.width as usize,
        height: info.height as usize,
        pixels,
    })
}

fn write(picture: &Picture) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, picture.width as u32, picture.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&picture.pixels))
        .map_err(|e| e.to_string())?;
    Ok(out)
}

impl Picture {
    fn alpha(&self, x: usize, y: usize) -> u8 {
        self.pixels[(y * self.width + x) * 4 + 3]
    }
}

/// Where to cut `length` in `parts`: the emptiest line near each equal part.
fn lines(length: usize, parts: usize, ink: impl Fn(usize) -> usize) -> Vec<usize> {
    let reach = length / parts / 6;
    let mut out = vec![0];
    for part in 1..parts {
        let middle = length * part / parts;
        out.push(
            (middle - reach..=middle + reach)
                .min_by_key(|&at| (ink(at), at.abs_diff(middle)))
                .unwrap_or(middle),
        );
    }
    out.push(length);
    out
}

/// Left, top, right and bottom of each cell, row by row.
fn cells(sheet: &Picture, columns: usize, rows: usize) -> Vec<[usize; 4]> {
    let down = lines(sheet.height, rows, |y| {
        (0..sheet.width)
            .filter(|&x| sheet.alpha(x, y) > SEEN)
            .count()
    });
    let mut out = Vec::new();
    for row in down.windows(2) {
        let across = lines(sheet.width, columns, |x| {
            (row[0]..row[1])
                .filter(|&y| sheet.alpha(x, y) > SEEN)
                .count()
        });
        out.extend(
            across
                .windows(2)
                .map(|column| [column[0], row[0], column[1], row[1]]),
        );
    }
    out
}

/// The drawing of a cell, in the middle of a square.
fn cut(sheet: &Picture, [left, top, right, bottom]: [usize; 4]) -> Option<Picture> {
    let inked = || {
        (top..bottom)
            .flat_map(|y| (left..right).map(move |x| (x, y)))
            .filter(|&(x, y)| sheet.alpha(x, y) > SEEN)
    };
    let (x0, x1) = (inked().map(|p| p.0).min()?, inked().map(|p| p.0).max()? + 1);
    let (y0, y1) = (inked().map(|p| p.1).min()?, inked().map(|p| p.1).max()? + 1);
    let side = (x1 - x0).max(y1 - y0) as f32 * 1.06;
    let (from_x, from_y) = (
        (x0 + x1) as f32 / 2.0 - side / 2.0,
        (y0 + y1) as f32 / 2.0 - side / 2.0,
    );
    let step = side / SIDE as f32;
    let mut pixels = Vec::with_capacity(SIDE * SIDE * 4);
    // The mean of the pixels under each new one. Clear pixels have no color.
    let under = |from: f32, at: usize, low: usize, high: usize| {
        let start = (from + at as f32 * step).floor();
        let end = (from + (at + 1) as f32 * step).ceil().max(start + 1.0);
        (start as i64..end as i64, low as i64..high as i64)
    };
    for y in 0..SIDE {
        for x in 0..SIDE {
            let ((columns, across), (rows, down)) =
                (under(from_x, x, x0, x1), under(from_y, y, y0, y1));
            let count = ((columns.end - columns.start) * (rows.end - rows.start)) as u32;
            let mut sum = [0u32; 4];
            for row in rows.filter(|row| down.contains(row)) {
                for column in columns.clone().filter(|column| across.contains(column)) {
                    let at = (row as usize * sheet.width + column as usize) * 4;
                    let alpha = u32::from(sheet.pixels[at + 3]);
                    for channel in 0..3 {
                        sum[channel] += u32::from(sheet.pixels[at + channel]) * alpha;
                    }
                    sum[3] += alpha;
                }
            }
            let color = |channel: usize| (sum[channel] / sum[3].max(1)) as u8;
            pixels.extend([color(0), color(1), color(2), (sum[3] / count) as u8]);
        }
    }
    Some(Picture {
        width: SIDE,
        height: SIDE,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_is_cut_between_its_drawings() {
        // Two columns whose first drawing goes over the middle.
        let mut sheet = Picture {
            width: 120,
            height: 60,
            pixels: vec![0; 120 * 60 * 4],
        };
        for (from, to, red) in [(10, 64, 255), (80, 110, 100)] {
            for y in 20..40 {
                for x in from..to {
                    sheet.pixels[(y * 120 + x) * 4..][..4].copy_from_slice(&[red, 0, 0, 255]);
                }
            }
        }
        let cells = cells(&sheet, 2, 1);
        assert!((64..=80).contains(&cells[0][2]), "{cells:?}");
        let icon = cut(&sheet, cells[1]).unwrap();
        let middle = (SIDE / 2 * SIDE + SIDE / 2) * 4;
        assert_eq!(
            (
                icon.width,
                &icon.pixels[middle..middle + 4],
                icon.alpha(0, 0)
            ),
            (SIDE, &[100, 0, 0, 255][..], 0)
        );
        assert!(cut(&sheet, [0, 0, 5, 5]).is_none());
    }
}
