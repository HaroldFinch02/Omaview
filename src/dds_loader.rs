//! DirectDraw Surface (`.dds`) header parser and multi-surface extractor.
//!
//! Supports DX9 and DX10 headers including texture arrays, cube maps, cube map
//! arrays, and mipmap chains. Uncompressed RGB/RGBA/BGRA/float formats are
//! decoded natively (preserving HDR float precision for `R16G16B16A16_FLOAT` and
//! `R32G32B32A32_FLOAT`); compressed formats (BC1–BC7) synthesize a single-surface
//! DDS buffer and decode via the `image` crate or `ffmpeg` fallback.

use crate::image_loader::HdrBuffer;
use image::{DynamicImage, Rgba, RgbaImage};
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Stdio};

const DDS_MAGIC: &[u8; 4] = b"DDS ";
const DDS_HEADER_SIZE: usize = 124;
const DDS_DX10_HEADER_SIZE: usize = 20;

const DDSD_MIPMAPCOUNT: u32 = 0x2_0000;
const DDPF_ALPHAPIXELS: u32 = 0x1;
const DDPF_FOURCC: u32 = 0x4;
const DDPF_RGB: u32 = 0x40;
const DDPF_LUMINANCE: u32 = 0x2_0000;

const DDSCAPS2_CUBEMAP: u32 = 0x200;
const DDSCAPS2_CUBEMAP_ALLFACES: u32 = 0xFC00;
const DDS_RESOURCE_MISC_TEXTURECUBE: u32 = 0x4;

pub const CUBE_FACE_LABELS: [&str; 6] = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];

#[derive(Debug, Clone)]
pub struct DdsInfo {
    pub width: u32,
    pub height: u32,
    pub mip_count: u32,
    pub array_size: u32,
    pub is_cubemap: bool,
    pub faces_per_item: u32,
    pub format_name: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub is_hdr: bool,
    dxgi_format: u32,
    fourcc: [u8; 4],
    pf_flags: u32,
    rgb_bit_count: u32,
    r_mask: u32,
    g_mask: u32,
    b_mask: u32,
    a_mask: u32,
    data_offset: usize,
}

impl DdsInfo {
    pub fn has_subresources(&self) -> bool {
        self.mip_count > 1 || self.array_size > 1 || self.is_cubemap
    }

    pub fn mip_dimensions(&self, mip: u32) -> (u32, u32) {
        let m = mip.min(self.mip_count.saturating_sub(1));
        ((self.width >> m).max(1), (self.height >> m).max(1))
    }

    fn surface_bytes(&self, w: u32, h: u32) -> Option<usize> {
        let (block_bytes, is_block) = match self.effective_format() {
            DdsFormat::Bc1 | DdsFormat::Bc4 => (8usize, true),
            DdsFormat::Bc2 | DdsFormat::Bc3 | DdsFormat::Bc5 | DdsFormat::Bc6h | DdsFormat::Bc7 => {
                (16usize, true)
            }
            DdsFormat::Rgba32F => (16usize, false),
            DdsFormat::Rgb32F => (12usize, false),
            DdsFormat::Rgba16F => (8usize, false),
            DdsFormat::R32F => (4usize, false),
            DdsFormat::R16F => (2usize, false),
            DdsFormat::Uncompressed => {
                let bpp = self.rgb_bit_count as usize;
                if bpp == 0 || !bpp.is_multiple_of(8) {
                    return None;
                }
                (bpp / 8, false)
            }
            DdsFormat::Other(bpp) => {
                if bpp == 0 {
                    return None;
                }
                (bpp, false)
            }
        };

        if is_block {
            let bw = (w as usize).div_ceil(4).max(1);
            let bh = (h as usize).div_ceil(4).max(1);
            bw.checked_mul(bh)?.checked_mul(block_bytes)
        } else {
            (w as usize)
                .checked_mul(h as usize)?
                .checked_mul(block_bytes)
        }
    }

    fn effective_format(&self) -> DdsFormat {
        if self.dxgi_format != 0 {
            return match self.dxgi_format {
                2..=4 => DdsFormat::Rgba32F,
                6..=8 => DdsFormat::Rgb32F,
                10..=14 => DdsFormat::Rgba16F,
                41..=43 => DdsFormat::R32F,
                54..=59 => DdsFormat::R16F,
                28..=32 | 87 | 88 | 91 | 93 => DdsFormat::Other(4),
                61..=65 => DdsFormat::Other(1),
                49..=53 => DdsFormat::Other(2),
                70..=72 => DdsFormat::Bc1,
                73..=75 => DdsFormat::Bc2,
                76..=78 => DdsFormat::Bc3,
                79..=81 => DdsFormat::Bc4,
                82..=84 => DdsFormat::Bc5,
                94..=96 => DdsFormat::Bc6h,
                97..=99 => DdsFormat::Bc7,
                _ => DdsFormat::Other(0),
            };
        }
        if (self.pf_flags & DDPF_FOURCC) != 0 {
            match &self.fourcc {
                b"DXT1" | b"ATI1" | b"BC4U" | b"BC4S" => DdsFormat::Bc1,
                b"DXT2" | b"DXT3" => DdsFormat::Bc2,
                b"DXT4" | b"DXT5" | b"ATI2" | b"BC5U" | b"BC5S" => DdsFormat::Bc3,
                b"BC6H" => DdsFormat::Bc6h,
                b"BC7\0" | b"BC7 " => DdsFormat::Bc7,
                [116, 0, 0, 0] => DdsFormat::Rgba32F, // D3DFMT_A32B32G32R32F
                [113, 0, 0, 0] => DdsFormat::Rgba16F, // D3DFMT_A16B16G16R16F
                [114, 0, 0, 0] => DdsFormat::R32F,    // D3DFMT_R32F
                [111, 0, 0, 0] => DdsFormat::R16F,    // D3DFMT_R16F
                _ => DdsFormat::Other(0),
            }
        } else if (self.pf_flags & (DDPF_RGB | DDPF_LUMINANCE)) != 0 {
            DdsFormat::Uncompressed
        } else {
            DdsFormat::Other(0)
        }
    }

    fn subresource_range(&self, array_layer: u32, face: u32, mip: u32) -> Option<(usize, usize)> {
        let layer = array_layer.min(self.array_size.saturating_sub(1));
        let face = face.min(self.faces_per_item.saturating_sub(1));
        let mip = mip.min(self.mip_count.saturating_sub(1));

        let mut single_face_chain = 0usize;
        for m in 0..self.mip_count {
            let (mw, mh) = self.mip_dimensions(m);
            single_face_chain = single_face_chain.checked_add(self.surface_bytes(mw, mh)?)?;
        }

        let item_index = layer.checked_mul(self.faces_per_item)?.checked_add(face)?;
        let mut offset = self
            .data_offset
            .checked_add((item_index as usize).checked_mul(single_face_chain)?)?;
        for m in 0..mip {
            let (mw, mh) = self.mip_dimensions(m);
            offset = offset.checked_add(self.surface_bytes(mw, mh)?)?;
        }
        let (mw, mh) = self.mip_dimensions(mip);
        let len = self.surface_bytes(mw, mh)?;
        Some((offset, len))
    }
}

#[derive(Clone, Copy)]
enum DdsFormat {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc6h,
    Bc7,
    Rgba32F,
    Rgb32F,
    Rgba16F,
    R32F,
    R16F,
    Uncompressed,
    Other(usize),
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

fn dxgi_format_name(fmt: u32) -> (&'static str, bool) {
    match fmt {
        2 => ("RGBA32F", true),
        3 => ("RGBA32U", false),
        6 => ("RGB32F", true),
        10 => ("RGBA16F", true),
        11 => ("RGBA16", false),
        28 => ("RGBA8", false),
        29 => ("RGBA8 sRGB", false),
        41 => ("R32F", true),
        49 => ("RG8", false),
        54 => ("R16F", true),
        61 => ("R8", false),
        70 | 71 => ("BC1 (DXT1)", false),
        72 => ("BC1 sRGB", false),
        73 | 74 => ("BC2 (DXT3)", false),
        75 => ("BC2 sRGB", false),
        76 | 77 => ("BC3 (DXT5)", false),
        78 => ("BC3 sRGB", false),
        79 | 80 => ("BC4", false),
        82 | 83 => ("BC5", false),
        87 => ("BGRA8", false),
        88 => ("BGRX8", false),
        91 => ("BGRA8 sRGB", false),
        93 => ("BGRX8 sRGB", false),
        94..=96 => ("BC6H", true),
        97 | 98 => ("BC7", false),
        99 => ("BC7 sRGB", false),
        _ => ("DDS DX10", false),
    }
}

pub fn is_dds_image(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"))
    {
        return true;
    }
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == DDS_MAGIC
}

pub fn parse_dds_header(data: &[u8]) -> Option<DdsInfo> {
    if data.len() < 4 + DDS_HEADER_SIZE || &data[0..4] != DDS_MAGIC {
        return None;
    }
    let size = read_u32_le(data, 4)?;
    if size != DDS_HEADER_SIZE as u32 {
        return None;
    }
    let flags = read_u32_le(data, 8)?;
    let height = read_u32_le(data, 12)?;
    let width = read_u32_le(data, 16)?;
    let mip_count = if (flags & DDSD_MIPMAPCOUNT) != 0 {
        read_u32_le(data, 28)?.max(1)
    } else {
        1
    };

    let pf_flags = read_u32_le(data, 80)?;
    let fourcc: [u8; 4] = data.get(84..88)?.try_into().ok()?;
    let rgb_bit_count = read_u32_le(data, 88)?;
    let r_mask = read_u32_le(data, 92)?;
    let g_mask = read_u32_le(data, 96)?;
    let b_mask = read_u32_le(data, 100)?;
    let a_mask = read_u32_le(data, 104)?;
    let caps2 = read_u32_le(data, 112)?;

    let mut is_cubemap =
        (caps2 & DDSCAPS2_CUBEMAP) != 0 && (caps2 & DDSCAPS2_CUBEMAP_ALLFACES) != 0;
    let mut faces_per_item = if is_cubemap {
        (caps2 & DDSCAPS2_CUBEMAP_ALLFACES).count_ones().max(1)
    } else {
        1
    };
    let mut array_size = 1u32;
    let mut dxgi_format = 0u32;
    let mut data_offset = 4 + DDS_HEADER_SIZE;
    let format_name: String;
    let mut is_hdr = false;

    if (pf_flags & DDPF_FOURCC) != 0 && &fourcc == b"DX10" {
        if data.len() < data_offset + DDS_DX10_HEADER_SIZE {
            return None;
        }
        dxgi_format = read_u32_le(data, data_offset)?;
        let misc_flag = read_u32_le(data, data_offset + 8)?;
        array_size = read_u32_le(data, data_offset + 12)?.max(1);
        if (misc_flag & DDS_RESOURCE_MISC_TEXTURECUBE) != 0 {
            is_cubemap = true;
            faces_per_item = 6;
        }
        let (name, hdr) = dxgi_format_name(dxgi_format);
        format_name = name.to_string();
        is_hdr = hdr;
        data_offset += DDS_DX10_HEADER_SIZE;
    } else if (pf_flags & DDPF_FOURCC) != 0 {
        let (name, hdr) = match &fourcc {
            b"DXT1" => ("DXT1 (BC1)", false),
            b"DXT2" | b"DXT3" => ("DXT3 (BC2)", false),
            b"DXT4" | b"DXT5" => ("DXT5 (BC3)", false),
            b"ATI1" | b"BC4U" | b"BC4S" => ("BC4", false),
            b"ATI2" | b"BC5U" | b"BC5S" => ("BC5", false),
            b"BC6H" => ("BC6H", true),
            b"BC7\0" | b"BC7 " => ("BC7", false),
            [116, 0, 0, 0] => ("RGBA32F", true),
            [113, 0, 0, 0] => ("RGBA16F", true),
            [114, 0, 0, 0] => ("R32F", true),
            [111, 0, 0, 0] => ("R16F", true),
            _ => ("DDS FourCC", false),
        };
        format_name = name.to_string();
        is_hdr = hdr;
    } else if (pf_flags & DDPF_RGB) != 0 {
        format_name = format!("RGB{} ", rgb_bit_count).trim().to_string();
    } else if (pf_flags & DDPF_LUMINANCE) != 0 {
        format_name = format!("L{}", rgb_bit_count);
    } else {
        format_name = "DDS".to_string();
    }

    if width == 0 || height == 0 {
        return None;
    }

    Some(DdsInfo {
        width,
        height,
        mip_count,
        array_size,
        is_cubemap,
        faces_per_item,
        format_name,
        is_hdr,
        dxgi_format,
        fourcc,
        pf_flags,
        rgb_bit_count,
        r_mask,
        g_mask,
        b_mask,
        a_mask,
        data_offset,
    })
}

#[cfg(test)]
pub fn probe_dds(path: &Path) -> Option<DdsInfo> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut header = vec![0u8; 4 + DDS_HEADER_SIZE + DDS_DX10_HEADER_SIZE];
    let n = f.read(&mut header).ok()?;
    header.truncate(n);
    parse_dds_header(&header)
}

/// Converts an IEEE-754 half-precision float (f16) to f32 without external deps.
#[inline]
fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x3ff) as u32;

    let bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            (sign << 31) | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        (sign << 31) | (0xff << 23) | (mant << 13)
    } else {
        (sign << 31) | ((exp + 112) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

fn extract_masked(word: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let raw = (word & mask) >> shift;
    ((raw as u64 * 255 + (max_val as u64 / 2)) / max_val as u64).min(255) as u8
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn build_single_surface_dds(info: &DdsInfo, w: u32, h: u32, slice: &[u8]) -> Vec<u8> {
    let has_dx10 = info.dxgi_format != 0;
    let hdr_len = 4 + DDS_HEADER_SIZE + if has_dx10 { DDS_DX10_HEADER_SIZE } else { 0 };
    let mut buf = vec![0u8; hdr_len + slice.len()];
    buf[0..4].copy_from_slice(DDS_MAGIC);
    buf[4..8].copy_from_slice(&(DDS_HEADER_SIZE as u32).to_le_bytes());
    // DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PIXELFORMAT
    buf[8..12].copy_from_slice(&0x1007u32.to_le_bytes());
    buf[12..16].copy_from_slice(&h.to_le_bytes());
    buf[16..20].copy_from_slice(&w.to_le_bytes());
    buf[28..32].copy_from_slice(&1u32.to_le_bytes()); // mipCount = 1
    buf[76..80].copy_from_slice(&32u32.to_le_bytes()); // pf.size = 32
    buf[80..84].copy_from_slice(&info.pf_flags.to_le_bytes());
    if has_dx10 {
        buf[84..88].copy_from_slice(b"DX10");
    } else {
        buf[84..88].copy_from_slice(&info.fourcc);
    }
    buf[88..92].copy_from_slice(&info.rgb_bit_count.to_le_bytes());
    buf[92..96].copy_from_slice(&info.r_mask.to_le_bytes());
    buf[96..100].copy_from_slice(&info.g_mask.to_le_bytes());
    buf[100..104].copy_from_slice(&info.b_mask.to_le_bytes());
    buf[104..108].copy_from_slice(&info.a_mask.to_le_bytes());
    buf[108..112].copy_from_slice(&0x1000u32.to_le_bytes()); // DDSCAPS_TEXTURE
    if has_dx10 {
        let dx = 4 + DDS_HEADER_SIZE;
        buf[dx..dx + 4].copy_from_slice(&info.dxgi_format.to_le_bytes());
        buf[dx + 4..dx + 8].copy_from_slice(&3u32.to_le_bytes()); // DIMENSION_TEXTURE2D
        buf[dx + 8..dx + 12].copy_from_slice(&0u32.to_le_bytes()); // miscFlag = 0
        buf[dx + 12..dx + 16].copy_from_slice(&1u32.to_le_bytes()); // arraySize = 1
    }
    buf[hdr_len..].copy_from_slice(slice);
    buf
}

fn decode_dds_bytes_via_ffmpeg(dds_bytes: &[u8]) -> Result<DynamicImage, String> {
    use std::io::Write;
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "dds",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(dds_bytes);
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("ffmpeg wait failed: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ffmpeg DDS decode failed: {}", err.trim()));
    }
    image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to read decoded DDS PNG: {e}"))
}

pub fn load_dds_subresource(
    path: &Path,
    array_layer: u32,
    face: u32,
    mip: u32,
) -> Result<(DynamicImage, Option<HdrBuffer>, DdsInfo), String> {
    let data = fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let info = parse_dds_header(&data).ok_or("Invalid or unsupported DDS header")?;

    let layer = array_layer.min(info.array_size.saturating_sub(1));
    let face_idx = face.min(info.faces_per_item.saturating_sub(1));
    let mip_idx = mip.min(info.mip_count.saturating_sub(1));
    let (w, h) = info.mip_dimensions(mip_idx);

    if let Some((off, len)) = info.subresource_range(layer, face_idx, mip_idx)
        && let Some(slice) = data.get(off..off + len)
    {
        match info.effective_format() {
            DdsFormat::Rgba32F => {
                let mut pixels = Vec::with_capacity((w as usize) * (h as usize));
                let mut rgba = RgbaImage::new(w, h);
                for i in 0..(w as usize) * (h as usize) {
                    let b = &slice[i * 16..i * 16 + 16];
                    let r = f32::from_le_bytes(b[0..4].try_into().unwrap());
                    let g = f32::from_le_bytes(b[4..8].try_into().unwrap());
                    let bl = f32::from_le_bytes(b[8..12].try_into().unwrap());
                    let a = f32::from_le_bytes(b[12..16].try_into().unwrap());
                    pixels.push([r, g, bl, a]);
                    rgba.put_pixel(
                        (i as u32) % w,
                        (i as u32) / w,
                        Rgba([
                            linear_to_srgb_u8(r),
                            linear_to_srgb_u8(g),
                            linear_to_srgb_u8(bl),
                            (a.clamp(0.0, 1.0) * 255.0).round() as u8,
                        ]),
                    );
                }
                let hdr = HdrBuffer {
                    width: w,
                    height: h,
                    pixels,
                };
                return Ok((DynamicImage::ImageRgba8(rgba), Some(hdr), info));
            }
            DdsFormat::Rgb32F => {
                let mut pixels = Vec::with_capacity((w as usize) * (h as usize));
                let mut rgba = RgbaImage::new(w, h);
                for i in 0..(w as usize) * (h as usize) {
                    let b = &slice[i * 12..i * 12 + 12];
                    let r = f32::from_le_bytes(b[0..4].try_into().unwrap());
                    let g = f32::from_le_bytes(b[4..8].try_into().unwrap());
                    let bl = f32::from_le_bytes(b[8..12].try_into().unwrap());
                    pixels.push([r, g, bl, 1.0]);
                    rgba.put_pixel(
                        (i as u32) % w,
                        (i as u32) / w,
                        Rgba([
                            linear_to_srgb_u8(r),
                            linear_to_srgb_u8(g),
                            linear_to_srgb_u8(bl),
                            255,
                        ]),
                    );
                }
                let hdr = HdrBuffer {
                    width: w,
                    height: h,
                    pixels,
                };
                return Ok((DynamicImage::ImageRgba8(rgba), Some(hdr), info));
            }
            DdsFormat::Rgba16F => {
                let mut pixels = Vec::with_capacity((w as usize) * (h as usize));
                let mut rgba = RgbaImage::new(w, h);
                for i in 0..(w as usize) * (h as usize) {
                    let b = &slice[i * 8..i * 8 + 8];
                    let r = f16_to_f32(u16::from_le_bytes(b[0..2].try_into().unwrap()));
                    let g = f16_to_f32(u16::from_le_bytes(b[2..4].try_into().unwrap()));
                    let bl = f16_to_f32(u16::from_le_bytes(b[4..6].try_into().unwrap()));
                    let a = f16_to_f32(u16::from_le_bytes(b[6..8].try_into().unwrap()));
                    pixels.push([r, g, bl, a]);
                    rgba.put_pixel(
                        (i as u32) % w,
                        (i as u32) / w,
                        Rgba([
                            linear_to_srgb_u8(r),
                            linear_to_srgb_u8(g),
                            linear_to_srgb_u8(bl),
                            (a.clamp(0.0, 1.0) * 255.0).round() as u8,
                        ]),
                    );
                }
                let hdr = HdrBuffer {
                    width: w,
                    height: h,
                    pixels,
                };
                return Ok((DynamicImage::ImageRgba8(rgba), Some(hdr), info));
            }
            DdsFormat::R32F => {
                let mut pixels = Vec::with_capacity((w as usize) * (h as usize));
                let mut rgba = RgbaImage::new(w, h);
                for i in 0..(w as usize) * (h as usize) {
                    let v = f32::from_le_bytes(slice[i * 4..i * 4 + 4].try_into().unwrap());
                    pixels.push([v, v, v, 1.0]);
                    let s = linear_to_srgb_u8(v);
                    rgba.put_pixel((i as u32) % w, (i as u32) / w, Rgba([s, s, s, 255]));
                }
                let hdr = HdrBuffer {
                    width: w,
                    height: h,
                    pixels,
                };
                return Ok((DynamicImage::ImageRgba8(rgba), Some(hdr), info));
            }
            DdsFormat::R16F => {
                let mut pixels = Vec::with_capacity((w as usize) * (h as usize));
                let mut rgba = RgbaImage::new(w, h);
                for i in 0..(w as usize) * (h as usize) {
                    let v = f16_to_f32(u16::from_le_bytes(
                        slice[i * 2..i * 2 + 2].try_into().unwrap(),
                    ));
                    pixels.push([v, v, v, 1.0]);
                    let s = linear_to_srgb_u8(v);
                    rgba.put_pixel((i as u32) % w, (i as u32) / w, Rgba([s, s, s, 255]));
                }
                let hdr = HdrBuffer {
                    width: w,
                    height: h,
                    pixels,
                };
                return Ok((DynamicImage::ImageRgba8(rgba), Some(hdr), info));
            }
            DdsFormat::Uncompressed => {
                let bpp = (info.rgb_bit_count / 8) as usize;
                let mut rgba = RgbaImage::new(w, h);
                let has_alpha = (info.pf_flags & DDPF_ALPHAPIXELS) != 0 && info.a_mask != 0;
                let is_luma = (info.pf_flags & DDPF_LUMINANCE) != 0;
                for i in 0..(w as usize) * (h as usize) {
                    let mut word = 0u32;
                    for b in 0..bpp.min(4) {
                        word |= (slice[i * bpp + b] as u32) << (b * 8);
                    }
                    let px = if is_luma {
                        let l = extract_masked(word, info.r_mask.max(0xff));
                        let a = if has_alpha {
                            extract_masked(word, info.a_mask)
                        } else {
                            255
                        };
                        Rgba([l, l, l, a])
                    } else {
                        Rgba([
                            extract_masked(word, info.r_mask),
                            extract_masked(word, info.g_mask),
                            extract_masked(word, info.b_mask),
                            if has_alpha {
                                extract_masked(word, info.a_mask)
                            } else {
                                255
                            },
                        ])
                    };
                    rgba.put_pixel((i as u32) % w, (i as u32) / w, px);
                }
                return Ok((DynamicImage::ImageRgba8(rgba), None, info));
            }
            _ => {
                let single_dds = build_single_surface_dds(&info, w, h, slice);
                if let Ok(dec) = image::codecs::dds::DdsDecoder::new(Cursor::new(&single_dds))
                    && let Ok(img) = DynamicImage::from_decoder(dec)
                {
                    return Ok((img, None, info));
                }
                if let Ok(img) = decode_dds_bytes_via_ffmpeg(&single_dds) {
                    return Ok((img, None, info));
                }
            }
        }
    }

    // Fallback: decode full file directly via image crate or ffmpeg
    if let Ok(dec) = image::codecs::dds::DdsDecoder::new(Cursor::new(&data))
        && let Ok(img) = DynamicImage::from_decoder(dec)
    {
        return Ok((img, None, info));
    }
    let img = decode_dds_bytes_via_ffmpeg(&data)?;
    Ok((img, None, info))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_decode_dx10_rgba16f_cubemap() {
        let mut buf = vec![0u8; 4 + DDS_HEADER_SIZE + DDS_DX10_HEADER_SIZE];
        buf[0..4].copy_from_slice(DDS_MAGIC);
        buf[4..8].copy_from_slice(&(DDS_HEADER_SIZE as u32).to_le_bytes());
        buf[8..12].copy_from_slice(&(0x1007 | DDSD_MIPMAPCOUNT).to_le_bytes());
        buf[12..16].copy_from_slice(&2u32.to_le_bytes()); // h
        buf[16..20].copy_from_slice(&2u32.to_le_bytes()); // w
        buf[28..32].copy_from_slice(&1u32.to_le_bytes()); // mips
        buf[80..84].copy_from_slice(&DDPF_FOURCC.to_le_bytes());
        buf[84..88].copy_from_slice(b"DX10");
        buf[112..116]
            .copy_from_slice(&(DDSCAPS2_CUBEMAP | DDSCAPS2_CUBEMAP_ALLFACES).to_le_bytes());
        let dx = 4 + DDS_HEADER_SIZE;
        buf[dx..dx + 4].copy_from_slice(&10u32.to_le_bytes()); // RGBA16F
        buf[dx + 8..dx + 12].copy_from_slice(&DDS_RESOURCE_MISC_TEXTURECUBE.to_le_bytes());
        buf[dx + 12..dx + 16].copy_from_slice(&1u32.to_le_bytes());

        // Write 6 faces of 2x2 RGBA16F (each pixel 8 bytes)
        let f16_one = 0x3C00u16;
        let f16_two = 0x4000u16;
        for face in 0..6u16 {
            for _ in 0..4 {
                buf.extend_from_slice(&(if face == 1 { f16_two } else { f16_one }).to_le_bytes());
                buf.extend_from_slice(&0u16.to_le_bytes());
                buf.extend_from_slice(&0u16.to_le_bytes());
                buf.extend_from_slice(&f16_one.to_le_bytes());
            }
        }

        let dir = std::env::temp_dir().join(format!("omaview-dds-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("env.dds");
        fs::write(&path, &buf).unwrap();

        let info = probe_dds(&path).unwrap();
        assert!(info.is_cubemap);
        assert!(info.is_hdr);
        assert_eq!(info.faces_per_item, 6);
        let (_, hdr, _) = load_dds_subresource(&path, 0, 1, 0).unwrap();
        let hdr = hdr.unwrap();
        assert!((hdr.pixels[0][0] - 2.0).abs() < 1e-3);
        let _ = fs::remove_dir_all(&dir);
    }
}
