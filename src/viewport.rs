use crate::image_loader::{DecodedImage, rgba_to_cairo_surface};
use crate::image_ops::{ColorFormat, ColorSample, Histogram, ImageEdits, apply_all_edits_with_hdr};
use crate::util::Callback;
use gtk4::prelude::*;
use gtk4::{
    DrawingArea, DropTarget, EventControllerMotion, EventControllerScroll,
    EventControllerScrollFlags, GestureClick, GestureDrag,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum FitMode {
    Fit,
    Fill,
    OneToOne,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub enum CropRatio {
    Freeform,
    Square,      // 1:1
    SixteenNine, // 16:9
    FourThree,   // 4:3
}

impl CropRatio {
    pub fn ratio(&self) -> Option<f64> {
        match self {
            CropRatio::Freeform => None,
            CropRatio::Square => Some(1.0),
            CropRatio::SixteenNine => Some(16.0 / 9.0),
            CropRatio::FourThree => Some(4.0 / 3.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CropHandle {
    None,
    Inside,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Bottom,
    Left,
    Right,
}

pub struct ViewportState {
    pub image: Option<Arc<DecodedImage>>,
    pub rendered_surface: Option<cairo::ImageSurface>,
    pub rendered_rgba: Option<Arc<image::RgbaImage>>,
    /// Lazily materialized Cairo surfaces for precomputed mip levels (scale descending).
    pub mip_surfaces: Vec<(cairo::ImageSurface, f64)>,
    pub rendered_width: u32,
    pub rendered_height: u32,

    pub edits: ImageEdits,

    pub zoom: f64,
    display_zoom: f64,
    pub is_fit: bool,
    pub fit_mode: FitMode,
    pub pan_x: f64,
    pub pan_y: f64,

    // Drag / Pan
    pub drag_start_pan_x: f64,
    pub drag_start_pan_y: f64,

    // Crop Mode
    pub crop_mode: bool,
    pub crop_ratio: CropRatio,
    pub crop_rect: [f64; 4], // [x, y, w, h] normalized 0.0 .. 1.0
    crop_active_handle: CropHandle,
    crop_drag_start_rect: [f64; 4],

    // Inspection & Polish
    pub pixel_grid_enabled: bool,
    pub color_picker_active: bool,
    pub color_picker_pinned: bool,
    pub color_picker_format: ColorFormat,
    pub color_picker_show_original: bool,
    pub pointer_x: f64,
    pub pointer_y: f64,
    pub pointer_inside: bool,
    pub auto_hide_cursor: bool,
    pub accent_rgb: (f64, f64, f64),
    pub cursor_hide_source: Option<glib::SourceId>,
}

#[derive(Clone)]
pub struct Viewport {
    area: DrawingArea,
    state: Rc<RefCell<ViewportState>>,
    on_zoom_changed: Callback<dyn Fn(u32)>,
    on_crop_applied: Callback<dyn Fn()>,
    on_drop_files: Callback<dyn Fn(Vec<PathBuf>)>,
    on_histogram: Callback<dyn Fn(Histogram)>,
    on_toast: Callback<dyn Fn(&str)>,
    on_context_menu: Callback<dyn Fn(f64, f64)>,
    rendering: Rc<Cell<bool>>,
    zoom_animating: Rc<Cell<bool>>,
}

fn draw_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

fn map_display_to_original_norm(nx: f64, ny: f64, edits: &ImageEdits) -> (f64, f64) {
    let mut x = nx.clamp(0.0, 0.999999);
    let mut y = ny.clamp(0.0, 0.999999);
    if edits.flip_h {
        x = 1.0 - x;
    }
    if edits.flip_v {
        y = 1.0 - y;
    }
    let (rx, ry) = match edits.rotation {
        90 => (y, 1.0 - x),
        180 => (1.0 - x, 1.0 - y),
        270 => (1.0 - y, x),
        _ => (x, y),
    };
    let [ox, oy, ow, oh] = edits.crop_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    (ox + rx * ow, oy + ry * oh)
}

fn read_display_pixel(s: &ViewportState, x: u32, y: u32) -> Option<[u8; 4]> {
    if let Some(ref rgba) = s.rendered_rgba {
        if x < rgba.width() && y < rgba.height() {
            return Some(rgba.get_pixel(x, y).0);
        }
        return None;
    }
    if let Some(ref img) = s.image
        && x < s.rendered_width
        && y < s.rendered_height
    {
        if s.edits.has_geometry_edits() {
            let nx = (x as f64 + 0.5) / s.rendered_width.max(1) as f64;
            let ny = (y as f64 + 0.5) / s.rendered_height.max(1) as f64;
            let (onx, ony) = map_display_to_original_norm(nx, ny, &s.edits);
            let ox = (onx * img.width as f64)
                .floor()
                .clamp(0.0, img.width.saturating_sub(1) as f64) as u32;
            let oy = (ony * img.height as f64)
                .floor()
                .clamp(0.0, img.height.saturating_sub(1) as f64) as u32;
            return Some(img.sample_rgba(ox, oy));
        }
        if x < img.width && y < img.height {
            return Some(img.sample_rgba(x, y));
        }
    }
    None
}

fn display_dims(s: &ViewportState) -> Option<(u32, u32)> {
    if let Some(ref rgba) = s.rendered_rgba {
        Some(rgba.dimensions())
    } else if s.rendered_width > 0 && s.rendered_height > 0 {
        Some((s.rendered_width, s.rendered_height))
    } else {
        s.image.as_ref().map(|i| (i.width, i.height))
    }
}

fn sample_pixel_pair(s: &ViewportState, px: u32, py: u32) -> Option<(ColorSample, ColorSample)> {
    let (dw, dh) = display_dims(s)?;
    let ed_px = read_display_pixel(s, px, py)?;
    let edited_sample = ColorSample::from_u8(ed_px);

    let nx = (px as f64 + 0.5) / dw.max(1) as f64;
    let ny = (py as f64 + 0.5) / dh.max(1) as f64;
    let (onx, ony) = map_display_to_original_norm(nx, ny, &s.edits);

    let original_sample = if let Some(ref img) = s.image {
        if let Some(ref hdr) = img.hdr {
            let hx = (onx * hdr.width as f64)
                .floor()
                .clamp(0.0, hdr.width.saturating_sub(1) as f64) as usize;
            let hy = (ony * hdr.height as f64)
                .floor()
                .clamp(0.0, hdr.height.saturating_sub(1) as f64) as usize;
            let float_rgba = hdr.pixels[hy * hdr.width as usize + hx];
            let srgb = [
                (crate::image_ops::linear_to_srgb(float_rgba[0]) * 255.0).round() as u8,
                (crate::image_ops::linear_to_srgb(float_rgba[1]) * 255.0).round() as u8,
                (crate::image_ops::linear_to_srgb(float_rgba[2]) * 255.0).round() as u8,
                (float_rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
            ColorSample::from_hdr(float_rgba, srgb)
        } else {
            let ow = img.width.max(1);
            let oh = img.height.max(1);
            let ox = (onx * ow as f64).floor().clamp(0.0, (ow - 1) as f64) as u32;
            let oy = (ony * oh as f64).floor().clamp(0.0, (oh - 1) as f64) as u32;
            ColorSample::from_u8(img.sample_rgba(ox, oy))
        }
    } else {
        edited_sample
    };

    Some((original_sample, edited_sample))
}

fn draw_color_picker_hud(
    cr: &cairo::Context,
    s: &ViewportState,
    viewport: (f64, f64),
    img_rect: (f64, f64, f64, f64),
) {
    let (vw, vh) = viewport;
    let (origin_x, origin_y, dw, dh) = img_rect;
    if !s.pointer_inside || dw <= 0.0 || dh <= 0.0 {
        return;
    }
    let rx = s.pointer_x - origin_x;
    let ry = s.pointer_y - origin_y;
    if rx < 0.0 || ry < 0.0 || rx >= dw || ry >= dh {
        return;
    }
    let px = (rx / s.display_zoom).floor() as i32;
    let py = (ry / s.display_zoom).floor() as i32;
    if px < 0 || py < 0 {
        return;
    }
    let Some((orig_sample, edited_sample)) = sample_pixel_pair(s, px as u32, py as u32) else {
        return;
    };
    let active_sample = if s.color_picker_show_original {
        orig_sample
    } else {
        edited_sample
    };
    let Some((src_w, src_h)) = display_dims(s) else {
        return;
    };

    let card_w = 248.0;
    let card_h = 104.0;
    let mut cx = s.pointer_x + 22.0;
    let mut cy = s.pointer_y + 22.0;
    if cx + card_w > vw - 10.0 {
        cx = (s.pointer_x - card_w - 22.0).max(10.0);
    }
    if cy + card_h > vh - 10.0 {
        cy = (s.pointer_y - card_h - 22.0).max(10.0);
    }

    // Glass card background
    cr.save().ok();
    draw_rounded_rect(cr, cx, cy, card_w, card_h, 12.0);
    cr.set_source_rgba(0.06, 0.07, 0.10, 0.90);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.24);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // 7x7 Loupe preview
    let loupe_x = cx + 10.0;
    let loupe_y = cy + 10.0;
    let cell = 9.0;
    let grid_sz = cell * 7.0;
    cr.save().ok();
    draw_rounded_rect(cr, loupe_x, loupe_y, grid_sz, grid_sz, 6.0);
    cr.clip();
    for dy in -3..=3 {
        for dx in -3..=3 {
            let sx = px + dx;
            let sy = py + dy;
            if sx >= 0 && sy >= 0 && (sx as u32) < src_w && (sy as u32) < src_h {
                let p = read_display_pixel(s, sx as u32, sy as u32).unwrap_or([0, 0, 0, 255]);
                cr.set_source_rgba(
                    p[0] as f64 / 255.0,
                    p[1] as f64 / 255.0,
                    p[2] as f64 / 255.0,
                    1.0,
                );
            } else {
                cr.set_source_rgba(0.12, 0.12, 0.15, 1.0);
            }
            cr.rectangle(
                loupe_x + (dx + 3) as f64 * cell,
                loupe_y + (dy + 3) as f64 * cell,
                cell,
                cell,
            );
            let _ = cr.fill();
        }
    }
    cr.restore().ok();

    // Center pixel highlight
    let (ar, ag, ab) = s.accent_rgb;
    cr.set_source_rgba(ar, ag, ab, 0.95);
    cr.set_line_width(1.5);
    cr.rectangle(loupe_x + 3.0 * cell, loupe_y + 3.0 * cell, cell, cell);
    let _ = cr.stroke();

    // Split swatch: left = Original/Loaded, right = Edited/Screen
    let sw_x = loupe_x;
    let sw_y = loupe_y + grid_sz + 6.0;
    let sw_w = grid_sz / 2.0;
    cr.set_source_rgba(
        orig_sample.srgb[0] as f64 / 255.0,
        orig_sample.srgb[1] as f64 / 255.0,
        orig_sample.srgb[2] as f64 / 255.0,
        1.0,
    );
    cr.rectangle(sw_x, sw_y, sw_w, 12.0);
    let _ = cr.fill();
    cr.set_source_rgba(
        edited_sample.srgb[0] as f64 / 255.0,
        edited_sample.srgb[1] as f64 / 255.0,
        edited_sample.srgb[2] as f64 / 255.0,
        1.0,
    );
    cr.rectangle(sw_x + sw_w, sw_y, sw_w, 12.0);
    let _ = cr.fill();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.3);
    cr.set_line_width(0.8);
    cr.rectangle(sw_x, sw_y, grid_sz, 12.0);
    let _ = cr.stroke();

    // Text values
    let tx = loupe_x + grid_sz + 12.0;
    cr.select_font_face(
        "monospace",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(11.5);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.move_to(tx, cy + 24.0);
    let src_tag = if s.color_picker_show_original {
        "LOADED"
    } else {
        "EDITED"
    };
    let _ = cr.show_text(&format!("{} · {}", s.color_picker_format.label(), src_tag));

    cr.set_font_size(12.0);
    cr.set_source_rgba(ar, ag, ab, 1.0);
    cr.move_to(tx, cy + 44.0);
    let _ = cr.show_text(&active_sample.format(s.color_picker_format));

    cr.select_font_face(
        "monospace",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Normal,
    );
    cr.set_font_size(10.0);
    cr.set_source_rgba(0.85, 0.88, 0.95, 0.80);
    cr.move_to(tx, cy + 62.0);
    let _ = cr.show_text(&format!("xy: {}, {}", px, py));

    cr.move_to(tx, cy + 77.0);
    let extra = if active_sample.is_hdr {
        format!("HDR {}", active_sample.format(ColorFormat::Float))
    } else {
        format!("RGB {}", active_sample.format(ColorFormat::Rgb))
    };
    let _ = cr.show_text(&extra);

    cr.set_font_size(9.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.48);
    cr.move_to(tx, cy + 93.0);
    let _ = cr.show_text("Click:copy R:src Scroll:fmt");

    cr.restore().ok();
}

fn start_zoom_animation(
    area: &DrawingArea,
    state: Rc<RefCell<ViewportState>>,
    animating: Rc<Cell<bool>>,
) {
    if animating.replace(true) {
        return;
    }
    let last_frame = Cell::new(None);
    area.add_tick_callback(move |area, clock| {
        let now = clock.frame_time();
        let dt = last_frame
            .get()
            .map_or(1.0 / 60.0, |last| (now - last) as f64 / 1_000_000.0);
        last_frame.set(Some(now));
        let mut s = state.borrow_mut();
        s.display_zoom += (s.zoom - s.display_zoom) * (1.0 - (-dt / 0.035).exp());
        let done = s.is_fit
            || !area.settings().is_gtk_enable_animations()
            || (s.zoom - s.display_zoom).abs() < s.zoom * 0.001;
        if done {
            s.display_zoom = s.zoom;
            animating.set(false);
        }
        drop(s);
        area.queue_draw();
        if done {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

fn compute_fit_scale(vw: f64, vh: f64, iw: f64, ih: f64, mode: FitMode) -> f64 {
    if iw <= 0.0 || ih <= 0.0 || vw <= 0.0 || vh <= 0.0 {
        return 1.0;
    }
    match mode {
        FitMode::Fit => {
            let fit_scale = (vw / iw).min(vh / ih);
            if iw <= vw && ih <= vh { 1.0 } else { fit_scale }
        }
        FitMode::Fill => (vw / iw).max(vh / ih),
        FitMode::OneToOne => 1.0,
    }
}

impl Viewport {
    pub fn new() -> Self {
        let area = DrawingArea::new();
        area.set_vexpand(true);
        area.set_hexpand(true);
        area.set_focusable(true);

        let state = Rc::new(RefCell::new(ViewportState {
            image: None,
            rendered_surface: None,
            rendered_rgba: None,
            mip_surfaces: Vec::new(),
            rendered_width: 0,
            rendered_height: 0,
            edits: ImageEdits::default(),
            zoom: 1.0,
            display_zoom: 1.0,
            is_fit: true,
            fit_mode: FitMode::Fit,
            pan_x: 0.0,
            pan_y: 0.0,
            drag_start_pan_x: 0.0,
            drag_start_pan_y: 0.0,
            crop_mode: false,
            crop_ratio: CropRatio::Freeform,
            crop_rect: [0.1, 0.1, 0.8, 0.8],
            crop_active_handle: CropHandle::None,
            crop_drag_start_rect: [0.1, 0.1, 0.8, 0.8],
            pixel_grid_enabled: true,
            color_picker_active: false,
            color_picker_pinned: false,
            color_picker_format: ColorFormat::Hex,
            color_picker_show_original: false,
            pointer_x: 0.0,
            pointer_y: 0.0,
            pointer_inside: false,
            auto_hide_cursor: true,
            accent_rgb: (0.48, 0.64, 0.97),
            cursor_hide_source: None,
        }));

        let on_zoom_changed = Rc::new(RefCell::new(None::<Box<dyn Fn(u32) + 'static>>));
        let on_crop_applied = Rc::new(RefCell::new(None::<Box<dyn Fn() + 'static>>));
        let on_drop_files = Rc::new(RefCell::new(None::<Box<dyn Fn(Vec<PathBuf>) + 'static>>));
        let on_histogram = Rc::new(RefCell::new(None::<Box<dyn Fn(Histogram) + 'static>>));
        let on_toast = Rc::new(RefCell::new(None::<Box<dyn Fn(&str) + 'static>>));
        let on_context_menu = Rc::new(RefCell::new(None::<Box<dyn Fn(f64, f64) + 'static>>));
        let rendering = Rc::new(Cell::new(false));
        let zoom_animating = Rc::new(Cell::new(false));

        let resize_state = state.clone();
        let resize_zoom_cb = on_zoom_changed.clone();
        area.connect_resize(move |_, width, height| {
            let zoom_pct = {
                let mut s = resize_state.borrow_mut();
                if width <= 0
                    || height <= 0
                    || !s.is_fit
                    || s.rendered_width == 0
                    || s.rendered_height == 0
                {
                    return;
                }
                s.zoom = compute_fit_scale(
                    width as f64,
                    height as f64,
                    s.rendered_width as f64,
                    s.rendered_height as f64,
                    s.fit_mode,
                );
                s.display_zoom = s.zoom;
                (s.zoom * 100.0).round() as u32
            };
            if let Some(ref callback) = *resize_zoom_cb.borrow() {
                callback(zoom_pct);
            }
        });

        // 1. Draw function
        let state_draw = state.clone();
        area.set_draw_func(move |_, cr, width, height| {
            let mut s = state_draw.borrow_mut();
            if s.rendered_width == 0 || s.rendered_height == 0 {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
                cr.select_font_face(
                    "sans-serif",
                    cairo::FontSlant::Normal,
                    cairo::FontWeight::Normal,
                );
                cr.set_font_size(15.0);
                let text = "Open an image, video, or drag & drop files here";
                if let Ok(ext) = cr.text_extents(text) {
                    cr.move_to(
                        (width as f64 - ext.width()) / 2.0,
                        (height as f64 + ext.height()) / 2.0,
                    );
                    let _ = cr.show_text(text);
                }
                return;
            }

            let iw = s.rendered_width as f64;
            let ih = s.rendered_height as f64;
            let vw = width as f64;
            let vh = height as f64;

            if s.is_fit {
                s.zoom = compute_fit_scale(vw, vh, iw, ih, s.fit_mode);
                s.display_zoom = s.zoom;
                s.pan_x = 0.0;
                s.pan_y = 0.0;
            }

            let dw = iw * s.display_zoom;
            let dh = ih * s.display_zoom;
            let origin_x = (vw - dw) / 2.0 + s.pan_x;
            let origin_y = (vh - dh) / 2.0 + s.pan_y;

            // Pick the smallest pre-filtered mip surface that covers the displayed size;
            // lazily materialize higher-res mips or the full surface only when zooming in.
            let target_scale = s.display_zoom;
            let mut chosen_mip: Option<usize> = None;
            if target_scale < 0.85 {
                let mut best_scale = f64::INFINITY;
                for (i, (_, mscale)) in s.mip_surfaces.iter().enumerate() {
                    if *mscale >= target_scale && *mscale < best_scale {
                        best_scale = *mscale;
                        chosen_mip = Some(i);
                    }
                }
                if chosen_mip.is_none()
                    && !s.edits.has_any_edits()
                    && let Some(ref img) = s.image.clone()
                {
                    // Check if a larger off-thread mip exists that hasn't been wrapped yet.
                    let mut best_lvl: Option<&crate::image_loader::MipLevel> = None;
                    for lvl in img.mip_levels.iter() {
                        if lvl.scale >= target_scale && best_lvl.is_none_or(|b| lvl.scale < b.scale)
                        {
                            best_lvl = Some(lvl);
                        }
                    }
                    if let Some(lvl) = best_lvl
                        && let Ok(surf) = crate::image_loader::cairo_data_to_surface(
                            &lvl.bgra, lvl.width, lvl.height,
                        )
                    {
                        s.mip_surfaces.push((surf, lvl.scale));
                        chosen_mip = Some(s.mip_surfaces.len() - 1);
                    }
                }
            }

            if chosen_mip.is_none()
                && s.rendered_surface.is_none()
                && let Some(ref img) = s.image.clone()
                && let Ok(surf) = crate::image_loader::cairo_data_to_surface(
                    &img.cairo_data,
                    img.width,
                    img.height,
                )
            {
                s.rendered_surface = Some(surf);
            }

            // Soft shadow under image for glassmorphic floating effect
            cr.save().ok();
            draw_rounded_rect(cr, origin_x - 1.0, origin_y + 2.0, dw + 2.0, dh + 3.0, 14.0);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.30);
            let _ = cr.fill();
            cr.restore().ok();

            // Draw with Bilinear (fast & sharp on mip levels) or Nearest (>= 2x pixel inspection).
            cr.save().ok();
            draw_rounded_rect(cr, origin_x, origin_y, dw, dh, 12.0);
            cr.clip();
            cr.translate(origin_x, origin_y);

            if let Some(idx) = chosen_mip {
                let (ref mip, mip_scale) = s.mip_surfaces[idx];
                let eff_zoom = s.display_zoom / mip_scale;
                cr.scale(eff_zoom, eff_zoom);
                let pattern = cairo::SurfacePattern::create(mip);
                pattern.set_filter(cairo::Filter::Bilinear);
                let _ = cr.set_source(&pattern);
                let _ = cr.paint();
            } else if let Some(ref surface) = s.rendered_surface {
                cr.scale(s.display_zoom, s.display_zoom);
                let pattern = cairo::SurfacePattern::create(surface);
                pattern.set_filter(if s.display_zoom >= 2.0 {
                    cairo::Filter::Nearest
                } else {
                    cairo::Filter::Bilinear
                });
                let _ = cr.set_source(&pattern);
                let _ = cr.paint();
            }
            cr.restore().ok();

            // Optional pixel grid fading smoothly from 8x to 24x zoom
            if s.pixel_grid_enabled && s.display_zoom >= 8.0 && !s.crop_mode {
                let t = ((s.display_zoom - 8.0) / 16.0).clamp(0.0, 1.0);
                let alpha = 0.30 * t;
                let step = s.display_zoom;
                let start_px = ((-origin_x) / step).floor().max(0.0) as i64;
                let end_px = ((vw - origin_x) / step).ceil().min(iw) as i64;
                let start_py = ((-origin_y) / step).floor().max(0.0) as i64;
                let end_py = ((vh - origin_y) / step).ceil().min(ih) as i64;

                cr.save().ok();
                draw_rounded_rect(cr, origin_x, origin_y, dw, dh, 12.0);
                cr.clip();
                cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
                cr.set_line_width(1.0);
                for gx in start_px..=end_px {
                    let x = (origin_x + gx as f64 * step).round() + 0.5;
                    cr.move_to(x, origin_y.max(0.0));
                    cr.line_to(x, (origin_y + dh).min(vh));
                }
                for gy in start_py..=end_py {
                    let y = (origin_y + gy as f64 * step).round() + 0.5;
                    cr.move_to(origin_x.max(0.0), y);
                    cr.line_to((origin_x + dw).min(vw), y);
                }
                let _ = cr.stroke();
                cr.restore().ok();
            }

            // Subtle image border
            cr.save().ok();
            draw_rounded_rect(cr, origin_x, origin_y, dw, dh, 12.0);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.25);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            cr.restore().ok();

            // Crop Mode overlay
            if s.crop_mode {
                let [cx, cy, cw, ch] = s.crop_rect;
                let crop_x = origin_x + cx * dw;
                let crop_y = origin_y + cy * dh;
                let crop_w = cw * dw;
                let crop_h = ch * dh;

                cr.save().ok();
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
                cr.rectangle(0.0, 0.0, vw, crop_y.max(0.0));
                let bottom_y = (crop_y + crop_h).min(vh);
                cr.rectangle(0.0, bottom_y, vw, (vh - bottom_y).max(0.0));
                cr.rectangle(0.0, crop_y.max(0.0), crop_x.max(0.0), crop_h);
                let right_x = (crop_x + crop_w).min(vw);
                cr.rectangle(right_x, crop_y.max(0.0), (vw - right_x).max(0.0), crop_h);
                let _ = cr.fill();
                cr.restore().ok();

                cr.save().ok();
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                cr.set_line_width(1.5);
                cr.rectangle(crop_x, crop_y, crop_w, crop_h);
                let _ = cr.stroke();

                cr.set_dash(&[4.0, 4.0], 0.0);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
                cr.set_line_width(1.0);

                cr.move_to(crop_x + crop_w / 3.0, crop_y);
                cr.line_to(crop_x + crop_w / 3.0, crop_y + crop_h);
                cr.move_to(crop_x + 2.0 * crop_w / 3.0, crop_y);
                cr.line_to(crop_x + 2.0 * crop_w / 3.0, crop_y + crop_h);

                cr.move_to(crop_x, crop_y + crop_h / 3.0);
                cr.line_to(crop_x + crop_w, crop_y + crop_h / 3.0);
                cr.move_to(crop_x, crop_y + 2.0 * crop_h / 3.0);
                cr.line_to(crop_x + crop_w, crop_y + 2.0 * crop_h / 3.0);
                let _ = cr.stroke();

                let handle_sz = 8.0;
                cr.set_dash(&[], 0.0);
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                let draw_handle = |cr: &cairo::Context, hx: f64, hy: f64| {
                    cr.rectangle(
                        hx - handle_sz / 2.0,
                        hy - handle_sz / 2.0,
                        handle_sz,
                        handle_sz,
                    );
                    let _ = cr.fill();
                };

                draw_handle(cr, crop_x, crop_y);
                draw_handle(cr, crop_x + crop_w, crop_y);
                draw_handle(cr, crop_x, crop_y + crop_h);
                draw_handle(cr, crop_x + crop_w, crop_y + crop_h);
                draw_handle(cr, crop_x + crop_w / 2.0, crop_y);
                draw_handle(cr, crop_x + crop_w / 2.0, crop_y + crop_h);
                draw_handle(cr, crop_x, crop_y + crop_h / 2.0);
                draw_handle(cr, crop_x + crop_w, crop_y + crop_h / 2.0);
                cr.restore().ok();
            }

            // Color Picker Loupe HUD (Alt hold or pinned toggle)
            if s.color_picker_active || s.color_picker_pinned {
                draw_color_picker_hud(cr, &s, (vw, vh), (origin_x, origin_y, dw, dh));
            }
        });

        // Motion Controller (color picker tracking + auto-hide cursor)
        let motion = EventControllerMotion::new();
        let state_motion = state.clone();
        let area_weak_motion = area.downgrade();
        motion.connect_motion(move |_, x, y| {
            let mut s = state_motion.borrow_mut();
            s.pointer_x = x;
            s.pointer_y = y;
            s.pointer_inside = true;
            let picker = s.color_picker_active || s.color_picker_pinned;
            if let Some(src) = s.cursor_hide_source.take() {
                src.remove();
            }
            if let Some(a) = area_weak_motion.upgrade() {
                if picker {
                    a.set_cursor_from_name(Some("crosshair"));
                    a.queue_draw();
                } else {
                    a.set_cursor_from_name(None);
                    if s.auto_hide_cursor && !s.crop_mode {
                        let st_timer = state_motion.clone();
                        let a_timer = a.downgrade();
                        let src =
                            glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                                let mut st = st_timer.borrow_mut();
                                st.cursor_hide_source = None;
                                if st.auto_hide_cursor
                                    && st.pointer_inside
                                    && !st.crop_mode
                                    && !st.color_picker_active
                                    && !st.color_picker_pinned
                                    && let Some(area) = a_timer.upgrade()
                                {
                                    area.set_cursor_from_name(Some("none"));
                                }
                            });
                        s.cursor_hide_source = Some(src);
                    }
                }
            }
        });
        let state_leave = state.clone();
        let area_weak_leave = area.downgrade();
        motion.connect_leave(move |_| {
            let mut s = state_leave.borrow_mut();
            s.pointer_inside = false;
            if let Some(src) = s.cursor_hide_source.take() {
                src.remove();
            }
            drop(s);
            if let Some(a) = area_weak_leave.upgrade() {
                a.set_cursor_from_name(None);
                a.queue_draw();
            }
        });
        area.add_controller(motion);

        // 2. Drag Gesture
        let drag_gesture = GestureDrag::new();
        let state_drag = state.clone();
        let area_weak_drag = area.downgrade();

        drag_gesture.connect_drag_begin(move |_, start_x, start_y| {
            let mut s = state_drag.borrow_mut();
            if s.color_picker_active || s.color_picker_pinned {
                return;
            }
            if s.crop_mode {
                let area_w = area_weak_drag.upgrade().map_or(0.0, |a| a.width() as f64);
                let area_h = area_weak_drag.upgrade().map_or(0.0, |a| a.height() as f64);
                let dw = s.rendered_width as f64 * s.display_zoom;
                let dh = s.rendered_height as f64 * s.display_zoom;
                let origin_x = (area_w - dw) / 2.0 + s.pan_x;
                let origin_y = (area_h - dh) / 2.0 + s.pan_y;

                let [cx, cy, cw, ch] = s.crop_rect;
                let crop_x = origin_x + cx * dw;
                let crop_y = origin_y + cy * dh;
                let crop_w = cw * dw;
                let crop_h = ch * dh;

                let thresh = 14.0;
                let handle =
                    if (start_x - crop_x).abs() < thresh && (start_y - crop_y).abs() < thresh {
                        CropHandle::TopLeft
                    } else if (start_x - (crop_x + crop_w)).abs() < thresh
                        && (start_y - crop_y).abs() < thresh
                    {
                        CropHandle::TopRight
                    } else if (start_x - crop_x).abs() < thresh
                        && (start_y - (crop_y + crop_h)).abs() < thresh
                    {
                        CropHandle::BottomLeft
                    } else if (start_x - (crop_x + crop_w)).abs() < thresh
                        && (start_y - (crop_y + crop_h)).abs() < thresh
                    {
                        CropHandle::BottomRight
                    } else if (start_y - crop_y).abs() < thresh
                        && start_x >= crop_x
                        && start_x <= crop_x + crop_w
                    {
                        CropHandle::Top
                    } else if (start_y - (crop_y + crop_h)).abs() < thresh
                        && start_x >= crop_x
                        && start_x <= crop_x + crop_w
                    {
                        CropHandle::Bottom
                    } else if (start_x - crop_x).abs() < thresh
                        && start_y >= crop_y
                        && start_y <= crop_y + crop_h
                    {
                        CropHandle::Left
                    } else if (start_x - (crop_x + crop_w)).abs() < thresh
                        && start_y >= crop_y
                        && start_y <= crop_y + crop_h
                    {
                        CropHandle::Right
                    } else if start_x >= crop_x
                        && start_x <= crop_x + crop_w
                        && start_y >= crop_y
                        && start_y <= crop_y + crop_h
                    {
                        CropHandle::Inside
                    } else {
                        CropHandle::None
                    };

                s.crop_active_handle = handle;
                s.crop_drag_start_rect = s.crop_rect;
            } else {
                s.drag_start_pan_x = s.pan_x;
                s.drag_start_pan_y = s.pan_y;
            }
        });

        let state_drag_update = state.clone();
        let area_weak_drag_update = area.downgrade();
        drag_gesture.connect_drag_update(move |_, offset_x, offset_y| {
            let mut s = state_drag_update.borrow_mut();
            if s.color_picker_active || s.color_picker_pinned {
                return;
            }
            if s.crop_mode {
                let dw = s.rendered_width as f64 * s.display_zoom;
                let dh = s.rendered_height as f64 * s.display_zoom;
                if dw <= 0.0 || dh <= 0.0 {
                    return;
                }

                let ndx = offset_x / dw;
                let ndy = offset_y / dh;
                let [ox, oy, ow, oh] = s.crop_drag_start_rect;
                let min_w = 0.05f64.min(ow);
                let min_h = 0.05f64.min(oh);

                if let Some(target_ratio) = s.crop_ratio.ratio() {
                    let img_w = s.rendered_width.max(1) as f64;
                    let img_h = s.rendered_height.max(1) as f64;
                    let norm_ratio = target_ratio / (img_w / img_h);

                    match s.crop_active_handle {
                        CropHandle::Inside => {
                            s.crop_rect[0] = (ox + ndx).clamp(0.0, 1.0 - ow);
                            s.crop_rect[1] = (oy + ndy).clamp(0.0, 1.0 - oh);
                        }
                        CropHandle::BottomRight => {
                            let mut nw = (ow + ndx).clamp(min_w, 1.0 - ox);
                            let mut nh = nw / norm_ratio;
                            if oy + nh > 1.0 {
                                nh = 1.0 - oy;
                                nw = (nh * norm_ratio).min(1.0 - ox);
                            }
                            s.crop_rect[2] = nw.max(min_w);
                            s.crop_rect[3] = nh.max(min_h);
                        }
                        CropHandle::TopLeft => {
                            let max_w = ox + ow;
                            let max_h = oy + oh;
                            let mut nw = (ow - ndx).clamp(min_w, max_w);
                            let mut nh = nw / norm_ratio;
                            if nh > max_h {
                                nh = max_h;
                                nw = (nh * norm_ratio).min(max_w);
                            }
                            s.crop_rect[0] = ox + ow - nw;
                            s.crop_rect[1] = oy + oh - nh;
                            s.crop_rect[2] = nw.max(min_w);
                            s.crop_rect[3] = nh.max(min_h);
                        }
                        CropHandle::TopRight => {
                            let max_h = oy + oh;
                            let mut nw = (ow + ndx).clamp(min_w, 1.0 - ox);
                            let mut nh = nw / norm_ratio;
                            if nh > max_h {
                                nh = max_h;
                                nw = (nh * norm_ratio).min(1.0 - ox);
                            }
                            s.crop_rect[1] = oy + oh - nh;
                            s.crop_rect[2] = nw.max(min_w);
                            s.crop_rect[3] = nh.max(min_h);
                        }
                        CropHandle::BottomLeft => {
                            let max_w = ox + ow;
                            let mut nw = (ow - ndx).clamp(min_w, max_w);
                            let mut nh = nw / norm_ratio;
                            if oy + nh > 1.0 {
                                nh = 1.0 - oy;
                                nw = (nh * norm_ratio).min(max_w);
                            }
                            s.crop_rect[0] = ox + ow - nw;
                            s.crop_rect[2] = nw.max(min_w);
                            s.crop_rect[3] = nh.max(min_h);
                        }
                        CropHandle::Right | CropHandle::Left => {
                            let sign = if s.crop_active_handle == CropHandle::Right {
                                1.0
                            } else {
                                -1.0
                            };
                            let mut nw = (ow + sign * ndx)
                                .clamp(min_w, if sign > 0.0 { 1.0 - ox } else { ox + ow });
                            let nh = (nw / norm_ratio).clamp(min_h, 1.0);
                            nw = nh * norm_ratio;
                            let cy_center = oy + oh / 2.0;
                            let ny = (cy_center - nh / 2.0).clamp(0.0, 1.0 - nh);
                            if sign < 0.0 {
                                s.crop_rect[0] = ox + ow - nw;
                            }
                            s.crop_rect[1] = ny;
                            s.crop_rect[2] = nw;
                            s.crop_rect[3] = nh;
                        }
                        CropHandle::Bottom | CropHandle::Top => {
                            let sign = if s.crop_active_handle == CropHandle::Bottom {
                                1.0
                            } else {
                                -1.0
                            };
                            let mut nh = (oh + sign * ndy)
                                .clamp(min_h, if sign > 0.0 { 1.0 - oy } else { oy + oh });
                            let nw = (nh * norm_ratio).clamp(min_w, 1.0);
                            nh = nw / norm_ratio;
                            let cx_center = ox + ow / 2.0;
                            let nx = (cx_center - nw / 2.0).clamp(0.0, 1.0 - nw);
                            if sign < 0.0 {
                                s.crop_rect[1] = oy + oh - nh;
                            }
                            s.crop_rect[0] = nx;
                            s.crop_rect[2] = nw;
                            s.crop_rect[3] = nh;
                        }
                        CropHandle::None => {}
                    }
                } else {
                    match s.crop_active_handle {
                        CropHandle::Inside => {
                            s.crop_rect[0] = (ox + ndx).clamp(0.0, 1.0 - ow);
                            s.crop_rect[1] = (oy + ndy).clamp(0.0, 1.0 - oh);
                        }
                        CropHandle::TopLeft => {
                            let nx = (ox + ndx).clamp(0.0, ox + ow - min_w);
                            let ny = (oy + ndy).clamp(0.0, oy + oh - min_h);
                            s.crop_rect[0] = nx;
                            s.crop_rect[1] = ny;
                            s.crop_rect[2] = (ox + ow) - nx;
                            s.crop_rect[3] = (oy + oh) - ny;
                        }
                        CropHandle::TopRight => {
                            let ny = (oy + ndy).clamp(0.0, oy + oh - min_h);
                            let nw = (ow + ndx).clamp(min_w, 1.0 - ox);
                            s.crop_rect[1] = ny;
                            s.crop_rect[2] = nw;
                            s.crop_rect[3] = (oy + oh) - ny;
                        }
                        CropHandle::BottomLeft => {
                            let nx = (ox + ndx).clamp(0.0, ox + ow - min_w);
                            let nh = (oh + ndy).clamp(min_h, 1.0 - oy);
                            s.crop_rect[0] = nx;
                            s.crop_rect[2] = (ox + ow) - nx;
                            s.crop_rect[3] = nh;
                        }
                        CropHandle::BottomRight => {
                            s.crop_rect[2] = (ow + ndx).clamp(min_w, 1.0 - ox);
                            s.crop_rect[3] = (oh + ndy).clamp(min_h, 1.0 - oy);
                        }
                        CropHandle::Top => {
                            let ny = (oy + ndy).clamp(0.0, oy + oh - min_h);
                            s.crop_rect[1] = ny;
                            s.crop_rect[3] = (oy + oh) - ny;
                        }
                        CropHandle::Bottom => {
                            s.crop_rect[3] = (oh + ndy).clamp(min_h, 1.0 - oy);
                        }
                        CropHandle::Left => {
                            let nx = (ox + ndx).clamp(0.0, ox + ow - min_w);
                            s.crop_rect[0] = nx;
                            s.crop_rect[2] = (ox + ow) - nx;
                        }
                        CropHandle::Right => {
                            s.crop_rect[2] = (ow + ndx).clamp(min_w, 1.0 - ox);
                        }
                        CropHandle::None => {}
                    }
                }
            } else {
                s.pan_x = s.drag_start_pan_x + offset_x;
                s.pan_y = s.drag_start_pan_y + offset_y;
                s.is_fit = false;
            }

            if let Some(a) = area_weak_drag_update.upgrade() {
                a.queue_draw();
            }
        });
        area.add_controller(drag_gesture);

        // 3. Primary click (Color Picker Copy OR Double-click Fit/100% / Apply Crop)
        let click_gesture = GestureClick::new();
        click_gesture.set_button(gdk4::BUTTON_PRIMARY);
        let state_click = state.clone();
        let area_weak_click = area.downgrade();
        let zoom_cb_click = on_zoom_changed.clone();
        let crop_cb_click = on_crop_applied.clone();
        let drop_cb_click = on_drop_files.clone();
        let hist_cb_click = on_histogram.clone();
        let toast_cb_click = on_toast.clone();
        let ctx_cb_click = on_context_menu.clone();
        let rendering_click = rendering.clone();
        let zoom_animating_click = zoom_animating.clone();
        click_gesture.connect_pressed(move |_, n_press, x, y| {
            let copied_text = {
                let s = state_click.borrow();
                if s.color_picker_active || s.color_picker_pinned {
                    let vw = area_weak_click.upgrade().map_or(0.0, |a| a.width() as f64);
                    let vh = area_weak_click.upgrade().map_or(0.0, |a| a.height() as f64);
                    let dw = s.rendered_width as f64 * s.display_zoom;
                    let dh = s.rendered_height as f64 * s.display_zoom;
                    let ox = (vw - dw) / 2.0 + s.pan_x;
                    let oy = (vh - dh) / 2.0 + s.pan_y;
                    let px = ((x - ox) / s.display_zoom).floor() as i32;
                    let py = ((y - oy) / s.display_zoom).floor() as i32;
                    if px >= 0 && py >= 0 {
                        sample_pixel_pair(&s, px as u32, py as u32).map(|(orig, ed)| {
                            let sample = if s.color_picker_show_original {
                                orig
                            } else {
                                ed
                            };
                            sample.format(s.color_picker_format)
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(text) = copied_text {
                if let Some(display) = gdk4::Display::default() {
                    display.clipboard().set_text(&text);
                }
                if let Some(ref cb) = *toast_cb_click.borrow() {
                    cb(&format!("Copied {}", text));
                }
                return;
            }

            if n_press == 2 {
                let is_crop = state_click.borrow().crop_mode;
                if is_crop {
                    if let Some(a) = area_weak_click.upgrade() {
                        let viewport = Self {
                            area: a,
                            state: state_click.clone(),
                            on_zoom_changed: zoom_cb_click.clone(),
                            on_crop_applied: crop_cb_click.clone(),
                            on_drop_files: drop_cb_click.clone(),
                            on_histogram: hist_cb_click.clone(),
                            on_toast: toast_cb_click.clone(),
                            on_context_menu: ctx_cb_click.clone(),
                            rendering: rendering_click.clone(),
                            zoom_animating: zoom_animating_click.clone(),
                        };
                        viewport.apply_crop();
                    }
                } else {
                    let zoom_pct = {
                        let mut s = state_click.borrow_mut();
                        if s.is_fit {
                            s.is_fit = false;
                            s.zoom = 1.0;
                            s.pan_x = 0.0;
                            s.pan_y = 0.0;
                        } else {
                            s.is_fit = true;
                            s.fit_mode = FitMode::Fit;
                            if let Some(a) = area_weak_click.upgrade() {
                                s.zoom = compute_fit_scale(
                                    a.width() as f64,
                                    a.height() as f64,
                                    s.rendered_width as f64,
                                    s.rendered_height as f64,
                                    FitMode::Fit,
                                );
                            }
                        }
                        (s.zoom * 100.0).round() as u32
                    };
                    if let Some(ref cb) = *zoom_cb_click.borrow() {
                        cb(zoom_pct);
                    }
                    if let Some(a) = area_weak_click.upgrade() {
                        start_zoom_animation(&a, state_click.clone(), zoom_animating_click.clone());
                        a.queue_draw();
                    }
                }
            }
        });
        area.add_controller(click_gesture);

        // 3b. Right-click (Color picker src toggle OR Context Menu)
        let rclick = GestureClick::new();
        rclick.set_button(gdk4::BUTTON_SECONDARY);
        let state_rc = state.clone();
        let area_weak_rc = area.downgrade();
        let ctx_cb = on_context_menu.clone();
        rclick.connect_pressed(move |_, _, x, y| {
            let is_picker = {
                let mut s = state_rc.borrow_mut();
                if s.color_picker_active || s.color_picker_pinned {
                    s.color_picker_show_original = !s.color_picker_show_original;
                    true
                } else {
                    false
                }
            };
            if is_picker {
                if let Some(a) = area_weak_rc.upgrade() {
                    a.queue_draw();
                }
            } else if let Some(ref cb) = *ctx_cb.borrow() {
                cb(x, y);
            }
        });
        area.add_controller(rclick);

        // 4. Scroll / Zoom controller (or cycle color picker format)
        let scroll_controller = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
        let state_scroll = state.clone();
        let area_weak_scroll = area.downgrade();
        let zoom_cb_scroll = on_zoom_changed.clone();
        let zoom_animating_scroll = zoom_animating.clone();
        scroll_controller.connect_scroll(move |_, _, dy| {
            if dy == 0.0 {
                return glib::Propagation::Proceed;
            }
            {
                let mut s = state_scroll.borrow_mut();
                if s.color_picker_active || s.color_picker_pinned {
                    s.color_picker_format = s.color_picker_format.next();
                    drop(s);
                    if let Some(a) = area_weak_scroll.upgrade() {
                        a.queue_draw();
                    }
                    return glib::Propagation::Stop;
                }
                if s.crop_mode {
                    return glib::Propagation::Proceed;
                }
            }

            let zoom_pct = {
                let mut s = state_scroll.borrow_mut();
                let factor = 1.15f64.powf(-dy.clamp(-4.0, 4.0));
                let new_zoom = (s.zoom * factor).clamp(0.05, 64.0);
                s.zoom = new_zoom;
                s.is_fit = false;
                (s.zoom * 100.0).round() as u32
            };

            if let Some(ref cb) = *zoom_cb_scroll.borrow() {
                cb(zoom_pct);
            }

            if let Some(a) = area_weak_scroll.upgrade() {
                start_zoom_animation(&a, state_scroll.clone(), zoom_animating_scroll.clone());
                a.queue_draw();
            }

            glib::Propagation::Stop
        });
        area.add_controller(scroll_controller);

        // 5. Drop target
        let drop_target = DropTarget::new(gdk4::FileList::static_type(), gdk4::DragAction::COPY);
        let drop_cb = on_drop_files.clone();
        drop_target.connect_drop(move |_, val, _, _| {
            if let Ok(file_list) = val.get::<gdk4::FileList>() {
                let paths: Vec<PathBuf> = file_list
                    .files()
                    .into_iter()
                    .filter_map(|f| f.path())
                    .collect();
                if !paths.is_empty() {
                    if let Some(ref cb) = *drop_cb.borrow() {
                        cb(paths);
                    }
                    return true;
                }
            }
            false
        });
        area.add_controller(drop_target);

        Self {
            area,
            state,
            on_zoom_changed,
            on_crop_applied,
            on_drop_files,
            on_histogram,
            on_toast,
            on_context_menu,
            rendering,
            zoom_animating,
        }
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.area
    }

    pub fn set_accent_color(&self, rgb: (f64, f64, f64)) {
        self.state.borrow_mut().accent_rgb = rgb;
        self.area.queue_draw();
    }

    pub fn set_pixel_grid_enabled(&self, enabled: bool) {
        self.state.borrow_mut().pixel_grid_enabled = enabled;
        self.area.queue_draw();
    }

    pub fn is_pixel_grid_enabled(&self) -> bool {
        self.state.borrow().pixel_grid_enabled
    }

    pub fn set_color_picker_active(&self, active: bool) {
        let mut s = self.state.borrow_mut();
        s.color_picker_active = active;
        let show = active || s.color_picker_pinned;
        drop(s);
        self.area
            .set_cursor_from_name(if show { Some("crosshair") } else { None });
        self.area.queue_draw();
    }

    pub fn toggle_color_picker_pinned(&self) -> bool {
        let mut s = self.state.borrow_mut();
        s.color_picker_pinned = !s.color_picker_pinned;
        let show = s.color_picker_pinned || s.color_picker_active;
        drop(s);
        self.area
            .set_cursor_from_name(if show { Some("crosshair") } else { None });
        self.area.queue_draw();
        show
    }

    pub fn set_auto_hide_cursor(&self, enabled: bool) {
        self.state.borrow_mut().auto_hide_cursor = enabled;
        if !enabled {
            self.area.set_cursor_from_name(None);
        }
    }

    pub fn set_image(&self, img: Arc<DecodedImage>) {
        // Materialize ONLY compact mips (<= 2048px) on the main thread (~0.7 ms total).
        // Larger mips and the full 45 MP surface are wrapped lazily only when zooming in.
        let mut mip_surfaces = Vec::new();
        for lvl in img.mip_levels.iter() {
            if lvl.width.max(lvl.height) <= 2048
                && let Ok(surf) =
                    crate::image_loader::cairo_data_to_surface(&lvl.bgra, lvl.width, lvl.height)
            {
                mip_surfaces.push((surf, lvl.scale));
            }
        }
        let surface = if mip_surfaces.is_empty() {
            crate::image_loader::cairo_data_to_surface(&img.cairo_data, img.width, img.height).ok()
        } else {
            None
        };
        let hist = img.histogram.clone();

        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.image = Some(img.clone());
            s.edits = ImageEdits::default();
            s.crop_mode = false;
            s.crop_rect = [0.1, 0.1, 0.8, 0.8];
            s.rendered_width = img.width;
            s.rendered_height = img.height;
            s.rendered_surface = surface;
            s.rendered_rgba = None;
            s.mip_surfaces = mip_surfaces;
            s.is_fit = true;
            s.fit_mode = FitMode::Fit;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
            s.zoom = self.fit_scale(img.width, img.height, FitMode::Fit);
            s.display_zoom = s.zoom;
            (s.zoom * 100.0).round() as u32
        };

        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(zoom_pct);
        }
        if let Some(ref cb) = *self.on_histogram.borrow() {
            cb(hist);
        }
        self.area.queue_draw();
    }

    pub fn rendered_dimensions(&self) -> (u32, u32) {
        let s = self.state.borrow();
        (s.rendered_width, s.rendered_height)
    }

    /// Replaces the displayed image pixels directly for animated images & video
    /// playback without resetting zoom, pan, edits, or crop state.
    pub fn set_frame_rgba(&self, rgba: Arc<image::RgbaImage>) {
        let w = rgba.width();
        let h = rgba.height();
        let edits = self.state.borrow().edits.clone();
        let display = if edits.has_any_edits() {
            let dyn_img = image::DynamicImage::ImageRgba8((*rgba).clone());
            Arc::new(crate::image_ops::apply_all_edits(&dyn_img, &edits).into_rgba8())
        } else {
            rgba
        };
        let dw = display.width();
        let dh = display.height();
        if let Ok(surf) = rgba_to_cairo_surface(&display) {
            let mut s = self.state.borrow_mut();
            s.rendered_width = dw;
            s.rendered_height = dh;
            s.rendered_surface = Some(surf);
            s.rendered_rgba = Some(display);
            s.mip_surfaces.clear();
            if s.is_fit && (dw != w || dh != h || s.zoom <= 0.0) {
                s.zoom = compute_fit_scale(
                    self.area.width() as f64,
                    self.area.height() as f64,
                    dw as f64,
                    dh as f64,
                    s.fit_mode,
                );
                s.display_zoom = s.zoom;
            }
            drop(s);
            self.area.queue_draw();
        }
    }

    /// Gets the currently rendered RGBA image lazily (for Copy Image or Export Frame).
    pub fn get_rendered_rgba(&self) -> Option<Arc<image::RgbaImage>> {
        let rendered = self.state.borrow().rendered_rgba.clone();
        if let Some(rgba) = rendered {
            return Some(rgba);
        }
        let (img, edits) = {
            let s = self.state.borrow();
            (s.image.clone()?, s.edits.clone())
        };
        let base = Arc::new(crate::image_loader::bgra_to_rgba_image(
            &img.cairo_data,
            img.width,
            img.height,
        ));
        if edits.has_any_edits() {
            Some(Arc::new(
                crate::image_ops::apply_all_edits(
                    &image::DynamicImage::ImageRgba8((*base).clone()),
                    &edits,
                )
                .into_rgba8(),
            ))
        } else {
            Some(base)
        }
    }

    /// Silently updates the active `DecodedImage` (e.g., when switching DDS mip/face/layer)
    /// while preserving fit mode.
    pub fn replace_subresource(&self, img: Arc<DecodedImage>) {
        let edits = self.get_edits();
        let mut mip_surfaces = Vec::new();
        for lvl in img.mip_levels.iter() {
            if lvl.width.max(lvl.height) <= 2048
                && let Ok(surf) =
                    crate::image_loader::cairo_data_to_surface(&lvl.bgra, lvl.width, lvl.height)
            {
                mip_surfaces.push((surf, lvl.scale));
            }
        }
        let surface = if mip_surfaces.is_empty() {
            crate::image_loader::cairo_data_to_surface(&img.cairo_data, img.width, img.height).ok()
        } else {
            None
        };
        let hist = img.histogram.clone();
        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.image = Some(img.clone());
            s.rendered_width = img.width;
            s.rendered_height = img.height;
            s.rendered_surface = surface;
            s.rendered_rgba = None;
            s.mip_surfaces = mip_surfaces;
            if s.is_fit {
                s.zoom = self.fit_scale(img.width, img.height, s.fit_mode);
                s.display_zoom = s.zoom;
            }
            (s.zoom * 100.0).round() as u32
        };
        if edits.has_any_edits() {
            self.re_render_edits();
        } else {
            if let Some(ref cb) = *self.on_zoom_changed.borrow() {
                cb(zoom_pct);
            }
            if let Some(ref cb) = *self.on_histogram.borrow() {
                cb(hist);
            }
            self.area.queue_draw();
        }
    }

    pub fn re_render_edits(&self) {
        if self.rendering.get() {
            return;
        }
        let (loaded, edits) = {
            let s = self.state.borrow();
            let Some(loaded) = s.image.clone() else {
                return;
            };
            (loaded, s.edits.clone())
        };
        self.rendering.set(true);
        let (sender, receiver) = std::sync::mpsc::channel();
        let image = loaded.clone();
        let job_edits = edits.clone();
        crate::image_loader::run_background(move || {
            let pure_geometry = !job_edits.has_adjustments()
                && job_edits.crop_rect.is_none()
                && image.hdr.is_none();
            let (data, width, height, rgba, hist) = if pure_geometry
                && job_edits.has_geometry_edits()
            {
                let mut bgra = (*image.cairo_data).clone();
                let (mut w, mut h) = (image.width, image.height);
                let ori = match job_edits.rotation {
                    90 => 6,
                    180 => 3,
                    270 => 8,
                    _ => 1,
                };
                if ori != 1 {
                    (bgra, w, h) = crate::turbojpeg_loader::apply_orientation_bgra(bgra, w, h, ori);
                }
                if job_edits.flip_h {
                    (bgra, w, h) = crate::turbojpeg_loader::apply_orientation_bgra(bgra, w, h, 2);
                }
                if job_edits.flip_v {
                    (bgra, w, h) = crate::turbojpeg_loader::apply_orientation_bgra(bgra, w, h, 4);
                }
                let hist = image.histogram.clone();
                (bgra, w, h, None, hist)
            } else {
                let base = image.dynamic_image();
                let processed = apply_all_edits_with_hdr(&base, image.hdr.as_deref(), &job_edits);
                let width = processed.width();
                let height = processed.height();
                let rgba = Arc::new(processed.into_rgba8());
                let hist = Histogram::from_rgba(&rgba);
                let data = crate::image_loader::rgba_to_argb32_bytes(&rgba);
                (data, width, height, Some(rgba), hist)
            };
            let mips = crate::image_loader::build_mip_pyramid_bgra(&data, width, height);
            let _ = sender.send((data, mips, rgba, hist, width, height));
        });
        let viewport = self.clone();
        glib::timeout_add_local(Duration::from_millis(8), move || {
            match receiver.try_recv() {
                Ok((data, mips, rgba, hist, width, height)) => {
                    viewport.rendering.set(false);
                    let is_current = viewport
                        .state
                        .borrow()
                        .image
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &loaded));
                    if is_current && viewport.get_edits() == edits {
                        let mut mip_surfaces = Vec::new();
                        for lvl in mips {
                            if lvl.width.max(lvl.height) <= 2048
                                && let Ok(surf) = crate::image_loader::cairo_data_to_surface(
                                    &lvl.bgra, lvl.width, lvl.height,
                                )
                            {
                                mip_surfaces.push((surf, lvl.scale));
                            }
                        }
                        if let Ok(surface) =
                            crate::image_loader::cairo_owned_data_to_surface(data, width, height)
                        {
                            let mut s = viewport.state.borrow_mut();
                            s.rendered_width = width;
                            s.rendered_height = height;
                            s.rendered_surface = Some(surface);
                            s.rendered_rgba = rgba;
                            s.mip_surfaces = mip_surfaces;
                            if s.is_fit {
                                s.zoom = viewport.fit_scale(width, height, s.fit_mode);
                            }
                        }
                        viewport.zoom_changed();
                        if let Some(ref cb) = *viewport.on_histogram.borrow() {
                            cb(hist);
                        }
                        viewport.area.queue_draw();
                    } else if viewport.get_edits().has_any_edits() || is_current {
                        viewport.re_render_edits();
                    }
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => {
                    viewport.rendering.set(false);
                    glib::ControlFlow::Break
                }
            }
        });
    }

    pub fn zoom_in(&self) {
        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.zoom = (s.zoom * 1.25).min(64.0);
            s.is_fit = false;
            (s.zoom * 100.0).round() as u32
        };
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(zoom_pct);
        }
        start_zoom_animation(&self.area, self.state.clone(), self.zoom_animating.clone());
        self.area.queue_draw();
    }

    pub fn zoom_out(&self) {
        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.zoom = (s.zoom / 1.25).max(0.05);
            s.is_fit = false;
            (s.zoom * 100.0).round() as u32
        };
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(zoom_pct);
        }
        start_zoom_animation(&self.area, self.state.clone(), self.zoom_animating.clone());
        self.area.queue_draw();
    }

    pub fn zoom_100(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.zoom = 1.0;
            s.is_fit = false;
            s.fit_mode = FitMode::OneToOne;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
        }
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(100);
        }
        start_zoom_animation(&self.area, self.state.clone(), self.zoom_animating.clone());
        self.area.queue_draw();
    }

    pub fn zoom_fit(&self) {
        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.is_fit = true;
            s.fit_mode = FitMode::Fit;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
            s.zoom = self.fit_scale(s.rendered_width, s.rendered_height, FitMode::Fit);
            s.display_zoom = s.zoom;
            (s.zoom * 100.0).round() as u32
        };
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(zoom_pct);
        }
        self.area.queue_draw();
    }

    pub fn zoom_fill(&self) {
        let zoom_pct = {
            let mut s = self.state.borrow_mut();
            s.is_fit = true;
            s.fit_mode = FitMode::Fill;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
            s.zoom = self.fit_scale(s.rendered_width, s.rendered_height, FitMode::Fill);
            s.display_zoom = s.zoom;
            (s.zoom * 100.0).round() as u32
        };
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(zoom_pct);
        }
        self.area.queue_draw();
    }

    pub fn get_zoom_pct(&self) -> u32 {
        (self.state.borrow().zoom * 100.0).round() as u32
    }

    pub fn rotate_cw(&self) {
        self.state.borrow_mut().edits.rotate_cw();
        self.re_render_edits();
    }

    pub fn rotate_ccw(&self) {
        self.state.borrow_mut().edits.rotate_ccw();
        self.re_render_edits();
    }

    pub fn flip_h(&self) {
        self.state.borrow_mut().edits.toggle_flip_h();
        self.re_render_edits();
    }

    pub fn flip_v(&self) {
        self.state.borrow_mut().edits.toggle_flip_v();
        self.re_render_edits();
    }

    pub fn toggle_crop(&self) -> bool {
        if self.state.borrow().image.is_none() {
            return false;
        }
        if self.rendering.get() && !self.state.borrow().crop_mode {
            return false;
        }
        let active = {
            let mut s = self.state.borrow_mut();
            s.crop_mode = !s.crop_mode;
            if s.crop_mode {
                s.crop_ratio = CropRatio::Freeform;
                s.crop_rect = [0.1, 0.1, 0.8, 0.8];
            }
            s.crop_mode
        };
        self.area.queue_draw();
        active
    }

    pub fn set_crop_ratio(&self, ratio: CropRatio) {
        {
            let mut s = self.state.borrow_mut();
            s.crop_ratio = ratio;
            if let Some(target_ratio) = ratio.ratio() {
                let img_w = s.rendered_width.max(1) as f64;
                let img_h = s.rendered_height.max(1) as f64;
                let img_aspect = img_w / img_h;
                let norm_ratio = target_ratio / img_aspect;

                let mut cw: f64;
                let mut ch: f64;
                if norm_ratio <= 1.0 {
                    ch = 0.8;
                    cw = (ch * norm_ratio).min(0.9);
                    ch = cw / norm_ratio;
                } else {
                    cw = 0.8;
                    ch = (cw / norm_ratio).min(0.9);
                    cw = ch * norm_ratio;
                }
                let cx = ((1.0 - cw) / 2.0).clamp(0.0, 1.0 - cw);
                let cy = ((1.0 - ch) / 2.0).clamp(0.0, 1.0 - ch);
                s.crop_rect = [cx, cy, cw, ch];
            }
        }
        self.area.queue_draw();
    }

    pub fn apply_crop(&self) {
        {
            let mut s = self.state.borrow_mut();
            if s.crop_mode {
                let rect = s.crop_rect;
                s.edits.add_crop(rect);
                s.crop_mode = false;
            }
        }
        self.re_render_edits();
        if let Some(ref cb) = *self.on_crop_applied.borrow() {
            cb();
        }
    }

    pub fn cancel_crop(&self) {
        self.state.borrow_mut().crop_mode = false;
        self.area.queue_draw();
    }

    pub fn is_in_crop_mode(&self) -> bool {
        self.state.borrow().crop_mode
    }

    pub fn update_edits_adjustments(&self, edits_update: &ImageEdits) {
        {
            let mut s = self.state.borrow_mut();
            s.edits.exposure = edits_update.exposure;
            s.edits.contrast = edits_update.contrast;
            s.edits.saturation = edits_update.saturation;
            s.edits.warmth = edits_update.warmth;
            s.edits.hue = edits_update.hue;
            s.edits.gamma = edits_update.gamma;
            s.edits.black_point = edits_update.black_point;
            s.edits.midtones = edits_update.midtones;
            s.edits.white_point = edits_update.white_point;
        }
        self.re_render_edits();
    }

    pub fn get_edits(&self) -> ImageEdits {
        self.state.borrow().edits.clone()
    }

    pub fn get_current_image(&self) -> Option<Arc<DecodedImage>> {
        self.state.borrow().image.clone()
    }

    pub fn begin_loading(&self) {
        let mut s = self.state.borrow_mut();
        s.image = None;
        s.edits = ImageEdits::default();
        s.crop_mode = false;
        s.rendered_surface = None;
        s.rendered_rgba = None;
        s.mip_surfaces.clear();
        s.rendered_width = 0;
        s.rendered_height = 0;
        drop(s);
        self.area.queue_draw();
    }

    fn fit_scale(&self, width: u32, height: u32, mode: FitMode) -> f64 {
        compute_fit_scale(
            self.area.width() as f64,
            self.area.height() as f64,
            width as f64,
            height as f64,
            mode,
        )
    }

    fn zoom_changed(&self) {
        if let Some(ref cb) = *self.on_zoom_changed.borrow() {
            cb(self.get_zoom_pct());
        }
    }

    pub fn connect_zoom_changed<F: Fn(u32) + 'static>(&self, callback: F) {
        *self.on_zoom_changed.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_drop_files<F: Fn(Vec<PathBuf>) + 'static>(&self, callback: F) {
        *self.on_drop_files.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_crop_applied<F: Fn() + 'static>(&self, callback: F) {
        *self.on_crop_applied.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_histogram<F: Fn(Histogram) + 'static>(&self, callback: F) {
        *self.on_histogram.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_toast<F: Fn(&str) + 'static>(&self, callback: F) {
        *self.on_toast.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_context_menu<F: Fn(f64, f64) + 'static>(&self, callback: F) {
        *self.on_context_menu.borrow_mut() = Some(Box::new(callback));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crop_ratios() {
        assert_eq!(CropRatio::Freeform.ratio(), None);
        assert!((CropRatio::Square.ratio().unwrap() - 1.0).abs() < 1e-6);
        assert!((CropRatio::SixteenNine.ratio().unwrap() - (16.0 / 9.0)).abs() < 1e-6);
    }

    #[test]
    fn test_fit_modes() {
        assert!((compute_fit_scale(800.0, 600.0, 1600.0, 600.0, FitMode::Fit) - 0.5).abs() < 1e-6);
        assert!((compute_fit_scale(800.0, 600.0, 1600.0, 600.0, FitMode::Fill) - 1.0).abs() < 1e-6);
        assert!(
            (compute_fit_scale(800.0, 600.0, 200.0, 100.0, FitMode::OneToOne) - 1.0).abs() < 1e-6
        );
    }
}
