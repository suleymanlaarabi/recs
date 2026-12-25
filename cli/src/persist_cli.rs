//! Schema inspection and offline slot tools. Never start the game to inspect data.
use recs::source::{ImportResolver, Program};
use serde_json::{Value, json};
use std::os::unix::fs::FileExt;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub fn dispatch() -> Option<Result<(), String>> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    if mode != "persist" && mode != "save" {
        return None;
    }
    let Ok(args) = args.map(|s| s.into_string()).collect::<Result<Vec<_>, _>>() else {
        return Some(Err("expected UTF-8 arguments".into()));
    };
    Some(if mode == "persist" {
        schema(&args)
    } else {
        save(&args)
    })
}

fn schema_for(path: &Path) -> Result<Value, String> {
    let program = Program::load(path).map_err(|e| e.to_string())?;
    let source = program.source(super::FILE);
    let hir = recs::lower_compact(&source).map_err(|errors| {
        super::report(&source, &errors);
        "invalid program".to_string()
    })?;
    recs::native::persistence_schema(&hir)
}
fn schema(args: &[String]) -> Result<(), String> {
    let [action, file] = args else {
        return Err(super::USAGE.into());
    };
    let path = Path::new(file);
    let schema = schema_for(path)?;
    let data = serde_json::to_string_pretty(&schema).unwrap();
    let dir = path.parent().unwrap().join("schemas");
    match action.as_str() {
        "inspect" => println!("{data}"),
        "freeze" => {
            let file = dir.join(format!(
                "{}-{:016x}.json",
                schema["game"].as_str().unwrap(),
                checksum(data.as_bytes())
            ));
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            fs::write(&file, data).map_err(|e| e.to_string())?;
            println!("{}", file.display());
        }
        "validate" => {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let file = entry.map_err(|e| e.to_string())?.path();
                if file.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let old: Value =
                    serde_json::from_slice(&fs::read(&file).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                if old["game"] != schema["game"] {
                    continue;
                }
                for (key, before) in old["fields"].as_object().ok_or("invalid schema")? {
                    let Some(after) = schema["fields"].get(key) else {
                        continue;
                    };
                    if !compatible(before, after) {
                        return Err(format!("{}: incompatible field {key}", file.display()));
                    }
                }
            }
            println!("valid");
        }
        _ => return Err(super::USAGE.into()),
    }
    Ok(())
}
fn compatible(before: &Value, after: &Value) -> bool {
    if before["scope"] != after["scope"] || before["buffer"] != after["buffer"] {
        return false;
    }
    if before["type"] == after["type"] {
        return true;
    }
    if after["buffer"] != false {
        return false;
    }
    let (a, b) = (
        before["type"].as_str().unwrap_or(""),
        after["type"].as_str().unwrap_or(""),
    );
    if let (Some(a), Some(b)) = (
        a.strip_prefix("e(").and_then(|v| v.strip_suffix(')')),
        b.strip_prefix("e(").and_then(|v| v.strip_suffix(')')),
    ) {
        return a
            .split(',')
            .all(|name| b.split(',').any(|other| name == other));
    }
    ["u", "i"].iter().any(|prefix| {
        let bits = |s: &str| s.strip_prefix(prefix).and_then(|b| b.parse::<u8>().ok());
        matches!((bits(a),bits(b)),(Some(a),Some(b)) if a<b)
    })
}
fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325u64, |sum, &byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn save(args: &[String]) -> Result<(), String> {
    let mut profile = None;
    let mut game = None;
    let mut params = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--profile" => profile = Some(it.next().ok_or("missing profile ID")?.to_owned()),
            "--game" => {
                game = Some(
                    schema_for(Path::new(it.next().ok_or("missing game file")?))?["game"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                )
            }
            _ => params.push(arg.as_str()),
        }
    }
    let id = match game {
        Some(id) => id,
        None => ImportResolver::new(Path::new("main.ecs"))
            .game_id()?
            .ok_or("provide --game FILE or set game.id in recs.toml")?
            .to_string(),
    };
    let root = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .ok_or("no data directory")?;
    if !valid(&id) {
        return Err("invalid game ID".into());
    }
    let root = root.join(id);
    let profile = profile
        .unwrap_or_else(|| fs::read_to_string(root.join("current")).unwrap_or("default".into()));
    if !valid(&profile) {
        return Err("invalid profile ID".into());
    }
    let dir = root.join("profiles").join(profile).join("saves");
    let read = |id: &str| -> Result<_, String> {
        if !valid(id) {
            return Err("invalid slot ID".into());
        }
        let data = fs::read(dir.join(format!("{id}.recs"))).map_err(|e| format!("{id}: {e}"))?;
        decode(&data, &dir.join(format!("{id}.recs.pages")))
            .ok_or_else(|| format!("{id}: invalid or damaged slot"))
    };
    match params.as_slice() {
        ["list"] => {
            if !dir.exists() {
                return Ok(());
            }
            let mut ids = Vec::new();
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let name = entry.map_err(|e| e.to_string())?.file_name();
                if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".recs")) {
                    ids.push(id.to_owned());
                }
            }
            ids.sort();
            for id in ids {
                println!("{id}");
            }
        }
        ["inspect", id] => {
            for (key, (ty, bytes)) in read(id)? {
                println!("{key} {ty} {} bytes", bytes.len());
            }
        }
        ["validate", id] => {
            read(id)?;
            println!("valid");
        }
        ["export", id] => {
            let fields = read(id)?
                .into_iter()
                .map(|(key, (ty, data))| (key, json!({"type":ty,"bytes":data})))
                .collect::<BTreeMap<_, _>>();
            println!("{}", json!(fields));
        }
        ["diff", a, b] => {
            let (left, right) = (read(a)?, read(b)?);
            for key in left
                .keys()
                .chain(right.keys())
                .collect::<std::collections::BTreeSet<_>>()
            {
                if left.get(key) != right.get(key) {
                    println!("{key}");
                }
            }
        }
        _ => return Err(super::USAGE.into()),
    }
    Ok(())
}
type Fields = BTreeMap<String, (String, Vec<u8>)>;
fn decode(data: &[u8], pages: &Path) -> Option<Fields> {
    let (content, expected) = data.split_at_checked(data.len().checked_sub(8)?)?;
    if checksum(content) != u64::from_le_bytes(expected.try_into().ok()?) {
        return None;
    }
    let mut input = content.strip_prefix(b"RECS\x01\x02")?;
    let mut fields = Fields::new();
    while !input.is_empty() {
        let mut size = || Some(usize::from_le_bytes(input.split_off(..8)?.try_into().ok()?));
        let (key, ty, n) = (size()?, size()?, size()?);
        let key = std::str::from_utf8(input.split_off(..key)?)
            .ok()?
            .to_string();
        let ty = std::str::from_utf8(input.split_off(..ty)?)
            .ok()?
            .to_string();
        let data = if n >> 63 == 0 {
            input.split_off(..n)?.to_vec()
        } else {
            let n = n & !(1usize << 63);
            let file = fs::File::open(pages).ok()?;
            let chunk = usize::from_le_bytes(input.split_off(..8)?.try_into().ok()?);
            if chunk == 0
                || chunk > 16 * 1024 * 1024
                || n == 0
                || n > u32::MAX as usize
                || n > file.metadata().ok()?.len() as usize
                || n.div_ceil(chunk) > input.len() / 16
            {
                return None;
            }
            let mut output = vec![0; n];
            for block in output.chunks_mut(chunk) {
                let offset = u64::from_le_bytes(input.split_off(..8)?.try_into().ok()?);
                let hash = u64::from_le_bytes(input.split_off(..8)?.try_into().ok()?);
                file.read_exact_at(block, offset).ok()?;
                if checksum(block) != hash {
                    return None;
                }
            }
            output
        };
        if key.is_empty() || !ty.starts_with(['=', '*']) || fields.insert(key, (ty, data)).is_some()
        {
            return None;
        }
    }
    Some(fields)
}
