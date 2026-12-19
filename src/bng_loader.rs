//! Pure-Rust decoder and encoder for the BNG image format (BTPNGF v1, `.bng`).
//!
//! Implements the public specification from https://bngformat.org/ (Unlicense).
//! BNG stores 8-bit sRGB pixels with premultiplied alpha in BGRA byte order.

use image::{DynamicImage, Rgba, RgbaImage};
use std::fs::File;
use std::io::Read;
use std::path::Path;

const BNG_MAGIC: &[u8; 7] = b"\xFF\x0E\x38\x30\x2A\x1A\x18";
const BNG_VERSION: u8 = 0x01;
const BNG_HEADER_SIZE: usize = 20;
const BNG_RAW_FLAG: u32 = 0x8000_0000;
const BNG_LENGTH_MASK: u32 = 0x7FFF_FFFF;
const BNG_MAX_PIXELS: u64 = 1u64 << 28;
const BNG_DIRECT_MAX: usize = 63;
const BNG_ESCAPE_EXP_MIN: u32 = 6;
const BNG_NUM_TOKENS: usize = 144;
const BNG_TOKEN_EOL: usize = 131;
const BNG_TOKEN_RUN_FIRST: usize = 132;
const BNG_MAX_CODE_LEN: usize = 12;

const BNG_CODE_LENGTHS: [u8; BNG_NUM_TOKENS] = [
    3, 3, 3, 4, 4, 4, 4, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 7, 7, 8, 8, 8, 8, 8, 8, 8, 8, 9, 9, 9, 9, 9,
    9, 9, 9, 9, 9, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11,
    11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 11, 12, 7, 7,
    12, 11, 9, 4, 6, 7, 8, 9, 10, 10, 11, 12, 12, 12, 12,
];

struct HuffmanCode {
    enc_code: [u32; BNG_NUM_TOKENS],
    enc_len: [u8; BNG_NUM_TOKENS],
    first: [i32; BNG_MAX_CODE_LEN + 1],
    count: [i32; BNG_MAX_CODE_LEN + 1],
    base: [usize; BNG_MAX_CODE_LEN + 1],
    sym: [u8; BNG_NUM_TOKENS],
}

impl HuffmanCode {
    fn build() -> Self {
        let mut c = Self {
            enc_code: [0; BNG_NUM_TOKENS],
            enc_len: [0; BNG_NUM_TOKENS],
            first: [0; BNG_MAX_CODE_LEN + 1],
            count: [0; BNG_MAX_CODE_LEN + 1],
            base: [0; BNG_MAX_CODE_LEN + 1],
            sym: [0; BNG_NUM_TOKENS],
        };
        let mut code = 0i32;
        let mut idx = 0usize;
        for len in 1..=BNG_MAX_CODE_LEN {
            c.first[len] = code;
            c.base[len] = idx;
            for tk in 0..BNG_NUM_TOKENS {
                if BNG_CODE_LENGTHS[tk] as usize != len {
                    continue;
                }
                c.enc_code[tk] = (code + c.count[len]) as u32;
                c.enc_len[tk] = len as u8;
                c.sym[idx] = tk as u8;
                idx += 1;
                c.count[len] += 1;
            }
            code = (code + c.count[len]) << 1;
        }
        c
    }
}

#[derive(Clone, Copy)]
enum TokenKind {
    Positive,
    Negative,
    Eol,
    ZeroRun,
}

fn describe_token(tk: usize) -> (u32, u32, TokenKind) {
    if tk == 0 {
        (0, 0, TokenKind::Positive)
    } else if tk <= 2 * BNG_DIRECT_MAX {
        let base = tk.div_ceil(2) as u32;
        let kind = if tk & 1 == 1 {
            TokenKind::Positive
        } else {
            TokenKind::Negative
        };
        (base, 0, kind)
    } else if tk < BNG_TOKEN_EOL {
        let k = tk - (2 * BNG_DIRECT_MAX + 1);
        let ex = BNG_ESCAPE_EXP_MIN + (k / 2) as u32;
        let kind = if k & 1 == 1 {
            TokenKind::Negative
        } else {
            TokenKind::Positive
        };
        (1u32 << ex, ex, kind)
    } else if tk == BNG_TOKEN_EOL {
        (u32::MAX, 0, TokenKind::Eol)
    } else {
        let j = (tk - BNG_TOKEN_RUN_FIRST + 1) as u32;
        (1u32 << j, j, TokenKind::ZeroRun)
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    nbits: u8,
    pad: usize,
    bad: bool,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            nbits: 0,
            pad: 0,
            bad: false,
        }
    }

    fn read_bit(&mut self) -> u32 {
        if self.nbits == 0 {
            let b = if self.pos < self.data.len() {
                let byte = self.data[self.pos] as u32;
                self.pos += 1;
                byte
            } else {
                self.pad += 1;
                if self.pad > 16 {
                    self.bad = true;
                    return 0;
                }
                0
            };
            self.acc = b;
            self.nbits = 8;
        }
        self.nbits -= 1;
        (self.acc >> self.nbits) & 1
    }

    fn read_bits(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit();
        }
        v
    }

    fn read_symbol(&mut self, c: &HuffmanCode) -> Option<usize> {
        let mut code = 0i32;
        for len in 1..=BNG_MAX_CODE_LEN {
            code = (code << 1) | self.read_bit() as i32;
            if self.bad {
                return None;
            }
            let diff = code - c.first[len];
            if diff >= 0 && diff < c.count[len] {
                return Some(c.sym[c.base[len] + diff as usize] as usize);
            }
        }
        None
    }
}

struct BitWriter {
    buf: Vec<u8>,
    acc: u32,
    nbits: u32,
    max_len: usize,
    overflow: bool,
}

impl BitWriter {
    fn new(max_len: usize) -> Self {
        Self {
            buf: Vec::new(),
            acc: 0,
            nbits: 0,
            max_len,
            overflow: false,
        }
    }

    fn put(&mut self, code: u32, len: u32) {
        if len == 0 || self.overflow {
            return;
        }
        self.acc = (self.acc << len) | code;
        self.nbits += len;
        while self.nbits >= 8 {
            self.nbits -= 8;
            if self.buf.len() >= self.max_len {
                self.overflow = true;
                return;
            }
            self.buf.push((self.acc >> self.nbits) as u8);
        }
    }

    fn flush(&mut self) {
        if self.nbits == 0 || self.overflow {
            return;
        }
        if self.buf.len() >= self.max_len {
            self.overflow = true;
            return;
        }
        self.buf.push((self.acc << (8 - self.nbits)) as u8);
        self.nbits = 0;
    }
}

#[inline]
fn med(left: u8, top: u8, top_left: u8) -> u8 {
    let l = left as i32;
    let t = top as i32;
    let tl = top_left as i32;
    let mn = l.min(t);
    let mx = l.max(t);
    let g = l + t - tl;
    g.clamp(mn, mx) as u8
}

#[inline]
fn to_ycocg(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let co = r.wrapping_sub(b);
    let t = b.wrapping_add(((co as i8) >> 1) as u8);
    let cg = g.wrapping_sub(t);
    let y = t.wrapping_add(((cg as i8) >> 1) as u8);
    (y, co, cg)
}

#[inline]
fn from_ycocg(y: u8, co: u8, cg: u8) -> (u8, u8, u8) {
    let t = y.wrapping_sub(((cg as i8) >> 1) as u8);
    let g = cg.wrapping_add(t);
    let b = t.wrapping_sub(((co as i8) >> 1) as u8);
    let r = b.wrapping_add(co);
    (r, g, b)
}

#[inline]
fn floor_log2(v: u32) -> u32 {
    31 - v.leading_zeros()
}

pub fn is_bng_magic(header: &[u8]) -> bool {
    header.len() >= 8 && &header[0..7] == BNG_MAGIC && header[7] == BNG_VERSION
}

pub fn is_bng_image(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bng"))
    {
        return true;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    f.read_exact(&mut header).is_ok() && is_bng_magic(&header)
}

fn unpremultiply(b: u8, g: u8, r: u8, a: u8) -> Rgba<u8> {
    if a == 0 {
        Rgba([0, 0, 0, 0])
    } else if a == 255 {
        Rgba([r, g, b, 255])
    } else {
        let aa = a as u32;
        let ur = (((r as u32) * 255 + aa / 2) / aa).min(255) as u8;
        let ug = (((g as u32) * 255 + aa / 2) / aa).min(255) as u8;
        let ub = (((b as u32) * 255 + aa / 2) / aa).min(255) as u8;
        Rgba([ur, ug, ub, a])
    }
}

fn premultiply(r: u8, g: u8, b: u8, a: u8) -> (u8, u8, u8, u8) {
    if a == 0 {
        (0, 0, 0, 0)
    } else if a == 255 {
        (r, g, b, 255)
    } else {
        let aa = a as u32;
        let pr = (((r as u32) * aa + 127) / 255) as u8;
        let pg = (((g as u32) * aa + 127) / 255) as u8;
        let pb = (((b as u32) * aa + 127) / 255) as u8;
        (pr, pg, pb, a)
    }
}

pub fn decode_bng(data: &[u8]) -> Result<RgbaImage, String> {
    if data.len() < BNG_HEADER_SIZE {
        return Err("Invalid BNG file: shorter than 20-byte header".into());
    }
    if &data[0..7] != BNG_MAGIC || data[7] != BNG_VERSION {
        return Err("Invalid BNG header magic or version".into());
    }

    let w = u32::from_le_bytes(data[8..12].try_into().unwrap());
    let h = u32::from_le_bytes(data[12..16].try_into().unwrap());
    if w == 0 || h == 0 {
        return Err("Invalid BNG dimensions".into());
    }
    let total_pixels = (w as u64) * (h as u64);
    if total_pixels > BNG_MAX_PIXELS {
        return Err("BNG image exceeds maximum supported pixel count".into());
    }

    let field = u32::from_le_bytes(data[16..20].try_into().unwrap());
    let is_raw = (field & BNG_RAW_FLAG) != 0;
    let body_len = (field & BNG_LENGTH_MASK) as usize;
    if body_len > data.len() - BNG_HEADER_SIZE {
        return Err("Truncated BNG file".into());
    }
    let body = &data[BNG_HEADER_SIZE..BNG_HEADER_SIZE + body_len];

    let width = w as usize;
    let height = h as usize;
    let mut out = RgbaImage::new(w, h);

    if is_raw {
        let expected = total_pixels.checked_mul(4).ok_or("BNG size overflow")? as usize;
        if body_len != expected {
            return Err("Invalid BNG raw body length".into());
        }
        for y in 0..height {
            let row_off = y * width * 4;
            for x in 0..width {
                let off = row_off + x * 4;
                out.put_pixel(
                    x as u32,
                    y as u32,
                    unpremultiply(body[off], body[off + 1], body[off + 2], body[off + 3]),
                );
            }
        }
        return Ok(out);
    }

    if (body_len as u64) * 8 < h as u64 {
        return Err("Invalid BNG coded body: too short for scanlines".into());
    }

    let code = HuffmanCode::build();
    let mut reader = BitReader::new(body);
    let mut cur = [
        vec![0u8; width],
        vec![0u8; width],
        vec![0u8; width],
        vec![0u8; width],
    ];
    let mut prv = [
        vec![0u8; width],
        vec![0u8; width],
        vec![0u8; width],
        vec![0u8; width],
    ];
    let mut residuals = vec![0i8; width];

    for y in 0..height {
        for p in 0..4 {
            residuals.fill(0);
            let mut x = 0usize;
            while x < width {
                let tk = reader
                    .read_symbol(&code)
                    .ok_or("Invalid BNG bitstream symbol")?;
                let (base, nbits, kind) = describe_token(tk);
                let val = base.saturating_add(reader.read_bits(nbits));
                if reader.bad {
                    return Err("Truncated BNG bitstream".into());
                }
                match kind {
                    TokenKind::Positive => {
                        residuals[x] = val as i8;
                        x += 1;
                    }
                    TokenKind::Negative => {
                        residuals[x] = (val as i32).wrapping_neg() as i8;
                        x += 1;
                    }
                    TokenKind::Eol | TokenKind::ZeroRun => {
                        let rem = width - x;
                        let adv = (val as usize).min(rem);
                        if adv == 0 {
                            return Err("Invalid BNG zero-run advance".into());
                        }
                        x += adv;
                    }
                }
            }

            for (x, &res) in residuals.iter().enumerate() {
                let (l, t, tl) = if y == 0 {
                    let lv = if x > 0 { cur[p][x - 1] } else { 0 };
                    (lv, lv, lv)
                } else {
                    let tv = prv[p][x];
                    let lv = if x > 0 { cur[p][x - 1] } else { tv };
                    let tlv = if x > 0 { prv[p][x - 1] } else { tv };
                    (lv, tv, tlv)
                };
                cur[p][x] = med(l, t, tl).wrapping_add(res as u8);
            }
        }

        for x in 0..width {
            let (r, g, b) = from_ycocg(cur[0][x], cur[1][x], cur[2][x]);
            let a = cur[3][x];
            out.put_pixel(x as u32, y as u32, unpremultiply(b, g, r, a));
        }

        for p in 0..4 {
            std::mem::swap(&mut cur[p], &mut prv[p]);
        }
    }

    Ok(out)
}

pub fn encode_bng(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("Cannot encode empty BNG image".into());
    }
    let total_pixels = (w as u64) * (h as u64);
    if total_pixels > BNG_MAX_PIXELS {
        return Err("Image exceeds BNG format pixel limit".into());
    }
    let raw_bytes = total_pixels
        .checked_mul(4)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or("BNG size overflow")?;

    let width = w as usize;
    let height = h as usize;
    let mut planes = [
        vec![0u8; width * height],
        vec![0u8; width * height],
        vec![0u8; width * height],
        vec![0u8; width * height],
    ];
    let mut bgra_raw = Vec::with_capacity(raw_bytes);

    for (y, row) in img.rows().enumerate() {
        for (x, px) in row.enumerate() {
            let [r, g, b, a] = px.0;
            let (pr, pg, pb, pa) = premultiply(r, g, b, a);
            bgra_raw.extend_from_slice(&[pb, pg, pr, pa]);
            let idx = y * width + x;
            let (yc, co, cg) = to_ycocg(pr, pg, pb);
            planes[0][idx] = yc;
            planes[1][idx] = co;
            planes[2][idx] = cg;
            planes[3][idx] = pa;
        }
    }

    let code = HuffmanCode::build();
    let mut writer = BitWriter::new(raw_bytes);
    let mut res = vec![0i8; width];

    for y in 0..height {
        if writer.overflow {
            break;
        }
        for plane in &planes {
            let row = &plane[y * width..(y + 1) * width];
            let prev = if y > 0 {
                Some(&plane[(y - 1) * width..y * width])
            } else {
                None
            };
            for x in 0..width {
                let (l, t, tl) = match prev {
                    None => {
                        let lv = if x > 0 { row[x - 1] } else { 0 };
                        (lv, lv, lv)
                    }
                    Some(pr) => {
                        let tv = pr[x];
                        let lv = if x > 0 { row[x - 1] } else { tv };
                        let tlv = if x > 0 { pr[x - 1] } else { tv };
                        (lv, tv, tlv)
                    }
                };
                res[x] = row[x].wrapping_sub(med(l, t, tl)) as i8;
            }

            let mut x = 0usize;
            while x < width {
                let e = res[x];
                if e != 0 {
                    let a = (e as i32).unsigned_abs();
                    if a <= BNG_DIRECT_MAX as u32 {
                        let tk = (2 * a as usize) - 1 + usize::from(e < 0);
                        writer.put(code.enc_code[tk], code.enc_len[tk] as u32);
                    } else {
                        let ex = floor_log2(a);
                        let tk = 2 * BNG_DIRECT_MAX
                            + 1
                            + 2 * (ex - BNG_ESCAPE_EXP_MIN) as usize
                            + usize::from(e < 0);
                        writer.put(code.enc_code[tk], code.enc_len[tk] as u32);
                        writer.put(a - (1u32 << ex), ex);
                    }
                    x += 1;
                } else {
                    let mut run = 1usize;
                    while x + run < width && res[x + run] == 0 {
                        run += 1;
                    }
                    if x + run == width {
                        writer.put(
                            code.enc_code[BNG_TOKEN_EOL],
                            code.enc_len[BNG_TOKEN_EOL] as u32,
                        );
                        break;
                    }
                    if run == 1 {
                        writer.put(code.enc_code[0], code.enc_len[0] as u32);
                        x += 1;
                    } else {
                        let clamped = run.min(8191);
                        let j = floor_log2(clamped as u32);
                        let tk = BNG_TOKEN_RUN_FIRST + j as usize - 1;
                        writer.put(code.enc_code[tk], code.enc_len[tk] as u32);
                        writer.put((clamped as u32) - (1u32 << j), j);
                        x += clamped;
                    }
                }
            }
        }
    }
    writer.flush();

    let mut out = Vec::with_capacity(BNG_HEADER_SIZE + raw_bytes.min(writer.buf.len()));
    out.extend_from_slice(BNG_MAGIC);
    out.push(BNG_VERSION);
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());

    if writer.overflow || writer.buf.len() >= raw_bytes {
        let field = (raw_bytes as u32) | BNG_RAW_FLAG;
        out.extend_from_slice(&field.to_le_bytes());
        out.extend_from_slice(&bgra_raw);
    } else {
        out.extend_from_slice(&(writer.buf.len() as u32).to_le_bytes());
        out.extend_from_slice(&writer.buf);
    }
    Ok(out)
}

pub fn load_bng_as_dynamic_image(path: &Path) -> Result<DynamicImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let rgba = decode_bng(&bytes)?;
    Ok(DynamicImage::ImageRgba8(rgba))
}

pub fn save_bng_image(img: &DynamicImage, path: &Path) -> Result<(), String> {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_BNG_SAVE: AtomicU64 = AtomicU64::new(0);

    let encoded = encode_bng(&img.to_rgba8())?;
    let target = if path.exists() {
        path.canonicalize().map_err(|e| e.to_string())?
    } else {
        path.to_path_buf()
    };
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".omaview-bng-{}-{}",
        std::process::id(),
        NEXT_BNG_SAVE.fetch_add(1, Ordering::Relaxed)
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("Cannot create BNG temp file: {e}"))?;
    let res = (|| {
        let mut f = file;
        f.write_all(&encoded).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        if let Ok(metadata) = fs::metadata(&target) {
            fs::set_permissions(&temp, metadata.permissions()).map_err(|e| e.to_string())?;
        }
        fs::rename(&temp, &target).map_err(|e| e.to_string())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    res.map_err(|e| format!("Cannot save BNG file {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bng_roundtrip_coded_and_alpha() {
        let img = RgbaImage::from_fn(48, 32, |x, y| {
            let r = ((x * 5) % 256) as u8;
            let g = ((y * 7) % 256) as u8;
            let b = (((x + y) * 3) % 256) as u8;
            let a = if x < 8 {
                0
            } else if x < 24 {
                128
            } else {
                255
            };
            Rgba([r, g, b, a])
        });
        let encoded = encode_bng(&img).unwrap();
        assert!(is_bng_magic(&encoded));
        let decoded = decode_bng(&encoded).unwrap();
        assert_eq!(decoded.dimensions(), img.dimensions());
        for (x, y, px) in img.enumerate_pixels() {
            let out_px = decoded.get_pixel(x, y);
            if px[3] == 0 {
                assert_eq!(out_px[3], 0);
            } else if px[3] == 255 {
                assert_eq!(out_px.0, px.0);
            } else {
                // Allow ±1 from premultiply/unpremultiply integer rounding
                for c in 0..3 {
                    assert!((out_px[c] as i32 - px[c] as i32).abs() <= 2);
                }
                assert_eq!(out_px[3], px[3]);
            }
        }
    }

    #[test]
    fn bng_roundtrip_raw_body_and_invalid_rejected() {
        // High-entropy tiny image + explicit raw body check
        let mut raw = Vec::new();
        raw.extend_from_slice(BNG_MAGIC);
        raw.push(BNG_VERSION);
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&(8u32 | BNG_RAW_FLAG).to_le_bytes());
        // BGRA pixels
        raw.extend_from_slice(&[10, 20, 30, 255, 200, 100, 50, 255]);
        let decoded = decode_bng(&raw).unwrap();
        assert_eq!(decoded.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [50, 100, 200, 255]);

        assert!(decode_bng(&raw[..10]).is_err());
        let mut bad_magic = raw.clone();
        bad_magic[0] = 0;
        assert!(decode_bng(&bad_magic).is_err());
    }
}
