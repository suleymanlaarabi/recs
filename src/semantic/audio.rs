//! Loads sound files and turns them into WAV data.
use std::{ops::Range, path::Path};

#[derive(Debug)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub(crate) struct Clip {
    pub bytes: Vec<u8>,
    pub channels: u32,
    pub frames: u32,
    rate: u32,
    data: Range<usize>,
}

impl Clip {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err("expected a regular WAV file".into());
        }
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let (channels, rate, data) = wav_header(&bytes).map_err(str::to_owned)?;
        let input_frames = data.len() as u64 / (2 * u64::from(channels));
        let frames = (input_frames * 48_000).div_ceil(u64::from(rate));
        if frames * u64::from(channels) > u64::from(u32::MAX) {
            return Err("resampled WAV is too large".into());
        }
        Ok(Self {
            bytes,
            channels,
            frames: frames as u32,
            rate,
            data,
        })
    }

    #[cfg(feature = "native")]
    pub fn append_pcm(&self, out: &mut Vec<u8>) {
        let data = &self.bytes[self.data.clone()];
        if self.rate == 48_000 {
            out.extend_from_slice(data);
            return;
        }
        let stride = 2 * self.channels as usize;
        let input_frames = data.len() / stride;
        let sample = |frame: usize, channel: usize| {
            let at = frame * stride + 2 * channel;
            i64::from(i16::from_le_bytes([data[at], data[at + 1]]))
        };
        for frame in 0..u64::from(self.frames) {
            let phase = frame * u64::from(self.rate);
            let base = (phase / 48_000) as usize;
            let fraction = (phase % 48_000) as i64;
            for channel in 0..self.channels as usize {
                let a = sample(base, channel);
                let b = sample((base + 1).min(input_frames - 1), channel);
                let value = (a + (b - a) * fraction / 48_000) as i16;
                out.extend(value.to_le_bytes());
            }
        }
    }
}

fn wav_header(bytes: &[u8]) -> Result<(u32, u32, Range<usize>), &'static str> {
    const INVALID: &str = "invalid WAV file";
    let size = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap());
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(INVALID);
    }
    let end = (size(&bytes[4..8]) as usize)
        .checked_add(8)
        .ok_or(INVALID)?;
    let mut chunks = bytes.get(12..end).ok_or(INVALID)?;
    let (mut format, mut data) = (None, None);
    while !chunks.is_empty() {
        let header = chunks.get(..8).ok_or(INVALID)?;
        let len = size(&header[4..]) as usize;
        let payload = chunks.get(8..8 + len).ok_or(INVALID)?;
        match &header[..4] {
            b"fmt " if format.is_none() => format = Some(payload),
            b"data" if data.is_none() => {
                let start = end - chunks.len() + 8;
                data = Some(start..start + len);
            }
            b"fmt " | b"data" => return Err(INVALID),
            _ => {}
        }
        chunks = chunks.get(8 + len + len % 2..).ok_or(INVALID)?;
    }
    let fmt = format.filter(|fmt| fmt.len() >= 16).ok_or(INVALID)?;
    let short = |at| u32::from(u16::from_le_bytes([fmt[at], fmt[at + 1]]));
    let channels = short(2);
    // WAVE_FORMAT_EXTENSIBLE can carry the same integer PCM encoding.
    const PCM_GUID: [u8; 16] = [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
    let pcm = short(0) == 1
        || (short(0) == 0xfffe
            && fmt.len() >= 40
            && short(16) >= 22
            && 18 + short(16) as usize <= fmt.len()
            && short(18) == 16
            && fmt[24..40] == PCM_GUID);
    if !pcm || !matches!(channels, 1 | 2) || short(14) != 16 {
        return Err("unsupported WAV format (expected mono or stereo 16-bit PCM)");
    }
    let rate = size(&fmt[4..8]);
    let stride = 2 * channels;
    let data = data.ok_or(INVALID)?;
    if rate == 0
        || short(12) != stride
        || rate.checked_mul(stride) != Some(size(&fmt[8..12]))
        || data.is_empty()
        || data.len() % stride as usize != 0
    {
        return Err(INVALID);
    }
    Ok((channels, rate, data))
}
