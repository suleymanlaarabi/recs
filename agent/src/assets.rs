//! Files that the user drops on the game. The formats are those of RECS.
use std::path::Path;

/// What an asset is, in a few words. An error names the accepted formats.
pub fn describe(name: &str, bytes: &[u8]) -> Result<String, String> {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match &*ext {
        "wav" => wav(bytes),
        "png" => {
            let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
            let reader = decoder
                .read_info()
                .map_err(|e| format!("{name} is not a valid PNG: {e}"))?;
            let info = reader.info();
            Ok(format!("image, {}x{}", info.width, info.height))
        }
        "mz2" => Ok(format!("3D character, {} KB", bytes.len() / 1024)),
        _ => Err(format!(
            "{name}: RECS reads sounds in WAV (16-bit PCM), images in PNG and characters in MZ2. Convert the file first"
        )),
    }
}

fn wav(bytes: &[u8]) -> Result<String, String> {
    let bad = || {
        "a sound must be a WAV file, 16-bit PCM, mono or stereo. Export it again with these settings".to_owned()
    };
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(bad());
    }
    let u16_at = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (mut at, mut format, mut length) = (12, None, None);
    while let (Some(id), Some(size)) = (bytes.get(at..at + 4), u32_at(at + 4)) {
        match id {
            b"fmt " => {
                format = Some((
                    u16_at(at + 8),
                    u16_at(at + 10),
                    u32_at(at + 12),
                    u16_at(at + 22),
                ))
            }
            b"data" => length = Some(size),
            _ => {}
        }
        at = at
            .saturating_add(8)
            .saturating_add(size as usize)
            .saturating_add(size as usize & 1);
    }
    match (format, length) {
        (Some((Some(1), Some(channels @ 1..=2), Some(rate @ 1..), Some(16))), Some(length)) => {
            let seconds = f64::from(length) / f64::from(rate) / f64::from(channels) / 2.0;
            Ok(format!(
                "sound, {seconds:.1} s, {}",
                if channels == 1 { "mono" } else { "stereo" }
            ))
        }
        _ => Err(bad()),
    }
}

/// Copy a dropped file in `assets/` under a simple name. Gives its path.
pub fn import(game: &Path, file: &Path) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    describe(&name, &bytes)?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    let stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let folder = game.join("assets");
    for number in 0..1000 {
        let name = if number == 0 {
            format!("{stem}.{}", ext.to_lowercase())
        } else {
            format!("{stem}_{number}.{}", ext.to_lowercase())
        };
        match std::fs::read(folder.join(&name)) {
            Ok(old) if old == bytes => return Ok(format!("assets/{name}")),
            Ok(_) => {}
            Err(_) => {
                crate::draft::write(&folder.join(&name), &bytes).map_err(|e| e.to_string())?;
                return Ok(format!("assets/{name}"));
            }
        }
    }
    Err("too many files have this name".into())
}
