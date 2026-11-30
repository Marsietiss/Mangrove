//! A small PNG writer (8-bit RGBA, one IDAT, deflate with fixed Huffman codes
//! and greedy LZ77). build.rs uses it for the 256-px frame of the exe's icon;
//! the repository allows no image files, so the icon is made at build time.
//! Pure.

/// PNG file from straight-alpha RGBA rows, top to bottom.
pub fn rgba(width: u32, height: u32, px: &[u8]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let stride = w * 4;
    // Each row with the filter that leaves the smallest sum of bytes (as signed).
    let mut raw = Vec::with_capacity((stride + 1) * h);
    let mut prev = vec![0u8; stride];
    let mut cand = vec![0u8; stride];
    for y in 0..h {
        let row = &px[y * stride..(y + 1) * stride];
        let mut best = (u64::MAX, 0u8, Vec::new());
        for f in 0..5u8 {
            for i in 0..stride {
                let a = if i >= 4 { row[i - 4] } else { 0 };
                let b = prev[i];
                let c = if i >= 4 { prev[i - 4] } else { 0 };
                let p = match f {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((a as u16 + b as u16) / 2) as u8,
                    _ => paeth(a, b, c),
                };
                cand[i] = row[i].wrapping_sub(p);
            }
            let score: u64 = cand.iter().map(|&v| (v as i8).unsigned_abs() as u64).sum();
            if score < best.0 {
                best = (score, f, cand.clone());
            }
        }
        raw.push(best.1);
        raw.extend_from_slice(&best.2);
        prev.copy_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    z.extend(deflate(&raw));
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    /// `n` bits of `v`, least significant first.
    fn put(&mut self, v: u32, n: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += n;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// A Huffman code: most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let rev = code.reverse_bits() >> (32 - len);
        self.put(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

const LEN_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

fn lit(b: &mut Bits, sym: u32) {
    match sym {
        0..=143 => b.code(0x30 + sym, 8),
        144..=255 => b.code(0x190 + sym - 144, 9),
        256..=279 => b.code(sym - 256, 7),
        _ => b.code(0xC0 + sym - 280, 8),
    }
}

/// One final block with the fixed codes; matches from a 3-byte hash chain.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    const WIN: usize = 32768;
    const HBITS: u32 = 15;
    let hash = |i: usize| -> usize {
        let v = (data[i] as u32) | (data[i + 1] as u32) << 8 | (data[i + 2] as u32) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HBITS)) as usize
    };
    let mut head = vec![usize::MAX; 1 << HBITS];
    let mut prev = vec![usize::MAX; WIN];
    let mut b = Bits { out: Vec::new(), acc: 0, n: 0 };
    b.put(1, 1); // BFINAL
    b.put(1, 2); // BTYPE = fixed
    let insert = |head: &mut Vec<usize>, prev: &mut Vec<usize>, i: usize| {
        if i + 2 < data.len() {
            let h = hash(i);
            prev[i % WIN] = head[h];
            head[h] = i;
        }
    };
    let mut i = 0;
    while i < data.len() {
        let mut best = (0usize, 0usize);
        if i + 2 < data.len() {
            let mut cand = head[hash(i)];
            let mut chain = 0;
            let max = (data.len() - i).min(258);
            while cand != usize::MAX && i - cand <= WIN && chain < 96 {
                let mut l = 0;
                while l < max && data[cand + l] == data[i + l] {
                    l += 1;
                }
                if l > best.0 {
                    best = (l, i - cand);
                    if l == max {
                        break;
                    }
                }
                let next = prev[cand % WIN];
                if next == usize::MAX || next >= cand {
                    break;
                }
                cand = next;
                chain += 1;
            }
        }
        if best.0 >= 3 {
            let (len, dist) = best;
            let li = LEN_BASE.iter().rposition(|&x| x as usize <= len).unwrap_or(0);
            lit(&mut b, 257 + li as u32);
            b.put((len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
            let di = DIST_BASE.iter().rposition(|&x| x as usize <= dist).unwrap_or(0);
            b.code(di as u32, 5);
            b.put((dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
            for j in i..i + len {
                insert(&mut head, &mut prev, j);
            }
            i += len;
        } else {
            lit(&mut b, data[i] as u32);
            insert(&mut head, &mut prev, i);
            i += 1;
        }
    }
    lit(&mut b, 256);
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inflate for fixed-code blocks only (what `deflate` writes), to check it.
    fn inflate_fixed(src: &[u8]) -> Vec<u8> {
        let mut pos = 0usize; // bit position
        let bit = |pos: &mut usize| -> u32 {
            let v = (src[*pos / 8] >> (*pos % 8)) & 1;
            *pos += 1;
            v as u32
        };
        let bits = |pos: &mut usize, n: u32| -> u32 {
            let mut v = 0;
            for i in 0..n {
                v |= bit(pos) << i;
            }
            v
        };
        let mut out = Vec::new();
        loop {
            let last = bits(&mut pos, 1);
            assert_eq!(bits(&mut pos, 2), 1, "fixed block");
            loop {
                // Read a fixed literal/length code MSB first.
                let mut code = 0u32;
                let mut len = 0;
                let sym = loop {
                    code = (code << 1) | bit(&mut pos);
                    len += 1;
                    match len {
                        7 if code <= 0x17 => break code + 256,
                        8 if (0x30..=0xBF).contains(&code) => break code - 0x30,
                        8 if (0xC0..=0xC7).contains(&code) => break code - 0xC0 + 280,
                        9 => break code - 0x190 + 144,
                        _ => {}
                    }
                };
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let li = (sym - 257) as usize;
                    let l = LEN_BASE[li] as usize + bits(&mut pos, LEN_EXTRA[li] as u32) as usize;
                    let mut d = 0u32;
                    for _ in 0..5 {
                        d = (d << 1) | bit(&mut pos);
                    }
                    let di = d as usize;
                    let dist = DIST_BASE[di] as usize + bits(&mut pos, DIST_EXTRA[di] as u32) as usize;
                    for _ in 0..l {
                        out.push(out[out.len() - dist]);
                    }
                }
            }
            if last == 1 {
                return out;
            }
        }
    }

    #[test]
    fn checksums_known_values() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn deflate_round_trips_and_compresses_runs() {
        let mut data = Vec::new();
        for i in 0..20000u32 {
            data.push(if i % 700 < 500 { 0 } else { (i * 7 % 251) as u8 });
        }
        data.extend_from_slice(b"abcabcabcabcabcabc mangrove mangrove mangrove");
        let z = deflate(&data);
        assert_eq!(inflate_fixed(&z), data);
        assert!(z.len() < data.len() / 3, "{} of {}", z.len(), data.len());
        assert_eq!(inflate_fixed(&deflate(&[])), Vec::<u8>::new());
        assert_eq!(inflate_fixed(&deflate(b"ab")), b"ab");
    }

    #[test]
    fn png_layout_and_data() {
        let (w, h) = (5u32, 3u32);
        let px: Vec<u8> = (0..w * h * 4).map(|i| (i * 13 % 256) as u8).collect();
        let f = rgba(w, h, &px);
        assert_eq!(&f[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&f[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(f[16..20].try_into().unwrap()), 5);
        assert_eq!(&f[24..29], &[8, 6, 0, 0, 0]);
        assert_eq!(&f[f.len() - 8..f.len() - 4], b"IEND");
        // IDAT: zlib header, then the filtered rows; undo the filters and compare.
        let n = u32::from_be_bytes(f[33..37].try_into().unwrap()) as usize;
        assert_eq!(&f[37..41], b"IDAT");
        let z = &f[41..41 + n];
        assert_eq!(&z[..2], &[0x78, 0x01]);
        let raw = inflate_fixed(&z[2..z.len() - 4]);
        assert_eq!(u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap()), adler32(&raw));
        let stride = (w * 4) as usize;
        let mut prev = vec![0u8; stride];
        let mut back = Vec::new();
        for y in 0..h as usize {
            let ft = raw[y * (stride + 1)];
            let row = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
            let mut cur = vec![0u8; stride];
            for i in 0..stride {
                let a = if i >= 4 { cur[i - 4] } else { 0 };
                let b = prev[i];
                let c = if i >= 4 { prev[i - 4] } else { 0 };
                let p = match ft {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((a as u16 + b as u16) / 2) as u8,
                    _ => paeth(a, b, c),
                };
                cur[i] = row[i].wrapping_add(p);
            }
            back.extend_from_slice(&cur);
            prev = cur;
        }
        assert_eq!(back, px);
    }
}
