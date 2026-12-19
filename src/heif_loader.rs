use image::{DynamicImage, RgbaImage};
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub const HEIF_EXTENSIONS: &[&str] = &["heic", "heif", "hif", "heics", "heifs", "avif", "avifs"];

pub fn is_heif_image(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if HEIF_EXTENSIONS.contains(&lower.as_str()) {
            return true;
        }
    }

    // Fallback: check file header for ISOBMFF ftyp brand
    check_heif_magic(path)
}

pub fn is_heif_magic(header: &[u8]) -> bool {
    if header.len() < 12 {
        return false;
    }
    if &header[4..8] != b"ftyp" {
        return false;
    }

    let brand = &header[8..12];
    let is_known_brand = matches!(
        brand,
        b"heic"
            | b"heix"
            | b"heim"
            | b"heis"
            | b"mif1"
            | b"msf1"
            | b"hevc"
            | b"hevx"
            | b"avif"
            | b"avis"
            | b"miaf"
    );

    if is_known_brand {
        return true;
    }

    // Check compatible brands within first 64 bytes
    let scan_len = header.len().min(64);
    for window in header[8..scan_len].windows(4) {
        if matches!(
            window,
            b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif" | b"avis"
        ) {
            return true;
        }
    }

    false
}

fn check_heif_magic(path: &Path) -> bool {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut header = [0u8; 64];
    let n = file.read(&mut header).unwrap_or(0);
    if n >= 12 {
        is_heif_magic(&header[..n])
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Dynamic libheif FFI Bindings
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct HeifError {
    pub code: std::os::raw::c_int,
    pub subcode: std::os::raw::c_int,
    pub message: *const std::os::raw::c_char,
}

type HeifContextAllocFn = unsafe extern "C" fn() -> *mut std::ffi::c_void;
type HeifContextFreeFn = unsafe extern "C" fn(ctx: *mut std::ffi::c_void);
type HeifContextReadFromFileFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    filename: *const std::os::raw::c_char,
    options: *const std::ffi::c_void,
) -> HeifError;
type HeifContextGetPrimaryImageHandleFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    handle: *mut *mut std::ffi::c_void,
) -> HeifError;
type HeifImageHandleReleaseFn = unsafe extern "C" fn(handle: *mut std::ffi::c_void);
type HeifDecodeImageFn = unsafe extern "C" fn(
    handle: *const std::ffi::c_void,
    out_img: *mut *mut std::ffi::c_void,
    colorspace: std::os::raw::c_int,
    chroma: std::os::raw::c_int,
    options: *const std::ffi::c_void,
) -> HeifError;
type HeifImageReleaseFn = unsafe extern "C" fn(img: *mut std::ffi::c_void);
type HeifImageGetWidthFn = unsafe extern "C" fn(
    img: *const std::ffi::c_void,
    channel: std::os::raw::c_int,
) -> std::os::raw::c_int;
type HeifImageGetHeightFn = unsafe extern "C" fn(
    img: *const std::ffi::c_void,
    channel: std::os::raw::c_int,
) -> std::os::raw::c_int;
type HeifImageGetPlaneReadonlyFn = unsafe extern "C" fn(
    img: *const std::ffi::c_void,
    channel: std::os::raw::c_int,
    out_stride: *mut std::os::raw::c_int,
) -> *const u8;

struct LibHeifApi {
    _handle: *mut std::ffi::c_void,
    context_alloc: HeifContextAllocFn,
    context_free: HeifContextFreeFn,
    context_read_from_file: HeifContextReadFromFileFn,
    context_get_primary_image_handle: HeifContextGetPrimaryImageHandleFn,
    image_handle_release: HeifImageHandleReleaseFn,
    decode_image: HeifDecodeImageFn,
    image_release: HeifImageReleaseFn,
    image_get_width: HeifImageGetWidthFn,
    image_get_height: HeifImageGetHeightFn,
    image_get_plane_readonly: HeifImageGetPlaneReadonlyFn,
}

unsafe impl Send for LibHeifApi {}
unsafe impl Sync for LibHeifApi {}

static LIBHEIF_API: OnceLock<Option<LibHeifApi>> = OnceLock::new();

fn get_libheif_api() -> Option<&'static LibHeifApi> {
    LIBHEIF_API
        .get_or_init(|| {
            let lib_names = ["libheif.so.1", "libheif.so"];
            for name in lib_names {
                let c_name = match CString::new(name) {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                let handle = unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY) };
                if !handle.is_null() {
                    unsafe {
                        let alloc_sym = libc::dlsym(handle, c"heif_context_alloc".as_ptr());
                        let free_sym = libc::dlsym(handle, c"heif_context_free".as_ptr());
                        let read_sym = libc::dlsym(handle, c"heif_context_read_from_file".as_ptr());
                        let handle_sym =
                            libc::dlsym(handle, c"heif_context_get_primary_image_handle".as_ptr());
                        let handle_rel_sym =
                            libc::dlsym(handle, c"heif_image_handle_release".as_ptr());
                        let decode_sym = libc::dlsym(handle, c"heif_decode_image".as_ptr());
                        let img_rel_sym = libc::dlsym(handle, c"heif_image_release".as_ptr());
                        let get_w_sym = libc::dlsym(handle, c"heif_image_get_width".as_ptr());
                        let get_h_sym = libc::dlsym(handle, c"heif_image_get_height".as_ptr());
                        let get_plane_sym =
                            libc::dlsym(handle, c"heif_image_get_plane_readonly".as_ptr());

                        if !alloc_sym.is_null()
                            && !free_sym.is_null()
                            && !read_sym.is_null()
                            && !handle_sym.is_null()
                            && !handle_rel_sym.is_null()
                            && !decode_sym.is_null()
                            && !img_rel_sym.is_null()
                            && !get_w_sym.is_null()
                            && !get_h_sym.is_null()
                            && !get_plane_sym.is_null()
                        {
                            return Some(LibHeifApi {
                                _handle: handle,
                                context_alloc: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifContextAllocFn,
                                >(alloc_sym),
                                context_free: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifContextFreeFn,
                                >(free_sym),
                                context_read_from_file: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifContextReadFromFileFn,
                                >(read_sym),
                                context_get_primary_image_handle: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifContextGetPrimaryImageHandleFn,
                                >(
                                    handle_sym
                                ),
                                image_handle_release: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifImageHandleReleaseFn,
                                >(
                                    handle_rel_sym
                                ),
                                decode_image: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifDecodeImageFn,
                                >(decode_sym),
                                image_release: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifImageReleaseFn,
                                >(img_rel_sym),
                                image_get_width: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifImageGetWidthFn,
                                >(get_w_sym),
                                image_get_height: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifImageGetHeightFn,
                                >(get_h_sym),
                                image_get_plane_readonly: std::mem::transmute::<
                                    *mut std::ffi::c_void,
                                    HeifImageGetPlaneReadonlyFn,
                                >(
                                    get_plane_sym
                                ),
                            });
                        } else {
                            libc::dlclose(handle);
                        }
                    }
                }
            }
            None
        })
        .as_ref()
}

// ---------------------------------------------------------------------------
// Engine 1: Direct in-memory LibHeif Decoding
// ---------------------------------------------------------------------------

fn decode_via_libheif(path: &Path) -> Result<DynamicImage, String> {
    let api = get_libheif_api().ok_or_else(|| "libheif library not found".to_string())?;

    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|e| format!("Invalid path: {}", e))?;

    unsafe {
        let ctx = (api.context_alloc)();
        if ctx.is_null() {
            return Err("Failed to allocate libheif context".to_string());
        }

        struct CtxGuard<'a>(&'a LibHeifApi, *mut std::ffi::c_void);
        impl<'a> Drop for CtxGuard<'a> {
            fn drop(&mut self) {
                if !self.1.is_null() {
                    unsafe { (self.0.context_free)(self.1) };
                }
            }
        }
        let _ctx_guard = CtxGuard(api, ctx);

        let err = (api.context_read_from_file)(ctx, c_path.as_ptr(), std::ptr::null());
        if err.code != 0 {
            let msg = if !err.message.is_null() {
                CStr::from_ptr(err.message).to_string_lossy()
            } else {
                std::borrow::Cow::Borrowed("unknown read error")
            };
            return Err(format!("libheif read error (code {}): {}", err.code, msg));
        }

        let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
        let err = (api.context_get_primary_image_handle)(ctx, &mut handle);
        if err.code != 0 || handle.is_null() {
            let msg = if !err.message.is_null() {
                CStr::from_ptr(err.message).to_string_lossy()
            } else {
                std::borrow::Cow::Borrowed("unknown handle error")
            };
            return Err(format!(
                "libheif primary handle error (code {}): {}",
                err.code, msg
            ));
        }

        struct HandleGuard<'a>(&'a LibHeifApi, *mut std::ffi::c_void);
        impl<'a> Drop for HandleGuard<'a> {
            fn drop(&mut self) {
                if !self.1.is_null() {
                    unsafe { (self.0.image_handle_release)(self.1) };
                }
            }
        }
        let _handle_guard = HandleGuard(api, handle);

        let mut img: *mut std::ffi::c_void = std::ptr::null_mut();
        // 1 = heif_colorspace_RGB, 11 = heif_chroma_interleaved_RGBA
        let err = (api.decode_image)(handle, &mut img, 1, 11, std::ptr::null());
        if err.code != 0 || img.is_null() {
            let msg = if !err.message.is_null() {
                CStr::from_ptr(err.message).to_string_lossy()
            } else {
                std::borrow::Cow::Borrowed("unknown decode error")
            };
            return Err(format!("libheif decode error (code {}): {}", err.code, msg));
        }

        struct ImgGuard<'a>(&'a LibHeifApi, *mut std::ffi::c_void);
        impl<'a> Drop for ImgGuard<'a> {
            fn drop(&mut self) {
                if !self.1.is_null() {
                    unsafe { (self.0.image_release)(self.1) };
                }
            }
        }
        let _img_guard = ImgGuard(api, img);

        // 10 = heif_channel_interleaved
        let width = (api.image_get_width)(img, 10);
        let height = (api.image_get_height)(img, 10);
        if width <= 0 || height <= 0 {
            return Err(format!(
                "Invalid HEIF image dimensions: {}x{}",
                width, height
            ));
        }

        let mut stride: std::os::raw::c_int = 0;
        let plane = (api.image_get_plane_readonly)(img, 10, &mut stride);
        if plane.is_null() || stride <= 0 {
            return Err("Failed to obtain decoded HEIF pixel plane".to_string());
        }

        let width = width as u32;
        let height = height as u32;
        let row_bytes = (width as usize) * 4;
        let stride = stride as usize;

        let buffer = if stride == row_bytes {
            let total = row_bytes * (height as usize);
            std::slice::from_raw_parts(plane, total).to_vec()
        } else {
            let mut buf = Vec::with_capacity(row_bytes * (height as usize));
            for y in 0..(height as usize) {
                let row_ptr = plane.add(y * stride);
                let row = std::slice::from_raw_parts(row_ptr, row_bytes);
                buf.extend_from_slice(row);
            }
            buf
        };

        let rgba = RgbaImage::from_raw(width, height, buffer)
            .ok_or_else(|| "Failed to construct RGBA image from HEIF buffer".to_string())?;

        Ok(DynamicImage::ImageRgba8(rgba))
    }
}

// ---------------------------------------------------------------------------
// Engine 2: CLI Subprocess Fallback (heif-convert, heif-dec, magick, ffmpeg)
// ---------------------------------------------------------------------------

static NEXT_CLI_ID: AtomicU64 = AtomicU64::new(0);

fn unique_temp_path(ext: &str) -> PathBuf {
    let id = NEXT_CLI_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "omaview-heif-{}-{}.{}",
        std::process::id(),
        id,
        ext
    ))
}

fn decode_via_cli(path: &Path) -> Result<DynamicImage, String> {
    let temp_out = unique_temp_path("png");

    // 1. Try heif-convert / heif-dec
    for bin in &["heif-convert", "heif-dec"] {
        let status = Command::new(bin).arg(path).arg(&temp_out).output();
        if let Ok(output) = status
            && output.status.success()
            && temp_out.is_file()
            && let Ok(img) = image::open(&temp_out)
        {
            let _ = fs::remove_file(&temp_out);
            return Ok(img);
        }
        let _ = fs::remove_file(&temp_out);
    }

    // 2. Try ImageMagick
    let status_magick = Command::new("magick").arg(path).arg(&temp_out).output();
    if let Ok(output) = status_magick
        && output.status.success()
        && temp_out.is_file()
        && let Ok(img) = image::open(&temp_out)
    {
        let _ = fs::remove_file(&temp_out);
        return Ok(img);
    }
    let _ = fs::remove_file(&temp_out);

    // 3. Try ffmpeg
    let status_ffmpeg = Command::new("ffmpeg")
        .arg("-y")
        .arg("-i")
        .arg(path)
        .arg(&temp_out)
        .output();
    if let Ok(output) = status_ffmpeg
        && output.status.success()
        && temp_out.is_file()
        && let Ok(img) = image::open(&temp_out)
    {
        let _ = fs::remove_file(&temp_out);
        return Ok(img);
    }
    let _ = fs::remove_file(&temp_out);

    Err(format!(
        "Failed to decode HEIF image through all available decoders: {}",
        path.display()
    ))
}

// ---------------------------------------------------------------------------
// Unified Public Loader
// ---------------------------------------------------------------------------

pub fn load_heif_as_dynamic_image(path: &Path) -> Result<DynamicImage, String> {
    decode_via_libheif(path).or_else(|_| decode_via_cli(path))
}

// ---------------------------------------------------------------------------
// Saving / Exporting HEIF
// ---------------------------------------------------------------------------

pub fn save_heif_image(img: &DynamicImage, path: &Path) -> Result<(), String> {
    let temp_png = unique_temp_path("png");
    let temp_heic = unique_temp_path("heic");

    img.save_with_format(&temp_png, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to create intermediate PNG: {e}"))?;

    // Try heif-enc first
    let res_enc = Command::new("heif-enc")
        .arg("-q")
        .arg("92")
        .arg("-o")
        .arg(&temp_heic)
        .arg(&temp_png)
        .output();

    let mut success = false;
    if let Ok(output) = res_enc
        && output.status.success()
        && temp_heic.is_file()
    {
        success = true;
    }

    // Try magick fallback if heif-enc failed
    if !success {
        let res_magick = Command::new("magick")
            .arg(&temp_png)
            .arg(&temp_heic)
            .output();
        if let Ok(output) = res_magick
            && output.status.success()
            && temp_heic.is_file()
        {
            success = true;
        }
    }

    let _ = fs::remove_file(&temp_png);

    if success {
        fs::rename(&temp_heic, path)
            .map_err(|e| format!("Failed to move encoded HEIF to {}: {e}", path.display()))?;
        Ok(())
    } else {
        let _ = fs::remove_file(&temp_heic);
        Err(format!(
            "Failed to encode HEIF image to {}: heif-enc and magick both failed",
            path.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_heif_image_extensions() {
        assert!(is_heif_image(Path::new("photo.heic")));
        assert!(is_heif_image(Path::new("photo.HEIC")));
        assert!(is_heif_image(Path::new("photo.heif")));
        assert!(is_heif_image(Path::new("photo.HEIF")));
        assert!(is_heif_image(Path::new("photo.hif")));
        assert!(is_heif_image(Path::new("photo.HIF")));
        assert!(is_heif_image(Path::new("photo.avif")));
        assert!(is_heif_image(Path::new("photo.AVIF")));
        assert!(is_heif_image(Path::new("photo.heics")));
        assert!(!is_heif_image(Path::new("photo.jpg")));
        assert!(!is_heif_image(Path::new("photo.png")));
        assert!(!is_heif_image(Path::new("photo.arw")));
    }

    #[test]
    fn test_is_heif_magic() {
        // Construct valid ISOBMFF ftyp heic header
        let mut header = vec![0u8; 32];
        header[3] = 24; // box size
        header[4..8].copy_from_slice(b"ftyp");
        header[8..12].copy_from_slice(b"heic");
        assert!(is_heif_magic(&header));

        header[8..12].copy_from_slice(b"mif1");
        assert!(is_heif_magic(&header));

        header[8..12].copy_from_slice(b"avif");
        assert!(is_heif_magic(&header));

        // Invalid headers
        assert!(!is_heif_magic(b""));
        assert!(!is_heif_magic(b"RIFF....WEBP"));
        assert!(!is_heif_magic(&[0xff, 0xd8, 0xff, 0xe0]));
    }

    #[test]
    fn test_decode_exif_heic_sample() {
        let sample = Path::new(
            "/home/sr/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/kamadak-exif-0.6.1/tests/exif.heic",
        );
        if !sample.exists() {
            return;
        }

        let decoded = load_heif_as_dynamic_image(sample);
        assert!(
            decoded.is_ok(),
            "Failed to decode sample: {:?}",
            decoded.err()
        );
        let img = decoded.unwrap();
        assert_eq!(img.width(), 64);
        assert_eq!(img.height(), 64);
    }

    #[test]
    fn test_heif_save_roundtrip() {
        let temp_dir = std::env::temp_dir();
        let target_heic = temp_dir.join(format!("test_roundtrip_{}.heic", std::process::id()));

        let original = DynamicImage::new_rgba8(32, 32);
        let save_res = save_heif_image(&original, &target_heic);
        assert!(save_res.is_ok(), "Saving HEIF failed: {:?}", save_res.err());
        assert!(target_heic.exists());

        let decoded = load_heif_as_dynamic_image(&target_heic);
        assert!(
            decoded.is_ok(),
            "Failed to decode back saved HEIF: {:?}",
            decoded.err()
        );
        let img = decoded.unwrap();
        assert_eq!(img.width(), 32);
        assert_eq!(img.height(), 32);

        // Also verify .hif loading from the same data
        let target_hif = temp_dir.join(format!("test_roundtrip_{}.hif", std::process::id()));
        let _ = fs::copy(&target_heic, &target_hif);
        let decoded_hif = load_heif_as_dynamic_image(&target_hif);
        assert!(decoded_hif.is_ok(), "Failed to decode .hif file");
        let hif_img = decoded_hif.unwrap();
        assert_eq!((hif_img.width(), hif_img.height()), (32, 32));

        let _ = fs::remove_file(target_heic);
        let _ = fs::remove_file(target_hif);
    }
}
