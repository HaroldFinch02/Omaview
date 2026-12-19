use crate::image_loader::HdrBuffer;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};
use std::borrow::Cow;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct ImageEdits {
    pub rotation: u16, // 0, 90, 180, 270
    pub flip_h: bool,
    pub flip_v: bool,
    pub crop_rect: Option<[f64; 4]>, // [x, y, w, h] in 0.0..1.0
    pub exposure: f64,               // -100.0 .. 100.0 (or EV stops mapped for HDR: -6..+6)
    pub contrast: f64,               // -100.0 .. 100.0
    pub saturation: f64,             // -100.0 .. 100.0
    pub warmth: f64,                 // -100.0 .. 100.0
    pub hue: f64,                    // -180.0 .. 180.0 degrees
    pub gamma: f64,                  // 0.2 .. 3.0 (default 1.0)
    pub black_point: f64,            // 0.0 .. 0.99 (default 0.0)
    pub midtones: f64,               // 0.1 .. 4.0 (default 1.0, levels midtone gamma)
    pub white_point: f64,            // 0.01 .. 1.0 (default 1.0)
}

impl Default for ImageEdits {
    fn default() -> Self {
        Self {
            rotation: 0,
            flip_h: false,
            flip_v: false,
            crop_rect: None,
            exposure: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            warmth: 0.0,
            hue: 0.0,
            gamma: 1.0,
            black_point: 0.0,
            midtones: 1.0,
            white_point: 1.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Histogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
    pub max_count: u32,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            r: [0; 256],
            g: [0; 256],
            b: [0; 256],
            luma: [0; 256],
            max_count: 1,
        }
    }
}

impl Histogram {
    pub fn from_rgba(rgba: &RgbaImage) -> Self {
        let mut h = Self::default();
        let raw = rgba.as_raw();
        let total_px = (rgba.width() as usize).saturating_mul(rgba.height() as usize);
        // Subsample huge images cleanly so histogram stays instant during slider drags.
        let step = (total_px / 250_000).max(1);
        for px in raw.as_chunks::<4>().0.iter().step_by(step) {
            if px[3] == 0 {
                continue;
            }
            let r = px[0] as usize;
            let g = px[1] as usize;
            let b = px[2] as usize;
            let l = ((0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32)
                .round()
                .clamp(0.0, 255.0)) as usize;
            h.r[r] += 1;
            h.g[g] += 1;
            h.b[b] += 1;
            h.luma[l] += 1;
        }
        // Ignore pure clipped extremes slightly when choosing vertical scale only if interior has data
        let mut max_c = 1u32;
        for i in 0..256 {
            max_c = max_c.max(h.r[i]).max(h.g[i]).max(h.b[i]).max(h.luma[i]);
        }
        h.max_count = max_c;
        h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    Hex,
    Rgb,
    Float,
    LinearRgb,
    Hsv,
    CssRgb,
    CssHsl,
}

impl ColorFormat {
    pub const ALL: [ColorFormat; 7] = [
        ColorFormat::Hex,
        ColorFormat::Rgb,
        ColorFormat::Float,
        ColorFormat::LinearRgb,
        ColorFormat::Hsv,
        ColorFormat::CssRgb,
        ColorFormat::CssHsl,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ColorFormat::Hex => "HEX",
            ColorFormat::Rgb => "RGB",
            ColorFormat::Float => "Float",
            ColorFormat::LinearRgb => "Linear",
            ColorFormat::Hsv => "HSV",
            ColorFormat::CssRgb => "CSS RGB",
            ColorFormat::CssHsl => "CSS HSL",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ColorSample {
    pub srgb: [u8; 4],
    pub float_rgba: [f32; 4],
    pub is_hdr: bool,
}

impl ColorSample {
    pub fn from_u8(rgba: [u8; 4]) -> Self {
        Self {
            srgb: rgba,
            float_rgba: [
                srgb_to_linear(rgba[0] as f32 / 255.0),
                srgb_to_linear(rgba[1] as f32 / 255.0),
                srgb_to_linear(rgba[2] as f32 / 255.0),
                rgba[3] as f32 / 255.0,
            ],
            is_hdr: false,
        }
    }

    pub fn from_hdr(float_rgba: [f32; 4], display_srgb: [u8; 4]) -> Self {
        Self {
            srgb: display_srgb,
            float_rgba,
            is_hdr: true,
        }
    }

    pub fn format(&self, fmt: ColorFormat) -> String {
        let [r, g, b, a] = self.srgb;
        match fmt {
            ColorFormat::Hex => {
                if a < 255 {
                    format!("#{:02X}{:02X}{:02X}{:02X}", r, g, b, a)
                } else {
                    format!("#{:02X}{:02X}{:02X}", r, g, b)
                }
            }
            ColorFormat::Rgb => format!("{}, {}, {}", r, g, b),
            ColorFormat::Float => {
                let [fr, fg, fb, _] = self.float_rgba;
                if self.is_hdr {
                    format!("{:.3}, {:.3}, {:.3}", fr, fg, fb)
                } else {
                    format!(
                        "{:.3}, {:.3}, {:.3}",
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0
                    )
                }
            }
            ColorFormat::LinearRgb => {
                let [lr, lg, lb, _] = self.float_rgba;
                format!("{:.4}, {:.4}, {:.4}", lr, lg, lb)
            }
            ColorFormat::Hsv => {
                let (h, s, v) = rgb_to_hsv(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                format!("{:.0}°, {:.0}%, {:.0}%", h, s * 100.0, v * 100.0)
            }
            ColorFormat::CssRgb => {
                if a < 255 {
                    format!("rgba({}, {}, {}, {:.2})", r, g, b, a as f32 / 255.0)
                } else {
                    format!("rgb({}, {}, {})", r, g, b)
                }
            }
            ColorFormat::CssHsl => {
                let (h, s, l) = rgb_to_hsl(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s * 100.0, l * 100.0)
            }
        }
    }
}

#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h, s, max)
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = (max + min) / 2.0;
    let s = if delta <= 1e-6 {
        0.0
    } else {
        delta / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6)
    };
    let (h, _, _) = rgb_to_hsv(r, g, b);
    (h, s, l)
}

/// Fast Rodrigues rotation around (1, 1, 1) unit axis for smooth hue rotation.
#[inline]
fn apply_hue_shift(r: f64, g: f64, b: f64, cos_a: f64, sin_a: f64) -> (f64, f64, f64) {
    let k: f64 = 1.0 / 3.0;
    let sqrt_k = k.sqrt();
    let m00 = cos_a + (1.0 - cos_a) * k;
    let m01 = k * (1.0 - cos_a) - sqrt_k * sin_a;
    let m02 = k * (1.0 - cos_a) + sqrt_k * sin_a;
    let nr = r * m00 + g * m01 + b * m02;
    let ng = r * m02 + g * m00 + b * m01;
    let nb = r * m01 + g * m02 + b * m00;
    (nr, ng, nb)
}

#[allow(dead_code)]
impl ImageEdits {
    pub fn has_adjustments(&self) -> bool {
        self.exposure.abs() > 0.001
            || self.contrast.abs() > 0.001
            || self.saturation.abs() > 0.001
            || self.warmth.abs() > 0.001
            || self.hue.abs() > 0.05
            || (self.gamma - 1.0).abs() > 0.005
            || self.black_point.abs() > 0.001
            || (self.midtones - 1.0).abs() > 0.005
            || (self.white_point - 1.0).abs() > 0.001
    }

    pub fn has_geometry_edits(&self) -> bool {
        self.rotation != 0 || self.flip_h || self.flip_v || self.crop_rect.is_some()
    }

    pub fn has_any_edits(&self) -> bool {
        self.has_adjustments() || self.has_geometry_edits()
    }

    pub fn rotate_cw(&mut self) {
        self.rotation = (self.rotation + 90) % 360;
    }

    pub fn rotate_ccw(&mut self) {
        self.rotation = (self.rotation + 270) % 360;
    }

    pub fn toggle_flip_h(&mut self) {
        self.flip_h = !self.flip_h;
    }

    pub fn toggle_flip_v(&mut self) {
        self.flip_v = !self.flip_v;
    }

    pub fn reset_adjustments(&mut self) {
        self.exposure = 0.0;
        self.contrast = 0.0;
        self.saturation = 0.0;
        self.warmth = 0.0;
        self.hue = 0.0;
        self.gamma = 1.0;
        self.black_point = 0.0;
        self.midtones = 1.0;
        self.white_point = 1.0;
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    /// Map a selection in the displayed (rotated/flipped) image back to the
    /// original crop coordinates, composing repeated crops without baking edits.
    pub fn add_crop(&mut self, rect: [f64; 4]) {
        let [mut x, mut y, mut w, mut h] = rect;
        if self.flip_h {
            x = 1.0 - x - w;
        }
        if self.flip_v {
            y = 1.0 - y - h;
        }
        [x, y, w, h] = match self.rotation {
            90 => [y, 1.0 - x - w, h, w],
            180 => [1.0 - x - w, 1.0 - y - h, w, h],
            270 => [1.0 - y - h, x, h, w],
            _ => [x, y, w, h],
        };
        let [ox, oy, ow, oh] = self.crop_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        self.crop_rect = Some([ox + x * ow, oy + y * oh, w * ow, h * oh]);
    }
}

/// Applies full color edits (exposure, levels, contrast, warmth, hue, saturation, gamma)
/// to an 8-bit RGBA buffer in place.
pub fn apply_adjustments_full(mut rgba: RgbaImage, edits: &ImageEdits) -> RgbaImage {
    let exp_mult = 2.0f64.powf(edits.exposure / 50.0);
    let contrast_factor = (100.0 + edits.contrast) / (100.0 - edits.contrast.min(99.0));
    let sat_factor = 1.0 + edits.saturation / 100.0;
    let warmth_shift = edits.warmth * 0.35 / 255.0;
    let has_hue = edits.hue.abs() > 0.05;
    let (cos_h, sin_h) = if has_hue {
        let rad = edits.hue.to_radians();
        (rad.cos(), rad.sin())
    } else {
        (1.0, 0.0)
    };
    let black = edits.black_point.clamp(0.0, 0.98);
    let white = edits.white_point.clamp(black + 0.01, 1.0);
    let levels_inv = 1.0 / (white - black);
    let mid_exp = 1.0 / edits.midtones.clamp(0.1, 4.0);
    let gamma_exp = 1.0 / edits.gamma.clamp(0.2, 3.0);
    let has_levels = black > 0.001 || white < 0.999 || (edits.midtones - 1.0).abs() > 0.005;
    let has_gamma = (edits.gamma - 1.0).abs() > 0.005;

    for pixel in rgba.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        if a == 0 {
            continue;
        }

        let mut rf = (r as f64 / 255.0) * exp_mult;
        let mut gf = (g as f64 / 255.0) * exp_mult;
        let mut bf = (b as f64 / 255.0) * exp_mult;

        if has_levels {
            rf = ((rf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
            gf = ((gf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
            bf = ((bf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
        }

        rf = (rf - 0.5) * contrast_factor + 0.5;
        gf = (gf - 0.5) * contrast_factor + 0.5;
        bf = (bf - 0.5) * contrast_factor + 0.5;

        rf += warmth_shift;
        bf -= warmth_shift;

        if has_hue {
            let (nr, ng, nb) = apply_hue_shift(rf, gf, bf, cos_h, sin_h);
            rf = nr;
            gf = ng;
            bf = nb;
        }

        let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
        rf = luma + (rf - luma) * sat_factor;
        gf = luma + (gf - luma) * sat_factor;
        bf = luma + (bf - luma) * sat_factor;

        if has_gamma {
            rf = rf.clamp(0.0, 1.0).powf(gamma_exp);
            gf = gf.clamp(0.0, 1.0).powf(gamma_exp);
            bf = bf.clamp(0.0, 1.0).powf(gamma_exp);
        }

        *pixel = Rgba([
            (rf * 255.0).round().clamp(0.0, 255.0) as u8,
            (gf * 255.0).round().clamp(0.0, 255.0) as u8,
            (bf * 255.0).round().clamp(0.0, 255.0) as u8,
            a,
        ]);
    }

    rgba
}

/// Backward-compatible helper for 4-parameter adjustments (used by unit tests).
#[allow(dead_code)]
pub fn apply_adjustments(
    rgba: RgbaImage,
    exposure: f64,
    contrast: f64,
    saturation: f64,
    warmth: f64,
) -> RgbaImage {
    apply_adjustments_full(
        rgba,
        &ImageEdits {
            exposure,
            contrast,
            saturation,
            warmth,
            ..Default::default()
        },
    )
}

/// Linear-float HDR pipeline for `.exr`, `.hdr`, `.pfm`, and float `.dds` images.
/// Applies exposure in stops (`2^ev`) linearly before encoding linear→sRGB, then
/// applies Levels, Contrast, Warmth, Hue, Saturation, and Gamma.
pub fn render_hdr_with_edits(hdr: &HdrBuffer, edits: &ImageEdits) -> RgbaImage {
    let ev = edits.exposure / 25.0; // -100..100 maps cleanly to -4..+4 EV stops
    let exp_mult = 2.0f32.powf(ev as f32);
    let contrast_factor = (100.0 + edits.contrast) / (100.0 - edits.contrast.min(99.0));
    let sat_factor = 1.0 + edits.saturation / 100.0;
    let warmth_shift = edits.warmth * 0.35 / 255.0;
    let has_hue = edits.hue.abs() > 0.05;
    let (cos_h, sin_h) = if has_hue {
        let rad = edits.hue.to_radians();
        (rad.cos(), rad.sin())
    } else {
        (1.0, 0.0)
    };
    let black = edits.black_point.clamp(0.0, 0.98);
    let white = edits.white_point.clamp(black + 0.01, 1.0);
    let levels_inv = 1.0 / (white - black);
    let mid_exp = 1.0 / edits.midtones.clamp(0.1, 4.0);
    let gamma_exp = 1.0 / edits.gamma.clamp(0.2, 3.0);
    let has_levels = black > 0.001 || white < 0.999 || (edits.midtones - 1.0).abs() > 0.005;
    let has_gamma = (edits.gamma - 1.0).abs() > 0.005;

    let mut out = RgbaImage::new(hdr.width, hdr.height);
    for (i, dst) in out.pixels_mut().enumerate() {
        let [lr, lg, lb, la] = hdr.pixels[i];
        let mut rf = linear_to_srgb(lr * exp_mult) as f64;
        let mut gf = linear_to_srgb(lg * exp_mult) as f64;
        let mut bf = linear_to_srgb(lb * exp_mult) as f64;

        if edits.has_adjustments() {
            if has_levels {
                rf = ((rf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
                gf = ((gf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
                bf = ((bf - black) * levels_inv).clamp(0.0, 1.0).powf(mid_exp);
            }
            rf = (rf - 0.5) * contrast_factor + 0.5;
            gf = (gf - 0.5) * contrast_factor + 0.5;
            bf = (bf - 0.5) * contrast_factor + 0.5;
            rf += warmth_shift;
            bf -= warmth_shift;
            if has_hue {
                let (nr, ng, nb) = apply_hue_shift(rf, gf, bf, cos_h, sin_h);
                rf = nr;
                gf = ng;
                bf = nb;
            }
            let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
            rf = luma + (rf - luma) * sat_factor;
            gf = luma + (gf - luma) * sat_factor;
            bf = luma + (bf - luma) * sat_factor;
            if has_gamma {
                rf = rf.clamp(0.0, 1.0).powf(gamma_exp);
                gf = gf.clamp(0.0, 1.0).powf(gamma_exp);
                bf = bf.clamp(0.0, 1.0).powf(gamma_exp);
            }
        }

        *dst = Rgba([
            (rf * 255.0).round().clamp(0.0, 255.0) as u8,
            (gf * 255.0).round().clamp(0.0, 255.0) as u8,
            (bf * 255.0).round().clamp(0.0, 255.0) as u8,
            (la.clamp(0.0, 1.0) * 255.0).round() as u8,
        ]);
    }
    out
}

/// Applies all edits (crop, rotation, flip, adjustments) to produce a new DynamicImage.
pub fn apply_all_edits(base: &DynamicImage, edits: &ImageEdits) -> DynamicImage {
    let mut current = Cow::Borrowed(base);

    // 1. Crop
    if let Some([cx, cy, cw, ch]) = edits.crop_rect {
        let (w, h) = current.dimensions();
        let px = (cx * (w as f64))
            .round()
            .clamp(0.0, w.saturating_sub(1) as f64) as u32;
        let py = (cy * (h as f64))
            .round()
            .clamp(0.0, h.saturating_sub(1) as f64) as u32;
        let pw = (cw * (w as f64)).round().clamp(1.0, (w - px) as f64) as u32;
        let ph = (ch * (h as f64)).round().clamp(1.0, (h - py) as f64) as u32;
        current = Cow::Owned(current.crop_imm(px, py, pw, ph));
    }

    // 2. Rotate
    match edits.rotation {
        90 => current = Cow::Owned(current.rotate90()),
        180 => current = Cow::Owned(current.rotate180()),
        270 => current = Cow::Owned(current.rotate270()),
        _ => {}
    }

    // 3. Flip
    if edits.flip_h {
        current = Cow::Owned(current.fliph());
    }
    if edits.flip_v {
        current = Cow::Owned(current.flipv());
    }

    // 4. Adjustments
    if edits.has_adjustments() {
        let rgba = match current {
            Cow::Borrowed(image) => image.to_rgba8(),
            Cow::Owned(image) => image.into_rgba8(),
        };
        let adjusted = apply_adjustments_full(rgba, edits);
        current = Cow::Owned(DynamicImage::ImageRgba8(adjusted));
    }

    current.into_owned()
}

/// Applies geometry + full linear-float HDR adjustments when an `HdrBuffer` is available.
pub fn apply_all_edits_with_hdr(
    base: &DynamicImage,
    hdr: Option<&HdrBuffer>,
    edits: &ImageEdits,
) -> DynamicImage {
    if let Some(hdr_buf) = hdr {
        let adjusted = DynamicImage::ImageRgba8(render_hdr_with_edits(hdr_buf, edits));
        let geom = ImageEdits {
            rotation: edits.rotation,
            flip_h: edits.flip_h,
            flip_v: edits.flip_v,
            crop_rect: edits.crop_rect,
            ..Default::default()
        };
        return apply_all_edits(&adjusted, &geom);
    }
    apply_all_edits(base, edits)
}

pub fn save_image(img: &DynamicImage, path: &Path) -> Result<(), String> {
    use std::fs::{self, OpenOptions};
    use std::io::{BufWriter, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_SAVE: AtomicU64 = AtomicU64::new(0);

    // Handle HEIF / HEIC saving
    if crate::heif_loader::is_heif_image(path) {
        return crate::heif_loader::save_heif_image(img, path);
    }

    // Handle BNG saving atomically
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bng"))
    {
        return crate::bng_loader::save_bng_image(img, path);
    }

    // Never silently write PNG bytes over a RAW file or an unknown extension.
    let format = ImageFormat::from_path(path).map_err(|e| e.to_string())?;
    let target = if path.exists() {
        path.canonicalize().map_err(|e| e.to_string())?
    } else {
        path.to_path_buf()
    };
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".omaview-save-{}-{}",
        std::process::id(),
        NEXT_SAVE.fetch_add(1, Ordering::Relaxed)
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("Cannot create save file: {e}"))?;
    let result = (|| {
        let mut writer = BufWriter::new(file);
        if format == ImageFormat::Jpeg {
            // JPEG does not support RGBA; edits produce RGBA even for source JPEGs.
            DynamicImage::ImageRgb8(img.to_rgb8()).write_to(&mut writer, format)
        } else if format == ImageFormat::Hdr {
            DynamicImage::ImageRgb32F(img.to_rgb32f()).write_to(&mut writer, format)
        } else {
            img.write_to(&mut writer, format)
        }
        .map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        writer.get_ref().sync_all().map_err(|e| e.to_string())?;
        if let Ok(metadata) = fs::metadata(&target) {
            fs::set_permissions(&temp, metadata.permissions()).map_err(|e| e.to_string())?;
        }
        fs::rename(&temp, &target).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| format!("Failed to save image to {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn adjustments_reuse_owned_pixels_and_preserve_alpha() {
        let mut pixels = RgbaImage::new(2, 1);
        pixels.put_pixel(0, 0, Rgba([64, 32, 16, 128]));
        pixels.put_pixel(1, 0, Rgba([10, 20, 30, 0]));
        let allocation = pixels.as_ptr();
        let adjusted = apply_adjustments(pixels, 50.0, 0.0, 0.0, 0.0);
        assert_eq!(adjusted.as_ptr(), allocation);
        assert_eq!(adjusted.get_pixel(0, 0).0, [128, 64, 32, 128]);
        assert_eq!(adjusted.get_pixel(1, 0).0, [10, 20, 30, 0]);
    }

    #[test]
    fn hdr_exposure_and_color_sample_preserve_overbright_values() {
        let hdr = HdrBuffer {
            width: 1,
            height: 1,
            pixels: vec![[4.0, 1.0, 0.25, 1.0]],
        };
        let rendered = render_hdr_with_edits(
            &hdr,
            &ImageEdits {
                exposure: -50.0, // -2 EV -> [1.0, 0.25, 0.0625]
                ..Default::default()
            },
        );
        assert_eq!(rendered.get_pixel(0, 0)[0], 255);
        assert!(rendered.get_pixel(0, 0)[1] > 120 && rendered.get_pixel(0, 0)[1] < 150);
        let sample = ColorSample::from_hdr(hdr.pixels[0], [255, 255, 137, 255]);
        assert_eq!(sample.format(ColorFormat::Float), "4.000, 1.000, 0.250");
        assert_eq!(sample.format(ColorFormat::Hex), "#FFFF89");
    }

    #[test]
    fn histogram_counts_pixels() {
        let img = RgbaImage::from_pixel(10, 10, Rgba([100, 150, 200, 255]));
        let h = Histogram::from_rgba(&img);
        assert_eq!(h.r[100], 100);
        assert_eq!(h.g[150], 100);
        assert_eq!(h.b[200], 100);
        assert_eq!(h.max_count, 100);
    }

    #[test]
    fn crop_matches_display_after_geometry_and_repeated_crops() {
        let base = DynamicImage::ImageRgba8(RgbaImage::from_fn(16, 16, |x, y| {
            Rgba([x as u8, y as u8, 0, 255])
        }));
        for rotation in [0, 90, 180, 270] {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let mut edits = ImageEdits {
                        rotation,
                        flip_h,
                        flip_v,
                        crop_rect: Some([0.25, 0.25, 0.5, 0.5]),
                        ..Default::default()
                    };
                    let expected = apply_all_edits(&base, &edits).crop_imm(2, 2, 4, 4);
                    edits.add_crop([0.25, 0.25, 0.5, 0.5]);
                    assert_eq!(
                        apply_all_edits(&base, &edits).to_rgba8(),
                        expected.to_rgba8()
                    );
                    let expected = expected.crop_imm(1, 1, 2, 2);
                    edits.add_crop([0.25, 0.25, 0.5, 0.5]);
                    assert_eq!(
                        apply_all_edits(&base, &edits).to_rgba8(),
                        expected.to_rgba8()
                    );
                }
            }
        }
    }

    #[test]
    fn crop_matches_asymmetric_rotated_selection() {
        let base = DynamicImage::ImageRgba8(RgbaImage::from_fn(16, 8, |x, y| {
            Rgba([x as u8, y as u8, 0, 255])
        }));
        for rotation in [0, 90, 180, 270] {
            for flip_h in [false, true] {
                let mut edits = ImageEdits {
                    rotation,
                    flip_h,
                    ..Default::default()
                };
                let displayed = apply_all_edits(&base, &edits);
                let expected = displayed.crop_imm(
                    0,
                    displayed.height() / 4,
                    displayed.width() / 4,
                    displayed.height() / 2,
                );
                edits.add_crop([0.0, 0.25, 0.25, 0.5]);
                assert_eq!(
                    apply_all_edits(&base, &edits).to_rgba8(),
                    expected.to_rgba8()
                );
            }
        }
    }

    #[test]
    fn jpeg_adjustments_save_and_failed_encoding_preserves_original() {
        let dir = std::env::temp_dir().join(format!("omaview-save-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.jpg");
        let base = DynamicImage::new_rgb8(8, 8);
        let edits = ImageEdits {
            exposure: 25.0,
            ..Default::default()
        };
        save_image(&apply_all_edits(&base, &edits), &path).unwrap();
        assert_eq!(image::open(&path).unwrap().dimensions(), (8, 8));
        let unsupported = dir.join("photo.arw");
        std::fs::write(&unsupported, b"original RAW").unwrap();
        assert!(save_image(&base, &unsupported).is_err());
        assert_eq!(std::fs::read(&unsupported).unwrap(), b"original RAW");
        let failing = dir.join("photo.unknownext");
        std::fs::write(&failing, b"original bytes").unwrap();
        assert!(save_image(&base, &failing).is_err());
        assert_eq!(std::fs::read(&failing).unwrap(), b"original bytes");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_rotation_cycle() {
        let mut edits = ImageEdits::default();
        assert_eq!(edits.rotation, 0);

        edits.rotate_cw();
        assert_eq!(edits.rotation, 90);

        edits.rotate_cw();
        assert_eq!(edits.rotation, 180);

        edits.rotate_cw();
        assert_eq!(edits.rotation, 270);

        edits.rotate_cw();
        assert_eq!(edits.rotation, 0);

        edits.rotate_ccw();
        assert_eq!(edits.rotation, 270);

        edits.rotate_ccw();
        assert_eq!(edits.rotation, 180);
    }

    #[test]
    fn test_flip_toggles() {
        let mut edits = ImageEdits::default();
        assert!(!edits.flip_h);
        assert!(!edits.flip_v);

        edits.toggle_flip_h();
        assert!(edits.flip_h);

        edits.toggle_flip_v();
        assert!(edits.flip_v);

        edits.toggle_flip_h();
        assert!(!edits.flip_h);
    }

    #[test]
    fn test_apply_crop_and_rotate() {
        let mut img = RgbaImage::new(100, 50);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = Rgba([x as u8, y as u8, 128, 255]);
        }
        let dynamic = DynamicImage::ImageRgba8(img);

        let edits = ImageEdits {
            crop_rect: Some([0.0, 0.0, 0.5, 0.5]),
            rotation: 90,
            ..Default::default()
        };

        let result = apply_all_edits(&dynamic, &edits);
        let (w, h) = result.dimensions();
        assert_eq!(w, 25);
        assert_eq!(h, 50);
    }

    #[test]
    fn test_apply_adjustments() {
        let mut img = RgbaImage::new(10, 10);
        for pixel in img.pixels_mut() {
            *pixel = Rgba([128, 128, 128, 255]);
        }

        let adjusted = apply_adjustments(img.clone(), 50.0, 0.0, 0.0, 0.0);
        let px = adjusted.get_pixel(0, 0);
        assert!(px[0] > 200);
        assert!(px[1] > 200);
        assert!(px[2] > 200);
        assert_eq!(px[3], 255);
    }
}
