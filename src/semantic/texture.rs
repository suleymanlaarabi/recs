//! Pictures of surfaces, embedded as plain pixels.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// Four bytes for each pixel, from the top left corner.
#[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
pub(crate) struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

const SIDE: usize = 8192;
type Known = HashMap<PathBuf, (SystemTime, u64, Arc<Picture>)>;
/// The language server checks a program at each edit: it decodes a file once.
static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

pub(super) fn load(path: &Path) -> Result<Arc<Picture>, String> {
    let about = path.metadata().map_err(|e| e.to_string())?;
    if !about.is_file() {
        return Err("expected a regular file".into());
    }
    let changed = about.modified().map_err(|e| e.to_string())?;
    if let Some((time, size, picture)) = KNOWN.lock().unwrap().get(path)
        && (*time, *size) == (changed, about.len())
    {
        return Ok(picture.clone());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let picture = Arc::new(if bytes.starts_with(b"\x89PNG") {
        png(&bytes)?
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(&bytes)?
    } else {
        return Err("expected a PNG or JPEG picture".into());
    });
    let entry = (changed, about.len(), picture.clone());
    KNOWN.lock().unwrap().insert(path.to_owned(), entry);
    Ok(picture)
}

fn sized(width: usize, height: usize) -> Result<(), String> {
    if width == 0 || height == 0 || width > SIDE || height > SIDE {
        return Err(format!("a side has 1 to {SIDE} pixels"));
    }
    Ok(())
}

fn png(bytes: &[u8]) -> Result<Picture, String> {
    use png::{ColorType, Decoder, Transformations};
    let mut decoder = Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let (width, height) = (reader.info().width, reader.info().height);
    sized(width as usize, height as usize)?;
    let mut raw = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the picture is too large")?
    ];
    let frame = reader.next_frame(&mut raw).map_err(|e| e.to_string())?;
    let raw = &raw[..frame.buffer_size()];
    let pixels = match frame.color_type {
        ColorType::Rgba => raw.to_vec(),
        ColorType::Rgb => widen(raw),
        ColorType::Grayscale => raw.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        ColorType::GrayscaleAlpha => raw
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[v, a]| [v, v, v, a])
            .collect(),
        ColorType::Indexed => return Err("unsupported palette".into()),
    };
    Ok(Picture {
        width,
        height,
        pixels,
    })
}

fn jpeg(bytes: &[u8]) -> Result<Picture, String> {
    use zune_jpeg::zune_core::{
        bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
    };
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions().ok_or("damaged picture")?;
    sized(width, height)?;
    let raw = decoder.decode().map_err(|e| e.to_string())?;
    Ok(Picture {
        width: width as u32,
        height: height as u32,
        pixels: widen(&raw),
    })
}

fn widen(raw: &[u8]) -> Vec<u8> {
    let colors = raw.as_chunks().0.iter();
    colors.flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
}
