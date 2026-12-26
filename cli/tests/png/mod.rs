//! Reads the images that programs write.

/// The colors of an 8-bit PNG without interlacing, three bytes per pixel.
pub fn pixels(png: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
    let (width, height, depth, kind) = (number(16), number(20), png[24], png[25]);
    assert_eq!(depth, 8);
    let size = match kind {
        2 => 3,
        6 => 4,
        _ => panic!("unexpected color type {kind}"),
    };
    let mut data = Vec::new();
    let mut at = 8;
    while at < png.len() {
        let length = number(at);
        if &png[at + 4..at + 8] == b"IDAT" {
            data.extend(&png[at + 8..at + 8 + length]);
        }
        at += length + 12;
    }
    let rows = inflate(&data[2..]);
    let stride = width * size;
    let mut out = vec![0u8; stride * height];
    for y in 0..height {
        let filter = rows[y * (stride + 1)];
        for x in 0..stride {
            let get = |ok: bool, back: usize| {
                if ok {
                    i32::from(out[y * stride + x - back])
                } else {
                    0
                }
            };
            let left = get(x >= size, size);
            let up = get(y > 0, stride);
            let corner = get(x >= size && y > 0, stride + size);
            let guess = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => (left + up) / 2,
                _ => {
                    let p = left + up - corner;
                    let (a, b, c) = ((p - left).abs(), (p - up).abs(), (p - corner).abs());
                    if a <= b && a <= c {
                        left
                    } else if b <= c {
                        up
                    } else {
                        corner
                    }
                }
            };
            out[y * stride + x] = rows[y * (stride + 1) + 1 + x].wrapping_add(guess as u8);
        }
    }
    out.chunks(size).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// Decompress a DEFLATE stream.
fn inflate(data: &[u8]) -> Vec<u8> {
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, count: u32) -> usize {
            (0..count).fold(0, |value, i| {
                let bit = self.0[self.1 / 8] >> (self.1 % 8) & 1;
                self.1 += 1;
                value | usize::from(bit) << i
            })
        }
    }
    struct Code([usize; 16], Vec<usize>);
    impl Code {
        fn new(lengths: &[usize]) -> Self {
            let mut counts = [0; 16];
            lengths.iter().for_each(|&l| counts[l] += 1);
            counts[0] = 0;
            let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
            symbols.sort_by_key(|&s| (lengths[s], s));
            Self(counts, symbols)
        }
        fn read(&self, bits: &mut Bits<'_>) -> usize {
            let (mut code, mut first, mut index) = (0, 0, 0);
            for &count in &self.0[1..] {
                code |= bits.take(1);
                if code < first + count {
                    return self.1[index + code - first];
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            panic!("bad code");
        }
    }
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut bits = Bits(data, 0);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1) == 1;
        let (literals, distances) = match bits.take(2) {
            0 => {
                let start = bits.1.div_ceil(8);
                let length = usize::from(u16::from_le_bytes([data[start], data[start + 1]]));
                out.extend(&data[start + 4..start + 4 + length]);
                bits.1 = (start + 4 + length) * 8;
                if last {
                    return out;
                }
                continue;
            }
            1 => {
                let mut lengths = vec![8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                (Code::new(&lengths), Code::new(&[5; 30]))
            }
            _ => {
                let (literals, distances) = (bits.take(5) + 257, bits.take(5) + 1);
                let mut lengths = vec![0; 19];
                for &slot in &ORDER[..bits.take(4) + 4] {
                    lengths[slot] = bits.take(3);
                }
                let code = Code::new(&lengths);
                let mut lengths = Vec::new();
                while lengths.len() < literals + distances {
                    match code.read(&mut bits) {
                        16 => {
                            let value = *lengths.last().unwrap();
                            lengths.extend(vec![value; bits.take(2) + 3]);
                        }
                        17 => lengths.extend(vec![0; bits.take(3) + 3]),
                        18 => lengths.extend(vec![0; bits.take(7) + 11]),
                        length => lengths.push(length),
                    }
                }
                (
                    Code::new(&lengths[..literals]),
                    Code::new(&lengths[literals..]),
                )
            }
        };
        loop {
            let symbol = literals.read(&mut bits);
            match symbol {
                0..256 => out.push(symbol as u8),
                256 => break,
                _ => {
                    let length = match symbol - 257 {
                        n @ 0..8 => n + 3,
                        28 => 258,
                        n => {
                            let extra = n / 4 - 1;
                            ((4 + n % 4) << extra) + 3 + bits.take(extra as u32)
                        }
                    };
                    let distance = match distances.read(&mut bits) {
                        n @ 0..4 => n + 1,
                        n => {
                            let extra = n / 2 - 1;
                            ((2 + n % 2) << extra) + 1 + bits.take(extra as u32)
                        }
                    };
                    for _ in 0..length {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
        }
        if last {
            return out;
        }
    }
}
