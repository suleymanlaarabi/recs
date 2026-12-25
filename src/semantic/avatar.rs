//! Characters and motions exported by mz2, embedded unchanged.
use std::path::Path;

pub(crate) const BONES: usize = 52;
const MODEL_BONES: usize = 56;
/// Words of a model before its vertices.
const HEADER: usize = 368;
const VERTEX: usize = 28;
/// Same bound as the exporter.
const LEVEL_VERTICES: u64 = 1 << 18;
const FRAME: usize = (BONES + 1) * 8;

fn read(
    path: &Path,
    magic: &[u8; 4],
    header: usize,
    version: u32,
) -> Result<(Vec<u8>, Vec<u32>), String> {
    if !path.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if !bytes.starts_with(magic) || bytes.len() < header * 4 {
        let name = String::from_utf8_lossy(magic);
        return Err(format!("expected a {name} file exported by mz2"));
    }
    let words: Vec<u32> = bytes[..header * 4]
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    if words[1] != version {
        return Err(format!("unsupported version {}, export it again", words[1]));
    }
    Ok((bytes, words))
}

/// The renderer indexes with these counts, so every range is checked here.
pub(super) fn model(path: &Path) -> Result<Vec<u8>, String> {
    let (bytes, words) = read(path, b"RCHR", HEADER, 5)?;
    let [side, mips, vertices, indices, texture] = [2, 3, 4, 5, 6].map(|i| u64::from(words[i]));
    let invalid = || "damaged character file".to_string();
    if !side.is_power_of_two() || !(4..=16384).contains(&side) {
        return Err(invalid());
    }
    let expected: u64 = (0..mips.min(16))
        .map(|mip| ((side >> mip).max(1).div_ceil(4)).pow(2) * 16)
        .sum();
    let index_bytes = indices * 4;
    let size = HEADER as u64 * 4
        + vertices * VERTEX as u64
        + index_bytes
        + u64::from(words[7]) * 16
        + texture;
    // RCHR v5 stores 56 joints (52 humanoid + 4 bust), 4 regions, options, then nine
    // center/radii pairs followed by four limb dimensions.
    for (i, row) in words[276..352].chunks_exact(4).enumerate() {
        for (j, &bits) in row.iter().enumerate() {
            let v = f32::from_bits(bits);
            if !(-3.0..=3.0).contains(&v)
                || ((i == 18 || (i % 2 == 1 && j < 3)) && v <= 0.0)
            {
                return Err(invalid());
            }
        }
    }
    let frequency = f32::from_bits(words[272]);
    let fullness = f32::from_bits(words[273]);
    if !(1.0..=100.0).contains(&frequency)
        || !(0.5..=2.0).contains(&fullness)
        || vertices > 4 * LEVEL_VERTICES
    {
        return Err(invalid());
    }
    if mips == 0 || side >> (mips - 1) < 4 || texture != expected || size != bytes.len() as u64 {
        return Err(invalid());
    }
    let first_index = HEADER * 4 + vertices as usize * VERTEX;
    let table = &bytes[first_index + index_bytes as usize..bytes.len() - texture as usize];
    let mut cursor = 0;
    let mut next = (0, 0);
    let levels: Vec<[u64; 4]> = words[HEADER - 16..]
        .chunks_exact(4)
        .map(|level| [0, 1, 2, 3].map(|i| u64::from(level[i])))
        .collect();
    for (at, &[vertex, index, opaque, cut]) in levels.iter().enumerate() {
        let end = levels.get(at + 1).map_or(vertices, |level| level[0]);
        if (vertex, index) != next
            || end <= vertex
            || end > vertices
            || end - vertex > LEVEL_VERTICES
            || index + opaque + cut > indices
            || opaque % 3 != 0
            || cut % 3 != 0
        {
            return Err(invalid());
        }
        let geometry =
            &bytes[HEADER * 4 + vertex as usize * VERTEX..HEADER * 4 + end as usize * VERTEX];
        for v in geometry.chunks_exact(VERTEX) {
            if u16::from_le_bytes([v[6], v[7]]) >= 4
                || v[16..20].iter().any(|&bone| usize::from(bone) >= MODEL_BONES)
            {
                return Err(invalid());
            }
            let span = u32::from_le_bytes(v[24..28].try_into().unwrap()) as usize;
            if span == 0 {
                continue;
            }
            let count = span & 15;
            if count == 0 || span & !15 != cursor || cursor + 16 * count > table.len() {
                return Err(invalid());
            }
            let mut last = None;
            for record in table[cursor..cursor + 16 * count].chunks_exact(16) {
                let channel = u32::from_le_bytes(record[..4].try_into().unwrap());
                if channel >= [12, 12, 5, 0][at]
                    || (at == 1 && channel == 10)
                    || last.is_some_and(|prev| prev >= channel)
                {
                    return Err(invalid());
                }
                last = Some(channel);
            }
            cursor += 16 * count;
        }
        let range =
            first_index + 4 * index as usize..first_index + 4 * (index + opaque + cut) as usize;
        if bytes[range]
            .chunks_exact(4)
            .any(|i| u64::from(u32::from_le_bytes(i.try_into().unwrap())) >= end - vertex)
        {
            return Err(invalid());
        }
        next = (end, index + opaque + cut);
    }
    if cursor != table.len() || next.1 != indices {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn animation(path: &Path) -> Result<Vec<u8>, String> {
    let (bytes, words) = read(path, b"RANM", 4, 1)?;
    let duration = f32::from_bits(words[3]);
    if words[2] < 2
        || !(duration > 0.0 && duration.is_finite())
        || bytes.len() as u64 != 16 + u64::from(words[2]) * FRAME as u64
    {
        return Err("damaged animation file".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(name: &str, bytes: &[u8]) -> (Result<Vec<u8>, String>, Result<Vec<u8>, String>) {
        let path = std::env::temp_dir().join(format!("recs-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let result = (model(&path), animation(&path));
        std::fs::remove_file(path).unwrap();
        result
    }

    #[test]
    fn damaged_avatar_files_are_rejected() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/plaza/characters");
        let hero = std::fs::read(assets.join("rose.rchar")).unwrap();
        assert!(load("whole", &hero).0.is_ok());
        assert!(load("whole", &hero).1.is_err());
        assert!(load("short", &hero[..hero.len() - 16]).0.is_err());
        // A joint and an index outside of their tables.
        let mut joint = hero.clone();
        joint[HEADER * 4 + 16] = MODEL_BONES as u8;
        assert!(load("joint", &joint).0.is_err());
        let vertices = u32::from_le_bytes(hero[16..20].try_into().unwrap()) as usize;
        let mut version = hero.clone();
        version[4] = 4;
        assert!(load("version", &version).0.is_err());
        let mut radius = hero.clone();
        radius[280 * 4..281 * 4].fill(0);
        assert!(load("radius", &radius).0.is_err());
        let mut span = hero.clone();
        span[HEADER * 4 + 24..][..4].fill(0xff);
        assert!(load("span", &span).0.is_err());
        let mut bad_channel = hero.clone();
        let indices = u32::from_le_bytes(hero[20..24].try_into().unwrap()) as usize;
        bad_channel[HEADER * 4 + vertices * VERTEX + 4 * indices] = 12;
        assert!(load("channel", &bad_channel).0.is_err());
        let mut index = hero;
        index[HEADER * 4 + vertices * VERTEX..][..4].fill(0xff);
        assert!(load("index", &index).0.is_err());

        let walk = std::fs::read(assets.join("walk.ranim")).unwrap();
        assert!(load("walk", &walk).1.is_ok());
        assert!(load("cut", &walk[..walk.len() - 1]).1.is_err());
        assert!(load("empty", &[]).1.is_err());
    }
}
