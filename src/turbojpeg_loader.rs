//! Zero-build-dep runtime `libturbojpeg.so.0` fast-path JPEG decoder.
//!
//! Decodes baseline/progressive JPEGs directly into native Cairo little-endian
//! ARgb32 (`TJPF_BGRA`, `[B, G, R, 255]`) with SIMD acceleration and EXIF
//! orientation applied in place, plus fast embedded-EXIF thumbnail extraction
//! and DCT-scaled decoding for filmstrip/album thumbnails.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::os::raw::{c_char, c_int, c_uchar, c_ulong, c_void};
use std::path::Path;
use std::sync::OnceLock;

const TJPF_BGRA: c_int = 8;
const TJFLAG_FASTDCT: c_int = 2048;

#[repr(C)]
#[derive(Copy, Clone, Debug)]
struct TjScalingFactor {
    num: c_int,
    denom: c_int,
}

type TjInitDecompressFn = unsafe extern "C" fn() -> *mut c_void;
type TjDestroyFn = unsafe extern "C" fn(handle: *mut c_void) -> c_int;
type TjDecompressHeader3Fn = unsafe extern "C" fn(
    handle: *mut c_void,
    jpeg_buf: *const c_uchar,
    jpeg_size: c_ulong,
    width: *mut c_int,
    height: *mut c_int,
    jpeg_subsamp: *mut c_int,
    jpeg_colorspace: *mut c_int,
) -> c_int;
type TjDecompress2Fn = unsafe extern "C" fn(
    handle: *mut c_void,
    jpeg_buf: *const c_uchar,
    jpeg_size: c_ulong,
    dst_buf: *mut c_uchar,
    width: c_int,
    pitch: c_int,
    height: c_int,
    pixel_format: c_int,
    flags: c_int,
) -> c_int;
type TjGetScalingFactorsFn =
    unsafe extern "C" fn(num_factors: *mut c_int) -> *const TjScalingFactor;

struct LibTurboJpegApi {
    _handle: *mut c_void,
    init_decompress: TjInitDecompressFn,
    destroy: TjDestroyFn,
    decompress_header3: TjDecompressHeader3Fn,
    decompress2: TjDecompress2Fn,
    get_scaling_factors: Option<TjGetScalingFactorsFn>,
}

unsafe impl Send for LibTurboJpegApi {}
unsafe impl Sync for LibTurboJpegApi {}

static API: OnceLock<Option<LibTurboJpegApi>> = OnceLock::new();

fn api() -> Option<&'static LibTurboJpegApi> {
    API.get_or_init(|| {
        for name in ["libturbojpeg.so.0", "libturbojpeg.so"] {
            let Ok(c_name) = CString::new(name) else {
                continue;
            };
            unsafe {
                let handle = libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY);
                if handle.is_null() {
                    continue;
                }
                let sym = |n: &[u8]| -> *mut c_void { libc::dlsym(handle, n.as_ptr().cast::<c_char>()) };
                let init_s = sym(b"tjInitDecompress\0");
                let dest_s = sym(b"tjDestroy\0");
                let hdr_s = sym(b"tjDecompressHeader3\0");
                let dec_s = sym(b"tjDecompress2\0");
                let scl_s = sym(b"tjGetScalingFactors\0");
                if !init_s.is_null() && !dest_s.is_null() && !hdr_s.is_null() && !dec_s.is_null() {
                    return Some(LibTurboJpegApi {
                        _handle: handle,
                        init_decompress: std::mem::transmute::<*mut c_void, TjInitDecompressFn>(
                            init_s,
                        ),
                        destroy: std::mem::transmute::<*mut c_void, TjDestroyFn>(dest_s),
                        decompress_header3: std::mem::transmute::<
                            *mut c_void,
                            TjDecompressHeader3Fn,
                        >(hdr_s),
                        decompress2: std::mem::transmute::<*mut c_void, TjDecompress2Fn>(dec_s),
                        get_scaling_factors: if scl_s.is_null() {
                            None
                        } else {
                            Some(std::mem::transmute::<*mut c_void, TjGetScalingFactorsFn>(
                                scl_s,
                            ))
                        },
                    });
                }
                libc::dlclose(handle);
            }
        }
        None
    })
    .as_ref()
}

pub fn is_jpeg_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "jpe" | "jfif"
        )
    })
}

fn read_exif_orientation(bytes: &[u8]) -> u16 {
    let mut cur = std::io::Cursor::new(bytes);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut cur) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(1) as u16
}

pub fn apply_orientation_bgra(
    src: Vec<u8>,
    w: u32,
    h: u32,
    orientation: u16,
) -> (Vec<u8>, u32, u32) {
    if orientation <= 1 || orientation > 8 {
        return (src, w, h);
    }
    let sw = w as usize;
    let sh = h as usize;
    let (dw, dh) = match orientation {
        5..=8 => (sh, sw),
        _ => (sw, sh),
    };
    let mut dst = vec![0u8; dw * dh * 4];
    let src_px = src.as_chunks::<4>().0;
    let dst_px = dst.as_chunks_mut::<4>().0;

    match orientation {
        // Flip horizontal
        2 => {
            for y in 0..sh {
                let srow = y * sw;
                let drow = y * dw;
                for x in 0..sw {
                    dst_px[drow + (sw - 1 - x)] = src_px[srow + x];
                }
            }
        }
        // Rotate 180
        3 => {
            let total = sw * sh;
            for i in 0..total {
                dst_px[total - 1 - i] = src_px[i];
            }
        }
        // Flip vertical
        4 => {
            for y in 0..sh {
                let srow = y * sw;
                let drow = (sh - 1 - y) * dw;
                dst_px[drow..drow + sw].copy_from_slice(&src_px[srow..srow + sw]);
            }
        }
        // Transpose
        5 => {
            for y in 0..sh {
                for x in 0..sw {
                    dst_px[x * dw + y] = src_px[y * sw + x];
                }
            }
        }
        // Rotate 90 CW
        6 => {
            for y in 0..sh {
                let dx = sh - 1 - y;
                for x in 0..sw {
                    dst_px[x * dw + dx] = src_px[y * sw + x];
                }
            }
        }
        // Transverse
        7 => {
            for y in 0..sh {
                let dx = sh - 1 - y;
                for x in 0..sw {
                    dst_px[(sw - 1 - x) * dw + dx] = src_px[y * sw + x];
                }
            }
        }
        // Rotate 270 CW
        8 => {
            for y in 0..sh {
                for x in 0..sw {
                    dst_px[(sw - 1 - x) * dw + y] = src_px[y * sw + x];
                }
            }
        }
        _ => return (src, w, h),
    }

    (dst, dw as u32, dh as u32)
}

fn decode_jpeg_bytes_bgra(
    bytes: &[u8],
    target_max_dim: Option<u32>,
) -> Option<(Vec<u8>, u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let tj = api()?;
    let handle = unsafe { (tj.init_decompress)() };
    if handle.is_null() {
        return None;
    }

    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let mut subsamp: c_int = 0;
    let mut cs: c_int = 0;
    let hdr_rc = unsafe {
        (tj.decompress_header3)(
            handle,
            bytes.as_ptr(),
            bytes.len() as c_ulong,
            &mut w,
            &mut h,
            &mut subsamp,
            &mut cs,
        )
    };
    if hdr_rc != 0 || w <= 0 || h <= 0 {
        unsafe { (tj.destroy)(handle) };
        return None;
    }

    let (mut out_w, mut out_h) = (w as u32, h as u32);
    if let Some(max_d) = target_max_dim
        && let Some(get_factors) = tj.get_scaling_factors
    {
        let mut nf: c_int = 0;
        let ptr = unsafe { get_factors(&mut nf) };
        if !ptr.is_null() && nf > 0 {
            let factors = unsafe { std::slice::from_raw_parts(ptr, nf as usize) };
            let mut best = (w as u32, h as u32);
            let mut best_max = (w as u32).max(h as u32);
            for f in factors {
                if f.denom <= 0 || f.num <= 0 || f.num > f.denom {
                    continue;
                }
                let sw = ((w as i64 * f.num as i64 + f.denom as i64 - 1) / f.denom as i64) as u32;
                let sh = ((h as i64 * f.num as i64 + f.denom as i64 - 1) / f.denom as i64) as u32;
                let smax = sw.max(sh);
                if smax >= max_d && smax < best_max {
                    best = (sw, sh);
                    best_max = smax;
                }
            }
            out_w = best.0;
            out_h = best.1;
        }
    }

    let buf_len = (out_w as usize)
        .checked_mul(out_h as usize)?
        .checked_mul(4)?;
    let mut bgra = vec![0u8; buf_len];
    let dec_rc = unsafe {
        (tj.decompress2)(
            handle,
            bytes.as_ptr(),
            bytes.len() as c_ulong,
            bgra.as_mut_ptr(),
            out_w as c_int,
            0,
            out_h as c_int,
            TJPF_BGRA,
            TJFLAG_FASTDCT,
        )
    };
    unsafe { (tj.destroy)(handle) };
    if dec_rc != 0 {
        return None;
    }

    let orientation = read_exif_orientation(bytes);
    Some(apply_orientation_bgra(bgra, out_w, out_h, orientation))
}

/// Decodes a full-resolution JPEG directly to native Cairo BGRA with EXIF orientation.
pub fn decode_jpeg_bgra(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let bytes = fs::read(path).ok()?;
    decode_jpeg_bytes_bgra(&bytes, None)
}

/// Decodes a DCT-scaled JPEG directly to native Cairo BGRA (keeping max dimension >= `max_dim`).
pub fn decode_jpeg_scaled_bgra(path: &Path, max_dim: u32) -> Option<(Vec<u8>, u32, u32)> {
    let bytes = fs::read(path).ok()?;
    decode_jpeg_bytes_bgra(&bytes, Some(max_dim))
}

/// Extracts and decodes an embedded EXIF JPEG thumbnail in < 1 ms (if present & >= 120px).
/// Avoids reading or decoding a 45 MP main image just to populate a 240px filmstrip card.
pub fn extract_embedded_thumbnail_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let file = File::open(path).ok()?;
    let mut header = vec![0u8; 256 * 1024];
    let n = BufReader::new(file).read(&mut header).ok()?;
    header.truncate(n);
    if header.len() < 4 || header[0] != 0xFF || header[1] != 0xD8 {
        return None;
    }
    let orientation = read_exif_orientation(&header);

    // Search for embedded JPEG SOI..EOI inside APP1/EXIF segment.
    let mut best_slice: Option<&[u8]> = None;
    let mut pos = 2usize;
    while pos + 4 < header.len() {
        let Some(rel_soi) = header[pos..]
            .windows(3)
            .position(|w| w == [0xFF, 0xD8, 0xFF])
        else {
            break;
        };
        let soi = pos + rel_soi;
        if let Some(rel_eoi) = header[soi + 3..].windows(2).position(|w| w == [0xFF, 0xD9]) {
            let eoi = soi + 3 + rel_eoi + 2;
            let len = eoi - soi;
            if len >= 2048 && best_slice.is_none_or(|b| len > b.len()) {
                best_slice = Some(&header[soi..eoi]);
            }
            pos = eoi;
        } else {
            break;
        }
    }

    let thumb_bytes = best_slice?;
    let (bgra, w, h) = decode_jpeg_bytes_bgra(thumb_bytes, None)?;
    if w.max(h) < 120 {
        return None;
    }
    let (bgra, w, h) = apply_orientation_bgra(bgra, w, h, orientation);
    // Convert BGRA -> RGBA (tiny buffer: ~160x107..320x213, <0.05 ms).
    let mut rgba = bgra;
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some((rgba, w, h))
}
