//! Unified FFmpeg / CLI / pure-Rust loader for extended image formats (JXL,
//! PSD, JP2, PFM, legacy rasters), animated images (GIF, APNG, WebP, JXL,
//! HEICS, AVIFS), and video playback / scrubbing / trimming.

use crate::image_loader::HdrBuffer;
use image::{AnimationDecoder, DynamicImage, Rgba, RgbaImage};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

pub const JXL_EXTENSIONS: &[&str] = &["jxl"];
pub const PSD_EXTENSIONS: &[&str] = &["psd", "psb"];
pub const JP2_EXTENSIONS: &[&str] = &["jp2", "j2k", "j2c", "jpx", "jpc", "pgx"];
pub const EXTRA_IMAGE_EXTENSIONS: &[&str] = &[
    "qoi", "tga", "icb", "vda", "vst", "hdr", "rgbe", "exr", "dds", "ff", "pnm", "pbm", "pgm",
    "ppm", "pam", "pfm", "pcx", "sgi", "rgb", "rgba", "bw", "dpx", "fits", "fit", "fts", "xbm",
    "xpm", "xwd", "wbmp", "ras", "sun", "vbn", "iff", "lbm", "ilbm", "deep", "apng", "bng",
];
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "flv", "wmv", "ts", "mts", "m2ts", "ogv", "3gp",
    "3g2",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    AnimatedImage,
    Video,
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub kind: MediaKind,
    pub duration_secs: f64,
    pub fps: f64,
    pub frame_count: usize,
    pub width: u32,
    pub height: u32,
    pub codec: String,
    pub has_audio: bool,
}

pub struct AnimationFrame {
    pub rgba: Arc<RgbaImage>,
    pub delay: Duration,
}

pub fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn is_video_file(path: &Path) -> bool {
    has_ext(path, VIDEO_EXTENSIONS)
}

pub fn is_jxl_image(path: &Path) -> bool {
    has_ext(path, JXL_EXTENSIONS) || is_jxl_magic(path)
}

fn is_jxl_magic(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut b = [0u8; 12];
    let n = f.read(&mut b).unwrap_or(0);
    if n >= 2 && b[0] == 0xFF && b[1] == 0x0A {
        return true;
    }
    n >= 12
        && b == [
            0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
        ]
}

pub fn is_psd_image(path: &Path) -> bool {
    if has_ext(path, PSD_EXTENSIONS) {
        return true;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut b = [0u8; 4];
    f.read_exact(&mut b).is_ok() && &b == b"8BPS"
}

pub fn is_pfm_image(path: &Path) -> bool {
    has_ext(path, &["pfm"])
}

pub fn is_hdr_extension(path: &Path) -> bool {
    has_ext(path, &["exr", "hdr", "rgbe", "pfm"])
}

pub fn is_ffmpeg_only_image(path: &Path) -> bool {
    has_ext(
        path,
        &[
            "psd", "psb", "jp2", "j2k", "j2c", "jpx", "jpc", "pgx", "pcx", "sgi", "rgb", "rgba",
            "bw", "dpx", "fits", "fit", "fts", "xbm", "xpm", "xwd", "wbmp", "ras", "sun", "vbn",
            "iff", "lbm", "ilbm", "deep", "pam", "apng",
        ],
    )
}

/// Fast container check for animated PNG (`acTL` chunk before `IDAT`).
pub fn is_animated_png(path: &Path) -> bool {
    if has_ext(path, &["apng"]) {
        return true;
    }
    if !has_ext(path, &["png"]) {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut sig = [0u8; 8];
    if f.read_exact(&mut sig).is_err() || &sig != b"\x89PNG\r\n\x1a\n" {
        return false;
    }
    let mut hdr = [0u8; 8];
    while f.read_exact(&mut hdr).is_ok() {
        let len = u32::from_be_bytes(hdr[0..4].try_into().unwrap()) as u64;
        let kind = &hdr[4..8];
        if kind == b"acTL" {
            return true;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return false;
        }
        use std::io::Seek;
        if f.seek(std::io::SeekFrom::Current((len + 4) as i64))
            .is_err()
        {
            return false;
        }
    }
    false
}

/// Fast RIFF container check for animated WebP (`ANIM` chunk / `VP8X` animation flag).
pub fn is_animated_webp(path: &Path) -> bool {
    if !has_ext(path, &["webp"]) {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 64];
    let n = f.read(&mut buf).unwrap_or(0);
    if n < 16 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WEBP" {
        return false;
    }
    if &buf[12..16] == b"VP8X" && n >= 21 && (buf[20] & 0x02) != 0 {
        return true;
    }
    buf[..n].windows(4).any(|w| w == b"ANIM")
}

pub fn is_possibly_animated(path: &Path) -> bool {
    has_ext(path, &["gif", "apng", "heics", "heifs", "avifs"])
        || is_animated_png(path)
        || is_animated_webp(path)
}

pub fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, s)
    } else {
        format!("{}:{:02}", m, s)
    }
}

fn parse_fps_ratio(s: &str) -> f64 {
    if let Some((num, den)) = s.split_once('/') {
        let n = num.trim().parse::<f64>().unwrap_or(0.0);
        let d = den.trim().parse::<f64>().unwrap_or(1.0);
        if d > 0.0 && n > 0.0 {
            return n / d;
        }
    }
    s.trim().parse::<f64>().unwrap_or(0.0)
}

/// Pure-Rust loader for Portable FloatMap (`.pfm`, `Pf`/`PF` linear float HDR).
pub fn load_pfm_as_hdr(path: &Path) -> Result<(DynamicImage, HdrBuffer), String> {
    let bytes = fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut pos = 0usize;
    let read_token = |data: &[u8], idx: &mut usize| -> Option<String> {
        while *idx < data.len() {
            let b = data[*idx];
            if b.is_ascii_whitespace() {
                *idx += 1;
            } else if b == b'#' {
                while *idx < data.len() && data[*idx] != b'\n' {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
        let start = *idx;
        while *idx < data.len() && !data[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
        if *idx == start {
            return None;
        }
        String::from_utf8(data[start..*idx].to_vec()).ok()
    };

    let magic = read_token(&bytes, &mut pos).ok_or("Invalid PFM header")?;
    let channels = match magic.as_str() {
        "PF" => 3usize,
        "Pf" => 1usize,
        _ => return Err("Unsupported PFM magic".into()),
    };
    let width: u32 = read_token(&bytes, &mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v| v > 0)
        .ok_or("Invalid PFM width")?;
    let height: u32 = read_token(&bytes, &mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v| v > 0)
        .ok_or("Invalid PFM height")?;
    let scale: f32 = read_token(&bytes, &mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or("Invalid PFM scale")?;
    if pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }

    let little_endian = scale < 0.0;
    let abs_scale = scale.abs().max(1e-6);
    let sample_count = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(channels))
        .ok_or("PFM size overflow")?;
    let data = bytes
        .get(pos..pos + sample_count * 4)
        .ok_or("Truncated PFM pixel data")?;

    let read_f = |idx: usize| -> f32 {
        let b: [u8; 4] = data[idx * 4..idx * 4 + 4].try_into().unwrap();
        let raw = if little_endian {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        };
        raw * abs_scale
    };

    let mut pixels = vec![[0.0f32; 4]; (width as usize) * (height as usize)];
    let mut rgba = RgbaImage::new(width, height);
    // PFM rows are stored bottom-to-top.
    for row in 0..height as usize {
        let dst_y = (height as usize - 1) - row;
        for x in 0..width as usize {
            let base = (row * width as usize + x) * channels;
            let (r, g, b) = if channels == 3 {
                (read_f(base), read_f(base + 1), read_f(base + 2))
            } else {
                let v = read_f(base);
                (v, v, v)
            };
            pixels[dst_y * width as usize + x] = [r, g, b, 1.0];
            rgba.put_pixel(
                x as u32,
                dst_y as u32,
                Rgba([
                    linear_to_srgb_u8(r),
                    linear_to_srgb_u8(g),
                    linear_to_srgb_u8(b),
                    255,
                ]),
            );
        }
    }

    Ok((
        DynamicImage::ImageRgba8(rgba),
        HdrBuffer {
            width,
            height,
            pixels,
        },
    ))
}

#[inline]
fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Decodes a still frame or image using `ffmpeg` into a `DynamicImage`.
pub fn load_ffmpeg_image(path: &Path) -> Result<DynamicImage, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("ffmpeg not available to decode {}: {e}", path.display()))?;
    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg failed for {}: {}",
            path.display(),
            stderr.trim()
        ));
    }
    image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png).map_err(|e| {
        format!(
            "Invalid decoded image from ffmpeg for {}: {e}",
            path.display()
        )
    })
}

fn load_via_magick(path: &Path) -> Result<DynamicImage, String> {
    let mut target = path.as_os_str().to_os_string();
    if is_psd_image(path) {
        target.push("[0]");
    }
    let output = Command::new("magick")
        .arg(&target)
        .args(["png:-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("magick failed to launch: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "magick failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .map_err(|e| format!("Failed reading magick output: {e}"))
}

pub fn load_jxl_as_dynamic_image(path: &Path) -> Result<DynamicImage, String> {
    // 1. Try ffmpeg (native libjxl support on Omarchy)
    if let Ok(img) = load_ffmpeg_image(path) {
        return Ok(img);
    }
    // 2. Try djxl to temp PNG
    let temp = std::env::temp_dir().join(format!(
        "omaview-jxl-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
    ));
    let djxl_res = Command::new("djxl")
        .arg(path)
        .arg(&temp)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Ok(st) = djxl_res
        && st.success()
        && temp.exists()
    {
        let res = image::open(&temp).map_err(|e| format!("Failed reading djxl PNG: {e}"));
        let _ = fs::remove_file(&temp);
        if res.is_ok() {
            return res;
        }
    }
    let _ = fs::remove_file(&temp);
    // 3. Fallback to ImageMagick
    load_via_magick(path)
}

pub fn load_extended_image(path: &Path) -> Result<DynamicImage, String> {
    if is_jxl_image(path) {
        return load_jxl_as_dynamic_image(path);
    }
    if let Ok(img) = load_ffmpeg_image(path) {
        return Ok(img);
    }
    load_via_magick(path)
}

/// Probes video or animated media metadata via `ffprobe` (or fast pure-Rust GIF scan).
pub fn probe_media(path: &Path) -> Option<MediaInfo> {
    if has_ext(path, &["gif"]) {
        if let Ok(file) = File::open(path)
            && let Ok(decoder) = image::codecs::gif::GifDecoder::new(BufReader::new(file))
        {
            let frames = decoder.into_frames().collect_frames().ok()?;
            if frames.len() > 1 {
                let total_ms: f64 = frames
                    .iter()
                    .map(|f| {
                        let (num, den) = f.delay().numer_denom_ms();
                        let ms = if den > 0 {
                            num as f64 / den as f64
                        } else {
                            100.0
                        };
                        if ms < 10.0 { 100.0 } else { ms }
                    })
                    .sum();
                let duration_secs = total_ms / 1000.0;
                let fps = if duration_secs > 0.0 {
                    frames.len() as f64 / duration_secs
                } else {
                    10.0
                };
                let (w, h) = frames[0].buffer().dimensions();
                return Some(MediaInfo {
                    kind: MediaKind::AnimatedImage,
                    duration_secs,
                    fps,
                    frame_count: frames.len(),
                    width: w,
                    height: h,
                    codec: "GIF".to_string(),
                    has_audio: false,
                });
            }
        }
        return None;
    }

    let is_vid = is_video_file(path);
    if !is_vid && !is_possibly_animated(path) {
        return None;
    }

    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height,avg_frame_rate,r_frame_rate,nb_frames,duration",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0.0f64;
    let mut frame_count = 0usize;
    let mut duration_secs = 0.0f64;
    let mut format_duration = 0.0f64;
    let mut codec = String::new();
    let mut has_audio = false;
    let mut current_is_video = false;

    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k {
            "codec_type" => {
                current_is_video = v == "video";
                if v == "audio" {
                    has_audio = true;
                }
            }
            "codec_name" if current_is_video && codec.is_empty() => {
                codec = v.to_ascii_uppercase();
            }
            "width" if current_is_video && width == 0 => {
                width = v.parse().unwrap_or(0);
            }
            "height" if current_is_video && height == 0 => {
                height = v.parse().unwrap_or(0);
            }
            "avg_frame_rate" | "r_frame_rate" if current_is_video && fps <= 0.0 => {
                let f = parse_fps_ratio(v);
                if f > 0.0 && f < 1000.0 {
                    fps = f;
                }
            }
            "nb_frames" if current_is_video && frame_count == 0 => {
                frame_count = v.parse().unwrap_or(0);
            }
            "duration" => {
                let d = v.parse::<f64>().unwrap_or(0.0);
                if current_is_video && duration_secs <= 0.0 && d > 0.0 {
                    duration_secs = d;
                } else if format_duration <= 0.0 && d > 0.0 {
                    format_duration = d;
                }
            }
            _ => {}
        }
    }

    if duration_secs <= 0.0 {
        duration_secs = format_duration;
    }
    if fps <= 0.0 {
        fps = if is_vid { 24.0 } else { 15.0 };
    }
    if frame_count == 0 && duration_secs > 0.0 {
        frame_count = (duration_secs * fps).round().max(1.0) as usize;
    }

    // Ignore single-frame still images reported as WebP/PNG/AVIF.
    // Note: FFmpeg reports codec_name=apng / webp_anim with N/A duration and nb_frames.
    let known_animated_codec =
        matches!(codec.as_str(), "APNG" | "WEBP_ANIM" | "GIF" | "JPEGXL_ANIM")
            || is_animated_png(path)
            || is_animated_webp(path);
    if !is_vid && !known_animated_codec && frame_count <= 1 && duration_secs <= 0.0 {
        return None;
    }

    Some(MediaInfo {
        kind: if is_vid {
            MediaKind::Video
        } else {
            MediaKind::AnimatedImage
        },
        duration_secs,
        fps,
        frame_count,
        width,
        height,
        codec: if codec.is_empty() {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("MEDIA")
                .to_ascii_uppercase()
        } else {
            codec
        },
        has_audio,
    })
}

/// Loads all frames for animated images (GIF via pure Rust; APNG/WebP/JXL/HEICS/AVIFS via ffmpeg).
pub fn decode_animated_frames(path: &Path) -> Result<Vec<AnimationFrame>, String> {
    if has_ext(path, &["gif"]) {
        let file = File::open(path).map_err(|e| format!("Cannot open GIF: {e}"))?;
        let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(file))
            .map_err(|e| format!("Cannot decode GIF: {e}"))?;
        let frames = decoder
            .into_frames()
            .collect_frames()
            .map_err(|e| format!("Cannot decode GIF frames: {e}"))?;
        let out: Vec<AnimationFrame> = frames
            .into_iter()
            .map(|f| {
                let (num, den) = f.delay().numer_denom_ms();
                let ms = if den > 0 {
                    (num as f64 / den as f64).round() as u64
                } else {
                    100
                };
                let delay = Duration::from_millis(if ms < 16 { 100 } else { ms });
                AnimationFrame {
                    rgba: Arc::new(f.into_buffer()),
                    delay,
                }
            })
            .collect();
        return Ok(out);
    }

    let info = probe_media(path).ok_or("Cannot probe animated image")?;
    if info.width == 0 || info.height == 0 {
        return Err("Invalid animated image dimensions".into());
    }
    // Cap decoded animation memory to stay snappy (~180 frames at max 1280px).
    let max_dim = 1280u32;
    let scale = (max_dim as f64 / info.width.max(info.height) as f64).min(1.0);
    let w = ((info.width as f64 * scale).round() as u32).max(1);
    let h = ((info.height as f64 * scale).round() as u32).max(1);
    let frame_bytes = (w as usize) * (h as usize) * 4;
    let max_frames = 180usize;

    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-vf",
            &format!("scale={w}:{h}"),
            "-frames:v",
            &max_frames.to_string(),
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg spawn failed: {e}"))?;

    let delay = Duration::from_secs_f64((1.0 / info.fps.max(1.0)).clamp(0.016, 2.0));
    let mut frames = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        loop {
            let mut buf = vec![0u8; frame_bytes];
            if stdout.read_exact(&mut buf).is_err() {
                break;
            }
            if let Some(img) = RgbaImage::from_raw(w, h, buf) {
                frames.push(AnimationFrame {
                    rgba: Arc::new(img),
                    delay,
                });
            }
        }
    }
    let _ = child.wait();
    if frames.is_empty() {
        return Err("No frames decoded from animated image".into());
    }
    Ok(frames)
}

/// Extracts a single video/animated frame at `time_secs`, optionally downscaled to `max_dim`.
pub fn decode_frame_at(
    path: &Path,
    time_secs: f64,
    max_dim: Option<u32>,
) -> Result<DynamicImage, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error"]);
    if time_secs > 0.001 {
        cmd.args(["-ss", &format!("{:.4}", time_secs)]);
    }
    cmd.arg("-i").arg(path).args(["-frames:v", "1"]);
    if let Some(max_d) = max_dim {
        cmd.args([
            "-vf",
            &format!(
                "scale='min({max_d},iw)':'min({max_d},ih)':force_original_aspect_ratio=decrease"
            ),
        ]);
    }
    cmd.args(["-f", "image2pipe", "-vcodec", "png", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("ffmpeg frame extract failed: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        // Retry from start if seeking past EOF on short clips
        if time_secs > 0.001 {
            return decode_frame_at(path, 0.0, max_dim);
        }
        return Err(format!(
            "ffmpeg frame extract error: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .map_err(|e| format!("Failed reading video frame PNG: {e}"))
}

/// Streaming video reader powered by `ffmpeg` rawvideo RGBA pipe.
pub struct VideoStream {
    child: Child,
    width: u32,
    height: u32,
}

impl VideoStream {
    pub fn open(
        path: &Path,
        start_secs: f64,
        src_w: u32,
        src_h: u32,
        max_dim: u32,
        speed: f64,
    ) -> Result<Self, String> {
        let scale = (max_dim as f64 / src_w.max(src_h).max(1) as f64).min(1.0);
        let width = ((src_w as f64 * scale).round() as u32).max(2) & !1;
        let height = ((src_h as f64 * scale).round() as u32).max(2) & !1;
        let mut vf = format!("scale={width}:{height}");
        if (speed - 1.0).abs() > 0.01 {
            vf = format!("setpts={}*PTS,{vf}", 1.0 / speed.clamp(0.1, 4.0));
        }
        let child = Command::new("ffmpeg")
            .args(["-v", "error"])
            .args(["-ss", &format!("{:.4}", start_secs.max(0.0))])
            .arg("-i")
            .arg(path)
            .args(["-vf", &vf, "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed starting video stream: {e}"))?;

        Ok(Self {
            child,
            width,
            height,
        })
    }

    pub fn next_frame(&mut self) -> Option<RgbaImage> {
        let frame_bytes = (self.width as usize) * (self.height as usize) * 4;
        let mut buf = vec![0u8; frame_bytes];
        let stdout = self.child.stdout.as_mut()?;
        stdout.read_exact(&mut buf).ok()?;
        RgbaImage::from_raw(self.width, self.height, buf)
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Optional headless audio playback synced via `ffplay`.
pub struct AudioPlayer {
    child: Option<Child>,
}

impl AudioPlayer {
    pub fn new() -> Self {
        Self { child: None }
    }

    pub fn play(&mut self, path: &Path, start_secs: f64, speed: f64) {
        self.stop();
        let mut cmd = Command::new("ffplay");
        cmd.args([
            "-nodisp",
            "-autoexit",
            "-loglevel",
            "quiet",
            "-ss",
            &format!("{:.4}", start_secs.max(0.0)),
        ]);
        if (speed - 1.0).abs() > 0.01 {
            cmd.args(["-af", &format!("atempo={:.3}", speed.clamp(0.5, 2.0))]);
        }
        cmd.arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        self.child = cmd.spawn().ok();
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Exports a trimmed video clip (`[start_secs, end_secs]`) via `ffmpeg`.
pub fn trim_video(
    input: &Path,
    output: &Path,
    start_secs: f64,
    end_secs: f64,
) -> Result<(), String> {
    if end_secs <= start_secs + 0.05 {
        return Err("Trim end must be after trim start".into());
    }
    let duration = end_secs - start_secs;
    // Fast lossless stream copy first
    let copy_res = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-ss",
            &format!("{:.4}", start_secs),
            "-i",
        ])
        .arg(input)
        .args(["-t", &format!("{:.4}", duration), "-c", "copy"])
        .arg(output)
        .output()
        .map_err(|e| format!("ffmpeg trim failed to launch: {e}"))?;

    if copy_res.status.success() && output.exists() {
        return Ok(());
    }

    // Fallback: accurate re-encode
    let enc_res = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-ss",
            &format!("{:.4}", start_secs),
            "-i",
        ])
        .arg(input)
        .args([
            "-t",
            &format!("{:.4}", duration),
            "-c:v",
            "libx264",
            "-crf",
            "20",
            "-preset",
            "fast",
            "-c:a",
            "aac",
        ])
        .arg(output)
        .output()
        .map_err(|e| format!("ffmpeg re-encode failed: {e}"))?;

    if enc_res.status.success() && output.exists() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg trim failed: {}",
            String::from_utf8_lossy(&enc_res.stderr).trim()
        ))
    }
}

pub fn default_trim_output_path(input: &Path) -> PathBuf {
    let parent = input.parent().unwrap_or_else(|| Path::new("."));
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    parent.join(format!("{stem}-trimmed.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_duration_helpers() {
        assert!(is_video_file(Path::new("movie.MP4")));
        assert!(is_video_file(Path::new("clip.mkv")));
        assert!(is_jxl_image(Path::new("pic.jxl")));
        assert!(is_psd_image(Path::new("layers.PSD")));
        assert!(is_pfm_image(Path::new("env.pfm")));
        assert_eq!(format_duration(0.0), "0:00");
        assert_eq!(format_duration(65.4), "1:05");
        assert_eq!(format_duration(3661.0), "1:01:01");
    }

    #[test]
    fn pfm_roundtrip_and_hdr_values() {
        let dir = std::env::temp_dir().join(format!("omaview-pfm-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("test.pfm");
        // 2x1 little-endian RGB PFM with values > 1.0
        let mut content = b"PF\n2 1\n-1.0\n".to_vec();
        for f in [2.5f32, 0.5, 0.25, 0.0, 1.5, 3.0] {
            content.extend_from_slice(&f.to_le_bytes());
        }
        fs::write(&path, content).unwrap();
        let (_, hdr) = load_pfm_as_hdr(&path).unwrap();
        assert_eq!((hdr.width, hdr.height), (2, 1));
        assert!((hdr.pixels[0][0] - 2.5).abs() < 1e-4);
        assert!((hdr.pixels[1][2] - 3.0).abs() < 1e-4);
        let _ = fs::remove_dir_all(&dir);
    }
}
