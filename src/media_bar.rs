//! Floating glass pill bar for animated images (GIF, APNG, animated WebP, JXL,
//! HEICS, AVIFS) and videos (MP4, MKV, MOV, WebM, etc.).
//!
//! Styled identically to Omaview's `.crop-pill` / `.floating-pill` glassmorphic
//! chrome, positioned cleanly above the bottom toolbar only when media is active.

use crate::media_loader::{MediaInfo, MediaKind, format_duration};
use crate::util::Callback;
use gtk4::prelude::*;
use gtk4::{Box, Button, Label, Orientation, Scale};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub struct MediaBar {
    container: Box,
    btn_play: Button,
    scale: Scale,
    time_label: Label,
    btn_speed: Button,
    btn_loop: Button,
    btn_mute: Button,
    btn_trim_in: Button,
    btn_trim_out: Button,
    btn_trim_export: Button,

    suppress_seek: Rc<Cell<bool>>,
    is_video: Rc<Cell<bool>>,
    speed_idx: Rc<Cell<usize>>,

    on_toggle_play: Callback<dyn Fn()>,
    on_step_frame: Callback<dyn Fn(i32)>,
    on_seek: Callback<dyn Fn(f64)>,
    on_speed_changed: Callback<dyn Fn(f64)>,
    on_toggle_loop: Callback<dyn Fn()>,
    on_toggle_mute: Callback<dyn Fn()>,
    on_set_trim_in: Callback<dyn Fn()>,
    on_set_trim_out: Callback<dyn Fn()>,
    on_export_trim: Callback<dyn Fn()>,
    on_export_frame: Callback<dyn Fn()>,
}

const SPEEDS: [f64; 4] = [0.25, 0.5, 1.0, 2.0];

impl MediaBar {
    pub fn new() -> Self {
        let container = Box::new(Orientation::Horizontal, 4);
        container.add_css_class("media-pill");
        container.set_halign(gtk4::Align::Center);
        container.set_valign(gtk4::Align::Center);
        container.set_margin_bottom(6);
        container.set_visible(false);

        let make_btn = |icon: &str, tooltip: &str| -> Button {
            let btn = Button::from_icon_name(icon);
            btn.set_has_frame(false);
            btn.set_tooltip_text(Some(tooltip));
            btn.add_css_class("media-pill-btn");
            btn
        };

        let btn_prev_frame = make_btn("media-skip-backward-symbolic", "Previous Frame (Shift+←)");
        let btn_play = make_btn("media-playback-pause-symbolic", "Play / Pause (Space)");
        let btn_next_frame = make_btn("media-skip-forward-symbolic", "Next Frame (Shift+→)");

        let scale = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.001);
        scale.set_draw_value(false);
        scale.set_size_request(240, -1);
        scale.add_css_class("media-scrub-scale");

        let time_label = Label::new(Some("0:00 / 0:00"));
        time_label.add_css_class("media-time-label");
        time_label.set_width_chars(12);

        let btn_speed = Button::with_label("1×");
        btn_speed.set_has_frame(false);
        btn_speed.set_tooltip_text(Some("Playback Speed"));
        btn_speed.add_css_class("media-pill-text-btn");

        let btn_loop = make_btn("media-playlist-repeat-symbolic", "Loop Playback");
        btn_loop.add_css_class("active-highlight");

        let btn_mute = make_btn("audio-volume-muted-symbolic", "Toggle Audio");
        btn_mute.set_visible(false);

        let btn_trim_in = Button::with_label("[");
        btn_trim_in.set_has_frame(false);
        btn_trim_in.set_tooltip_text(Some("Set Trim Start ([)"));
        btn_trim_in.add_css_class("media-pill-text-btn");
        btn_trim_in.set_visible(false);

        let btn_trim_out = Button::with_label("]");
        btn_trim_out.set_has_frame(false);
        btn_trim_out.set_tooltip_text(Some("Set Trim End (])"));
        btn_trim_out.add_css_class("media-pill-text-btn");
        btn_trim_out.set_visible(false);

        let btn_trim_export = make_btn("edit-cut-symbolic", "Export Trimmed Clip");
        btn_trim_export.set_visible(false);

        let btn_export_frame = make_btn("camera-photo-symbolic", "Export Current Frame");

        container.append(&btn_prev_frame);
        container.append(&btn_play);
        container.append(&btn_next_frame);
        container.append(&scale);
        container.append(&time_label);
        container.append(&btn_speed);
        container.append(&btn_loop);
        container.append(&btn_mute);
        container.append(&btn_trim_in);
        container.append(&btn_trim_out);
        container.append(&btn_trim_export);
        container.append(&btn_export_frame);

        let suppress_seek = Rc::new(Cell::new(false));
        let is_video = Rc::new(Cell::new(false));
        let speed_idx = Rc::new(Cell::new(2usize)); // 1.0x

        let on_toggle_play: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_step_frame: Callback<dyn Fn(i32)> = Rc::new(RefCell::new(None));
        let on_seek: Callback<dyn Fn(f64)> = Rc::new(RefCell::new(None));
        let on_speed_changed: Callback<dyn Fn(f64)> = Rc::new(RefCell::new(None));
        let on_toggle_loop: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_toggle_mute: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_set_trim_in: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_set_trim_out: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_export_trim: Callback<dyn Fn()> = Rc::new(RefCell::new(None));
        let on_export_frame: Callback<dyn Fn()> = Rc::new(RefCell::new(None));

        let cb = on_toggle_play.clone();
        btn_play.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_step_frame.clone();
        btn_prev_frame.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f(-1);
            }
        });
        let cb = on_step_frame.clone();
        btn_next_frame.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f(1);
            }
        });

        let cb = on_seek.clone();
        let sup = suppress_seek.clone();
        scale.connect_value_changed(move |s| {
            if !sup.get()
                && let Some(ref f) = *cb.borrow()
            {
                f(s.value());
            }
        });

        let cb = on_speed_changed.clone();
        let sidx = speed_idx.clone();
        let sbtn = btn_speed.clone();
        btn_speed.connect_clicked(move |_| {
            let next = (sidx.get() + 1) % SPEEDS.len();
            sidx.set(next);
            let sp = SPEEDS[next];
            sbtn.set_label(match next {
                0 => "0.25×",
                1 => "0.5×",
                2 => "1×",
                _ => "2×",
            });
            if let Some(ref f) = *cb.borrow() {
                f(sp);
            }
        });

        let cb = on_toggle_loop.clone();
        btn_loop.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_toggle_mute.clone();
        btn_mute.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_set_trim_in.clone();
        btn_trim_in.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_set_trim_out.clone();
        btn_trim_out.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_export_trim.clone();
        btn_trim_export.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });
        let cb = on_export_frame.clone();
        btn_export_frame.connect_clicked(move |_| {
            if let Some(ref f) = *cb.borrow() {
                f();
            }
        });

        Self {
            container,
            btn_play,
            scale,
            time_label,
            btn_speed,
            btn_loop,
            btn_mute,
            btn_trim_in,
            btn_trim_out,
            btn_trim_export,
            suppress_seek,
            is_video,
            speed_idx,
            on_toggle_play,
            on_step_frame,
            on_seek,
            on_speed_changed,
            on_toggle_loop,
            on_toggle_mute,
            on_set_trim_in,
            on_set_trim_out,
            on_export_trim,
            on_export_frame,
        }
    }

    pub fn widget(&self) -> &Box {
        &self.container
    }

    pub fn configure_for_media(&self, info: &MediaInfo) {
        let vid = info.kind == MediaKind::Video;
        self.is_video.set(vid);
        self.speed_idx.set(2);
        self.btn_speed.set_label("1×");
        self.btn_mute.set_visible(vid && info.has_audio);
        self.btn_trim_in.set_visible(vid);
        self.btn_trim_out.set_visible(vid);
        self.btn_trim_export.set_visible(vid);

        self.suppress_seek.set(true);
        let max_val = if vid {
            info.duration_secs.max(0.01)
        } else {
            info.frame_count.saturating_sub(1).max(1) as f64
        };
        self.scale.set_range(0.0, max_val);
        self.scale.set_value(0.0);
        self.suppress_seek.set(false);
        self.set_playing(true);
        self.set_muted(true);
        self.update_progress_video(0.0, info.duration_secs, None, None);
        if !vid {
            self.update_progress_frame(0, info.frame_count);
        }
        self.container.set_visible(true);
    }

    pub fn hide(&self) {
        self.container.set_visible(false);
    }

    pub fn set_playing(&self, playing: bool) {
        self.btn_play.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
    }

    pub fn set_loop(&self, looping: bool) {
        if looping {
            self.btn_loop.add_css_class("active-highlight");
        } else {
            self.btn_loop.remove_css_class("active-highlight");
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.btn_mute.set_icon_name(if muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        });
    }

    pub fn update_progress_frame(&self, frame_idx: usize, total: usize) {
        self.suppress_seek.set(true);
        self.scale.set_value(frame_idx as f64);
        self.suppress_seek.set(false);
        self.time_label
            .set_text(&format!("{} / {}", frame_idx + 1, total.max(1)));
    }

    pub fn update_progress_video(
        &self,
        pos_secs: f64,
        dur_secs: f64,
        trim_in: Option<f64>,
        trim_out: Option<f64>,
    ) {
        self.suppress_seek.set(true);
        self.scale
            .set_value(pos_secs.clamp(0.0, dur_secs.max(0.01)));
        self.suppress_seek.set(false);
        let mut text = format!(
            "{} / {}",
            format_duration(pos_secs),
            format_duration(dur_secs)
        );
        if trim_in.is_some() || trim_out.is_some() {
            let s = trim_in.map_or("0:00".to_string(), format_duration);
            let e = trim_out.map_or_else(|| format_duration(dur_secs), format_duration);
            text = format!("{}  [{s}–{e}]", format_duration(pos_secs));
        }
        self.time_label.set_text(&text);
    }

    pub fn connect_toggle_play<F: Fn() + 'static>(&self, f: F) {
        *self.on_toggle_play.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_step_frame<F: Fn(i32) + 'static>(&self, f: F) {
        *self.on_step_frame.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_seek<F: Fn(f64) + 'static>(&self, f: F) {
        *self.on_seek.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_speed_changed<F: Fn(f64) + 'static>(&self, f: F) {
        *self.on_speed_changed.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_toggle_loop<F: Fn() + 'static>(&self, f: F) {
        *self.on_toggle_loop.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_toggle_mute<F: Fn() + 'static>(&self, f: F) {
        *self.on_toggle_mute.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_set_trim_in<F: Fn() + 'static>(&self, f: F) {
        *self.on_set_trim_in.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_set_trim_out<F: Fn() + 'static>(&self, f: F) {
        *self.on_set_trim_out.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_export_trim<F: Fn() + 'static>(&self, f: F) {
        *self.on_export_trim.borrow_mut() = Some(std::boxed::Box::new(f));
    }
    pub fn connect_export_frame<F: Fn() + 'static>(&self, f: F) {
        *self.on_export_frame.borrow_mut() = Some(std::boxed::Box::new(f));
    }
}
