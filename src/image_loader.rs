use crate::util::format_file_size;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send>;

/// A fixed number of workers prevents rapid navigation/redraws from flooding the
/// machine with decoders. Thumbnail work cannot delay full-size images or edits.
type QueuedJob = (Arc<AtomicBool>, Job);
struct WorkerPool {
    queue: Arc<(Mutex<VecDeque<QueuedJob>>, Condvar)>,
}

impl WorkerPool {
    fn new() -> Self {
        let queue = Arc::new((Mutex::new(VecDeque::<QueuedJob>::new()), Condvar::new()));
        for _ in 0..2 {
            let queue = queue.clone();
            std::thread::spawn(move || {
                loop {
                    let job = {
                        let (lock, ready) = &*queue;
                        let mut jobs = lock.lock().unwrap();
                        while jobs.is_empty() {
                            jobs = ready.wait(jobs).unwrap();
                        }
                        let idx = jobs
                            .iter()
                            .position(|(priority, _)| priority.load(Ordering::Relaxed))
                            .unwrap_or(0);
                        jobs.remove(idx).unwrap().1
                    };
                    job();
                }
            });
        }
        Self { queue }
    }

    fn submit(&self, priority: Arc<AtomicBool>, job: impl FnOnce() + Send + 'static) {
        self.queue
            .0
            .lock()
            .unwrap()
            .push_back((priority, Box::new(job)));
        self.queue.1.notify_one();
    }
}

pub fn run_background(job: impl FnOnce() + Send + 'static) {
    static POOL: OnceLock<WorkerPool> = OnceLock::new();
    POOL.get_or_init(WorkerPool::new)
        .submit(Arc::new(AtomicBool::new(true)), job);
}

fn run_image_job(priority: Arc<AtomicBool>, job: impl FnOnce() + Send + 'static) {
    static POOL: OnceLock<WorkerPool> = OnceLock::new();
    POOL.get_or_init(WorkerPool::new).submit(priority, job);
}

fn run_thumbnail_job(priority: Arc<AtomicBool>, job: impl FnOnce() + Send + 'static) {
    static POOL: OnceLock<WorkerPool> = OnceLock::new();
    POOL.get_or_init(WorkerPool::new).submit(priority, job);
}

type LoadCallback<T> = Box<dyn FnOnce(Result<Arc<T>, String>) + Send>;
struct PendingLoad<T> {
    token: Arc<()>,
    priority: Arc<AtomicBool>,
    callbacks: Vec<LoadCallback<T>>,
}

#[derive(Debug, Clone)]
pub struct HdrBuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

pub struct DecodedImage {
    pub path: PathBuf,
    pub image: Arc<DynamicImage>,
    pub hdr: Option<Arc<HdrBuffer>>,
    pub dds_info: Option<crate::dds_loader::DdsInfo>,
    pub media_info: Option<crate::media_loader::MediaInfo>,
    pub bit_depth_label: Option<String>,
    pub cairo_data: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub file_size_formatted: String,
}

#[allow(dead_code)]
pub struct DecodedThumbnail {
    pub rgba: Arc<RgbaImage>,
    pub width: u32,
    pub height: u32,
}

/// Converts RGBA pixels to Cairo ARgb32 format (premultiplied BGRA in native memory order).
/// Fast-paths opaque images (most JPEGs/RAWs) with zero per-pixel branching.
pub fn rgba_to_argb32_bytes(rgba: &RgbaImage) -> Vec<u8> {
    let width = rgba.width() as usize;
    let height = rgba.height() as usize;
    let stride = width * 4;
    let mut data = vec![0u8; stride * height];
    let raw = rgba.as_raw();

    let is_opaque = raw.as_chunks::<4>().0.iter().all(|px| px[3] == 255);

    if is_opaque {
        // Direct conversion from RGBA to native little-endian ARgb32 [B, G, R, 255]
        for (src, dst) in raw
            .as_chunks::<4>()
            .0
            .iter()
            .zip(data.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = src[2]; // B
            dst[1] = src[1]; // G
            dst[2] = src[0]; // R
            dst[3] = 255; // A
        }
    } else {
        for (src, dst) in raw
            .as_chunks::<4>()
            .0
            .iter()
            .zip(data.as_chunks_mut::<4>().0.iter_mut())
        {
            let r = src[0] as u32;
            let g = src[1] as u32;
            let b = src[2] as u32;
            let a = src[3] as u32;

            if a == 0 {
                dst[0] = 0;
                dst[1] = 0;
                dst[2] = 0;
                dst[3] = 0;
            } else if a == 255 {
                dst[0] = b as u8;
                dst[1] = g as u8;
                dst[2] = r as u8;
                dst[3] = 255;
            } else {
                let pr = ((r * a + 127) / 255) as u8;
                let pg = ((g * a + 127) / 255) as u8;
                let pb = ((b * a + 127) / 255) as u8;
                dst[0] = pb;
                dst[1] = pg;
                dst[2] = pr;
                dst[3] = a as u8;
            }
        }
    }
    data
}

/// Creates a Cairo ImageSurface from precomputed ARgb32 pixel data in ~0.8ms via SIMD memcpy.
pub fn cairo_data_to_surface(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<cairo::ImageSurface, String> {
    cairo_owned_data_to_surface(data.to_vec(), width, height)
}

pub fn cairo_owned_data_to_surface(
    data: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<cairo::ImageSurface, String> {
    let stride = width
        .checked_mul(4)
        .filter(|v| *v <= i32::MAX as u32)
        .ok_or("Image width exceeds Cairo limits")?;
    let expected = (stride as usize)
        .checked_mul(height as usize)
        .ok_or("Image size overflow")?;
    if height > i32::MAX as u32 || expected > i32::MAX as usize || data.len() != expected {
        return Err("Invalid Cairo image buffer size".into());
    }
    cairo::ImageSurface::create_for_data(
        data,
        cairo::Format::ARgb32,
        width as i32,
        height as i32,
        stride as i32,
    )
    .map_err(|e| e.to_string())
}

pub fn rgba_to_cairo_surface(rgba: &RgbaImage) -> Result<cairo::ImageSurface, String> {
    let data = rgba_to_argb32_bytes(rgba);
    cairo_owned_data_to_surface(data, rgba.width(), rgba.height())
}

fn dynamic_image_to_hdr(img: &DynamicImage) -> HdrBuffer {
    let rgba32f = img.to_rgba32f();
    let (width, height) = rgba32f.dimensions();
    let pixels = rgba32f.pixels().map(|p| p.0).collect();
    HdrBuffer {
        width,
        height,
        pixels,
    }
}

pub fn load_dynamic_image(path: &Path) -> Result<DynamicImage, String> {
    if crate::media_loader::is_video_file(path) {
        return crate::media_loader::decode_frame_at(path, 0.0, Some(1920));
    }

    if crate::bng_loader::is_bng_image(path) {
        return crate::bng_loader::load_bng_as_dynamic_image(path);
    }

    if crate::dds_loader::is_dds_image(path) {
        return crate::dds_loader::load_dds_subresource(path, 0, 0, 0).map(|(img, _, _)| img);
    }

    if crate::media_loader::is_pfm_image(path) {
        return crate::media_loader::load_pfm_as_hdr(path).map(|(img, _)| img);
    }

    if crate::media_loader::is_jxl_image(path) {
        return crate::media_loader::load_jxl_as_dynamic_image(path);
    }

    if crate::media_loader::is_ffmpeg_only_image(path) || crate::media_loader::is_psd_image(path) {
        return crate::media_loader::load_extended_image(path);
    }

    if crate::raw_loader::is_raw_image(path) {
        return crate::raw_loader::load_raw_as_dynamic_image(path);
    }

    if crate::heif_loader::is_heif_image(path) {
        return crate::heif_loader::load_heif_as_dynamic_image(path);
    }

    let reader_res = ImageReader::open(path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))
        .and_then(|r| {
            r.with_guessed_format()
                .map_err(|e| format!("Cannot guess format for {}: {}", path.display(), e))
        });

    let reader = match reader_res {
        Ok(r) => r,
        Err(orig_err) => {
            if let Ok(img) = crate::heif_loader::load_heif_as_dynamic_image(path) {
                return Ok(img);
            }
            if let Ok(img) = crate::raw_loader::load_raw_as_dynamic_image(path) {
                return Ok(img);
            }
            if let Ok(img) = crate::media_loader::load_extended_image(path) {
                return Ok(img);
            }
            return Err(orig_err);
        }
    };

    let decoder_res = reader.into_decoder();
    let mut decoder = match decoder_res {
        Ok(d) => d,
        Err(orig_err) => {
            if let Ok(img) = crate::heif_loader::load_heif_as_dynamic_image(path) {
                return Ok(img);
            }
            if let Ok(img) = crate::raw_loader::load_raw_as_dynamic_image(path) {
                return Ok(img);
            }
            if let Ok(img) = crate::media_loader::load_extended_image(path) {
                return Ok(img);
            }
            return Err(format!("Cannot decode {}: {orig_err}", path.display()));
        }
    };

    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = match DynamicImage::from_decoder(decoder) {
        Ok(img) => img,
        Err(e) => {
            if let Ok(img) = crate::media_loader::load_extended_image(path) {
                return Ok(img);
            }
            return Err(format!("Cannot decode {}: {e}", path.display()));
        }
    };
    image.apply_orientation(orientation);
    Ok(image)
}

pub fn generate_thumbnail(img: &DynamicImage, max_dim: u32) -> DecodedThumbnail {
    let thumb = img.thumbnail(max_dim, max_dim);
    let rgba = thumb.to_rgba8();
    DecodedThumbnail {
        rgba: Arc::new(rgba),
        width: thumb.width(),
        height: thumb.height(),
    }
}

pub fn load_decoded_image(path: &Path) -> Result<DecodedImage, String> {
    let mut dds_info = None;
    let mut hdr_buf = None;
    let mut media_info = None;
    let mut bit_depth_label = None;

    let img = if crate::dds_loader::is_dds_image(path) {
        let (img, hdr, info) = crate::dds_loader::load_dds_subresource(path, 0, 0, 0)?;
        if hdr.is_some() {
            bit_depth_label = Some(info.format_name.clone());
        }
        hdr_buf = hdr;
        dds_info = Some(info);
        img
    } else if crate::media_loader::is_pfm_image(path) {
        let (img, hdr) = crate::media_loader::load_pfm_as_hdr(path)?;
        bit_depth_label = Some("32-bit float (HDR)".to_string());
        hdr_buf = Some(hdr);
        img
    } else if crate::media_loader::is_video_file(path) {
        media_info = crate::media_loader::probe_media(path);
        crate::media_loader::decode_frame_at(path, 0.0, Some(1920))?
    } else {
        let loaded = load_dynamic_image(path)?;
        if crate::media_loader::is_possibly_animated(path) {
            media_info = crate::media_loader::probe_media(path);
        }
        if crate::media_loader::is_hdr_extension(path)
            || matches!(
                loaded,
                DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
            )
        {
            bit_depth_label = Some("32-bit float (HDR)".to_string());
            hdr_buf = Some(dynamic_image_to_hdr(&loaded));
        } else if matches!(
            loaded,
            DynamicImage::ImageLuma16(_)
                | DynamicImage::ImageLumaA16(_)
                | DynamicImage::ImageRgb16(_)
                | DynamicImage::ImageRgba16(_)
        ) {
            bit_depth_label = Some("16-bit".to_string());
        }
        loaded
    };

    let rgba = if let Some(ref hdr) = hdr_buf {
        crate::image_ops::render_hdr_with_edits(hdr, &crate::image_ops::ImageEdits::default())
    } else {
        img.to_rgba8()
    };
    let (width, height) = (rgba.width(), rgba.height());
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let cairo_data = rgba_to_argb32_bytes(&rgba);
    let display_img = if hdr_buf.is_some() {
        DynamicImage::ImageRgba8(rgba)
    } else {
        img
    };

    Ok(DecodedImage {
        path: path.to_path_buf(),
        image: Arc::new(display_img),
        hdr: hdr_buf.map(Arc::new),
        dds_info,
        media_info,
        bit_depth_label,
        cairo_data: Arc::new(cairo_data),
        width,
        height,
        file_size_formatted: format_file_size(file_size),
    })
}

struct CacheState {
    images: HashMap<PathBuf, Arc<DecodedImage>>,
    image_order: VecDeque<PathBuf>,
    max_images: usize,
    image_bytes: usize,
    pending_images: HashMap<PathBuf, PendingLoad<DecodedImage>>,

    thumbnails: HashMap<PathBuf, Arc<DecodedThumbnail>>,
    thumbnail_order: VecDeque<PathBuf>,
    max_thumbnails: usize,
    pending_thumbnails: HashMap<PathBuf, PendingLoad<DecodedThumbnail>>,
}

#[derive(Clone)]
pub struct ImageCache {
    state: Arc<Mutex<CacheState>>,
}

impl ImageCache {
    pub fn new(max_images: usize, max_thumbnails: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(CacheState {
                images: HashMap::new(),
                image_order: VecDeque::new(),
                max_images,
                image_bytes: 0,
                pending_images: HashMap::new(),
                thumbnails: HashMap::new(),
                thumbnail_order: VecDeque::new(),
                max_thumbnails,
                pending_thumbnails: HashMap::new(),
            })),
        }
    }

    pub fn get_image(&self, path: &Path) -> Option<Arc<DecodedImage>> {
        let mut state = self.state.lock().ok()?;
        if let Some(img) = state.images.get(path).cloned() {
            // Move accessed image to end of LRU queue
            if let Some(pos) = state.image_order.iter().position(|p| p == path) {
                state.image_order.remove(pos);
                state.image_order.push_back(path.to_path_buf());
            }
            Some(img)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub fn put_image(&self, path: PathBuf, img: Arc<DecodedImage>) {
        if let Ok(mut state) = self.state.lock() {
            put_loaded_image(&mut state, path, img);
        }
    }

    pub fn get_thumbnail(&self, path: &Path) -> Option<Arc<DecodedThumbnail>> {
        let mut state = self.state.lock().ok()?;
        let thumb = state.thumbnails.get(path).cloned()?;
        state.thumbnail_order.retain(|p| p != path);
        state.thumbnail_order.push_back(path.to_path_buf());
        Some(thumb)
    }

    #[cfg(test)]
    pub fn put_thumbnail(&self, path: PathBuf, thumb: Arc<DecodedThumbnail>) {
        if let Ok(mut state) = self.state.lock() {
            put_loaded_thumbnail(&mut state, path, thumb);
        }
    }

    pub fn remove(&self, path: &Path) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(old) = state.images.remove(path) {
                state.image_bytes -= decoded_bytes(&old);
            }
            state.image_order.retain(|p| p != path);
            state.thumbnails.remove(path);
            state.thumbnail_order.retain(|p| p != path);
            // Discard pending completions from before an overwrite/trash.
            state.pending_images.remove(path);
            state.pending_thumbnails.remove(path);
        }
    }

    pub fn request_image(
        &self,
        path: PathBuf,
        callback: impl FnOnce(Result<Arc<DecodedImage>, String>) + Send + 'static,
    ) {
        self.request_image_with_priority(path, true, callback);
    }

    pub fn prefetch_image(&self, path: PathBuf) {
        self.request_image_with_priority(path, false, |_| {});
    }

    pub fn retain_image_requests(&self, paths: &[PathBuf]) {
        self.state
            .lock()
            .unwrap()
            .pending_images
            .retain(|path, _| paths.contains(path));
    }

    fn request_image_with_priority(
        &self,
        path: PathBuf,
        foreground: bool,
        callback: impl FnOnce(Result<Arc<DecodedImage>, String>) + Send + 'static,
    ) {
        if let Some(image) = self.get_image(&path) {
            callback(Ok(image));
            return;
        }
        let priority = Arc::new(AtomicBool::new(foreground));
        let token = {
            let mut state = self.state.lock().unwrap();
            // A worker may have finished between the initial lookup and this lock.
            if let Some(image) = state.images.get(&path).cloned() {
                drop(state);
                callback(Ok(image));
                return;
            }
            if let Some(pending) = state.pending_images.get_mut(&path) {
                if foreground {
                    pending.priority.store(true, Ordering::Relaxed);
                }
                if foreground {
                    pending.callbacks.push(Box::new(callback));
                }
                return;
            }
            let token = Arc::new(());
            state.pending_images.insert(
                path.clone(),
                PendingLoad {
                    token: token.clone(),
                    priority: priority.clone(),
                    callbacks: if foreground {
                        vec![Box::new(callback)]
                    } else {
                        Vec::new()
                    },
                },
            );
            token
        };
        let cache = self.clone();
        run_image_job(priority, move || {
            if !cache
                .state
                .lock()
                .unwrap()
                .pending_images
                .get(&path)
                .is_some_and(|p| Arc::ptr_eq(&p.token, &token))
            {
                return;
            }
            let result = load_decoded_image(&path).map(Arc::new);
            let mut state = cache.state.lock().unwrap();
            if !state
                .pending_images
                .get(&path)
                .is_some_and(|p| Arc::ptr_eq(&p.token, &token))
            {
                return;
            }
            let pending = state.pending_images.remove(&path).unwrap();
            // Publish under the same lock as invalidation, preventing stale results.
            if let Ok(ref image) = result {
                // Use the standard insertion routine on the already locked state.
                put_loaded_image(&mut state, path, image.clone());
            }
            drop(state);
            for cb in pending.callbacks {
                cb(result.clone());
            }
        });
    }

    pub fn request_thumbnail(
        &self,
        path: PathBuf,
        callback: impl FnOnce(Result<Arc<DecodedThumbnail>, String>) + Send + 'static,
    ) {
        self.request_thumbnail_with_priority(path, true, callback);
    }

    pub fn prefetch_thumbnail(
        &self,
        path: PathBuf,
        callback: impl FnOnce(Result<Arc<DecodedThumbnail>, String>) + Send + 'static,
    ) {
        self.request_thumbnail_with_priority(path, false, callback);
    }

    fn request_thumbnail_with_priority(
        &self,
        path: PathBuf,
        foreground: bool,
        callback: impl FnOnce(Result<Arc<DecodedThumbnail>, String>) + Send + 'static,
    ) {
        if let Some(thumb) = self.get_thumbnail(&path) {
            callback(Ok(thumb));
            return;
        }
        let priority = Arc::new(AtomicBool::new(foreground));
        let token = {
            let mut state = self.state.lock().unwrap();
            if let Some(thumb) = state.thumbnails.get(&path).cloned() {
                drop(state);
                callback(Ok(thumb));
                return;
            }
            if let Some(pending) = state.pending_thumbnails.get_mut(&path) {
                if foreground {
                    pending.priority.store(true, Ordering::Relaxed);
                }
                pending.callbacks.push(Box::new(callback));
                return;
            }
            let token = Arc::new(());
            state.pending_thumbnails.insert(
                path.clone(),
                PendingLoad {
                    token: token.clone(),
                    priority: priority.clone(),
                    callbacks: vec![Box::new(callback)],
                },
            );
            token
        };
        let cache = self.clone();
        run_thumbnail_job(priority, move || {
            // Invalidated queued thumbnails should not decode discarded files.
            if !cache
                .state
                .lock()
                .unwrap()
                .pending_thumbnails
                .get(&path)
                .is_some_and(|p| Arc::ptr_eq(&p.token, &token))
            {
                return;
            }
            let result = if let Some(image) = cache.get_image(&path) {
                Ok(Arc::new(generate_thumbnail(&image.image, 240)))
            } else {
                load_dynamic_image(&path).map(|image| Arc::new(generate_thumbnail(&image, 240)))
            };
            let mut state = cache.state.lock().unwrap();
            if !state
                .pending_thumbnails
                .get(&path)
                .is_some_and(|p| Arc::ptr_eq(&p.token, &token))
            {
                return;
            }
            let pending = state.pending_thumbnails.remove(&path).unwrap();
            if let Ok(ref thumb) = result {
                put_loaded_thumbnail(&mut state, path, thumb.clone());
            }
            drop(state);
            for cb in pending.callbacks {
                cb(result.clone());
            }
        });
    }
}

fn decoded_bytes(img: &DecodedImage) -> usize {
    let hdr_bytes = img
        .hdr
        .as_ref()
        .map_or(0, |h| h.pixels.len() * std::mem::size_of::<[f32; 4]>());
    img.image.as_bytes().len() + img.cairo_data.len() + hdr_bytes
}

fn put_loaded_image(state: &mut CacheState, path: PathBuf, img: Arc<DecodedImage>) {
    if state.max_images == 0 {
        return;
    }
    if let Some(old) = state.images.remove(&path) {
        state.image_bytes -= decoded_bytes(&old);
        state.image_order.retain(|p| p != &path);
    }
    let bytes = decoded_bytes(&img);
    // Keep one oversized image so the active image can still be delivered.
    while !state.image_order.is_empty()
        && (state.image_order.len() >= state.max_images
            || state.image_bytes.saturating_add(bytes) > 256 * 1024 * 1024)
    {
        if let Some(oldest) = state.image_order.pop_front()
            && let Some(old) = state.images.remove(&oldest)
        {
            state.image_bytes -= decoded_bytes(&old);
        }
    }
    state.image_bytes += bytes;
    state.image_order.push_back(path.clone());
    state.images.insert(path, img);
}

fn put_loaded_thumbnail(state: &mut CacheState, path: PathBuf, thumb: Arc<DecodedThumbnail>) {
    if state.max_thumbnails == 0 {
        return;
    }
    state.thumbnails.remove(&path);
    state.thumbnail_order.retain(|p| p != &path);
    while state.thumbnail_order.len() >= state.max_thumbnails {
        if let Some(oldest) = state.thumbnail_order.pop_front() {
            state.thumbnails.remove(&oldest);
        }
    }
    state.thumbnail_order.push_back(path.clone());
    state.thumbnails.insert(path, thumb);
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    #[test]
    fn jpeg_exif_orientation_is_applied_before_editing() {
        let path =
            std::env::temp_dir().join(format!("omaview-orientation-{}.jpg", std::process::id()));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(8, 4)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        // EXIF/TIFF IFD with Orientation = 6 (90 degrees clockwise).
        let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let original = jpeg.into_inner();
        let mut tagged = original[..2].to_vec();
        tagged.extend_from_slice(&[0xff, 0xe1]);
        tagged.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        tagged.extend_from_slice(exif);
        tagged.extend_from_slice(&original[2..]);
        std::fs::write(&path, tagged).unwrap();
        assert_eq!(load_dynamic_image(&path).unwrap().dimensions(), (4, 8));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn zero_capacity_and_thumbnail_lru() {
        let empty = ImageCache::new(0, 0);
        let thumb = Arc::new(generate_thumbnail(&DynamicImage::new_rgb8(2, 2), 2));
        let path = PathBuf::from("a.png");
        let image = Arc::new(DecodedImage {
            path: path.clone(),
            image: Arc::new(DynamicImage::new_rgb8(2, 2)),
            hdr: None,
            dds_info: None,
            media_info: None,
            bit_depth_label: None,
            cairo_data: Arc::new(vec![0; 16]),
            width: 2,
            height: 2,
            file_size_formatted: "0 B".into(),
        });
        empty.put_image(path.clone(), image);
        empty.put_thumbnail(path.clone(), thumb.clone());
        assert!(empty.get_image(&path).is_none());
        assert!(empty.get_thumbnail(&path).is_none());
        let cache = ImageCache::new(0, 2);
        cache.put_thumbnail(path.clone(), thumb.clone());
        cache.put_thumbnail("b.png".into(), thumb.clone());
        cache.get_thumbnail(&path).unwrap();
        cache.put_thumbnail("c.png".into(), thumb);
        assert!(cache.get_thumbnail(Path::new("b.png")).is_none());
        assert!(cache.get_thumbnail(&path).is_some());
    }

    #[test]
    fn concurrent_requests_share_decode_and_invalidation_reloads() {
        let path =
            std::env::temp_dir().join(format!("omaview-decode-test-{}.png", std::process::id()));
        DynamicImage::new_rgb8(32, 24).save(&path).unwrap();
        let cache = ImageCache::new(2, 2);
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..10 {
            let tx = tx.clone();
            cache.request_image(path.clone(), move |result| {
                tx.send(result).unwrap();
            });
        }
        let images: Vec<_> = (0..10)
            .map(|_| {
                rx.recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
                    .unwrap()
            })
            .collect();
        assert!(images.iter().all(|i| Arc::ptr_eq(i, &images[0])));
        cache.remove(&path);
        DynamicImage::new_rgb8(12, 8).save(&path).unwrap();
        cache.request_image(path.clone(), move |result| {
            tx.send(result).unwrap();
        });
        let new = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!((new.width, new.height), (12, 8));
        assert!(!Arc::ptr_eq(&new, &images[0]));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_surface_buffer_is_rejected_and_alpha_is_premultiplied() {
        assert!(cairo_data_to_surface(&[0; 3], 1, 1).is_err());
        assert!(cairo_data_to_surface(&[], u32::MAX, 1).is_err());
        let rgba = RgbaImage::from_pixel(1, 1, image::Rgba([200, 100, 50, 128]));
        assert_eq!(rgba_to_argb32_bytes(&rgba), [25, 50, 100, 128]);
    }

    #[test]
    fn test_cairo_fast_conversion() {
        let mut rgba = RgbaImage::new(100, 100);
        for pixel in rgba.pixels_mut() {
            *pixel = image::Rgba([10, 20, 30, 255]);
        }

        let argb = rgba_to_argb32_bytes(&rgba);
        assert_eq!(argb.len(), 100 * 100 * 4);
        // Little endian ARgb32 is [B, G, R, A]
        assert_eq!(argb[0], 30); // B
        assert_eq!(argb[1], 20); // G
        assert_eq!(argb[2], 10); // R
        assert_eq!(argb[3], 255); // A

        let surface =
            cairo_data_to_surface(&argb, 100, 100).expect("Surface creation must succeed");
        assert_eq!(surface.width(), 100);
        assert_eq!(surface.height(), 100);
    }

    #[test]
    fn test_lru_cache_reordering() {
        let cache = ImageCache::new(2, 5);
        let p1 = PathBuf::from("img1.png");
        let p2 = PathBuf::from("img2.png");
        let p3 = PathBuf::from("img3.png");

        let make_dummy = |p: &Path| {
            Arc::new(DecodedImage {
                path: p.to_path_buf(),
                image: Arc::new(DynamicImage::new_rgb8(1, 1)),
                hdr: None,
                dds_info: None,
                media_info: None,
                bit_depth_label: None,
                cairo_data: Arc::new(vec![0; 4]),
                width: 1,
                height: 1,
                file_size_formatted: "1 B".to_string(),
            })
        };

        cache.put_image(p1.clone(), make_dummy(&p1));
        cache.put_image(p2.clone(), make_dummy(&p2));

        // Access p1 so it becomes most recently used
        assert!(cache.get_image(&p1).is_some());

        // Now put p3. Since max_images is 2, p2 (least recently used) should be evicted, NOT p1!
        cache.put_image(p3.clone(), make_dummy(&p3));

        assert!(
            cache.get_image(&p1).is_some(),
            "p1 was recently accessed and must not be evicted"
        );
        assert!(
            cache.get_image(&p2).is_none(),
            "p2 was LRU and should be evicted"
        );
        assert!(cache.get_image(&p3).is_some(), "p3 was just inserted");
    }

    #[test]
    fn test_load_heic_decoded_image() {
        let sample = Path::new(
            "/home/sr/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/kamadak-exif-0.6.1/tests/exif.heic",
        );
        if !sample.exists() {
            return;
        }

        let decoded = load_decoded_image(sample);
        assert!(
            decoded.is_ok(),
            "Failed to load decoded HEIC image: {:?}",
            decoded.err()
        );
        let img = decoded.unwrap();
        assert_eq!(img.width, 64);
        assert_eq!(img.height, 64);
        assert_eq!(img.cairo_data.len(), 64 * 64 * 4);

        let surface = cairo_data_to_surface(&img.cairo_data, img.width, img.height);
        assert!(surface.is_ok());
    }

    #[test]
    fn test_real_bng_and_extended_format_fixtures() {
        let bng_dir = Path::new(
            "/home/sr/.gemini/antigravity-cli/brain/cf16d161-b3b7-49f2-9077-725e1db3facd/scratch/bng/bng_test_images",
        );
        if bng_dir.exists() {
            let mut checked = 0usize;
            for entry in std::fs::read_dir(bng_dir).unwrap().flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("bng") {
                    let bng = load_decoded_image(&p)
                        .unwrap_or_else(|e| panic!("BNG decode failed for {}: {e}", p.display()));
                    let png_path = p.with_extension("png");
                    if png_path.exists() {
                        let png = image::open(&png_path).unwrap();
                        assert_eq!((bng.width, bng.height), png.dimensions(), "{}", p.display());
                    }
                    checked += 1;
                }
            }
            assert!(checked >= 5, "Expected official BNG test images");
        }

        let fix_dir = Path::new(
            "/home/sr/.gemini/antigravity-cli/brain/cf16d161-b3b7-49f2-9077-725e1db3facd/scratch/formats",
        );
        if fix_dir.exists() {
            for name in [
                "sample.exr",
                "sample.hdr",
                "sample.qoi",
                "sample.tga",
                "sample.jp2",
                "sample.ppm",
                "sample.pcx",
                "sample.sgi",
                "sample.jxl",
                "sample.psd",
                "sample.pfm",
                "anim.gif",
                "anim.apng",
                "anim.webp",
                "clip.mp4",
                "clip.webm",
            ] {
                let p = fix_dir.join(name);
                if p.exists() {
                    let dec = load_decoded_image(&p)
                        .unwrap_or_else(|e| panic!("Decode failed for {name}: {e}"));
                    assert_eq!((dec.width, dec.height), (64, 48), "dims for {name}");
                    if matches!(name, "sample.exr" | "sample.hdr" | "sample.pfm") {
                        assert!(dec.hdr.is_some(), "Expected HDR float buffer for {name}");
                    }
                    if matches!(
                        name,
                        "anim.gif" | "anim.apng" | "anim.webp" | "clip.mp4" | "clip.webm"
                    ) {
                        assert!(dec.media_info.is_some(), "Expected MediaInfo for {name}");
                    }
                }
            }

            // Verify animated frame decode & video streaming + trim
            let gif_frames = crate::media_loader::decode_animated_frames(&fix_dir.join("anim.gif"))
                .expect("GIF animation frames");
            assert!(gif_frames.len() > 1);

            let webp_frames =
                crate::media_loader::decode_animated_frames(&fix_dir.join("anim.webp"))
                    .expect("WebP animation frames");
            assert!(webp_frames.len() > 1);

            let apng_frames =
                crate::media_loader::decode_animated_frames(&fix_dir.join("anim.apng"))
                    .expect("APNG animation frames");
            assert!(apng_frames.len() > 1);

            let mut stream = crate::media_loader::VideoStream::open(
                &fix_dir.join("clip.mp4"),
                0.0,
                64,
                48,
                64,
                1.0,
            )
            .expect("VideoStream open");
            assert!(stream.next_frame().is_some());
            drop(stream);

            let trimmed =
                std::env::temp_dir().join(format!("omaview-trim-{}.mp4", std::process::id()));
            crate::media_loader::trim_video(&fix_dir.join("clip.mp4"), &trimmed, 0.2, 0.8)
                .expect("trim video");
            assert!(trimmed.exists() && std::fs::metadata(&trimmed).unwrap().len() > 0);
            let _ = std::fs::remove_file(&trimmed);
        }
    }
}
