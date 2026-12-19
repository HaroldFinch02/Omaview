use crate::image_ops::{Histogram, ImageEdits};
use crate::util::Callback;
use gtk4::prelude::*;
use gtk4::{
    Box, Button, CheckButton, DrawingArea, Label, Orientation, Popover, Scale, ScrolledWindow,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub struct BottomToolbar {
    container: Box,
    btn_prev: Button,
    btn_grid: Button,
    btn_zoom_in: Button,
    btn_zoom_indicator: Button,
    btn_zoom_out: Button,
    btn_crop: Button,
    btn_rotate_cw: Button,
    btn_picker: Button,
    btn_info: Button,
    btn_open_raw: Button,
    btn_trash: Button,
    btn_save: Button,

    adjustments_popover: Popover,
    histogram_area: DrawingArea,
    histogram_data: Rc<RefCell<Histogram>>,
    hdr_mode: Rc<Cell<bool>>,
    exposure_lbl: Label,
    exposure_val_lbl: Label,
    scale_exposure: Scale,
    scale_black: Scale,
    scale_midtones: Scale,
    scale_white: Scale,
    scale_contrast: Scale,
    scale_saturation: Scale,
    scale_warmth: Scale,
    scale_hue: Scale,
    scale_gamma: Scale,
    chk_pixel_grid: CheckButton,
    resetting_adjustments: Rc<Cell<bool>>,

    on_pixel_grid_toggled: Callback<dyn Fn(bool)>,
    on_auto_hide_cursor_toggled: Callback<dyn Fn(bool)>,
}

impl BottomToolbar {
    pub fn new() -> Self {
        let container = Box::new(Orientation::Horizontal, 3);
        container.add_css_class("floating-pill");
        container.set_halign(gtk4::Align::Center);
        container.set_valign(gtk4::Align::Center);
        container.set_margin_bottom(0);

        let make_btn = |icon: &str, tooltip: &str| -> Button {
            let btn = Button::from_icon_name(icon);
            btn.set_tooltip_text(Some(tooltip));
            btn.set_has_frame(false);
            btn
        };

        let btn_prev = make_btn("go-previous-symbolic", "Previous Image (k / ← / Backspace)");
        container.append(&btn_prev);

        let btn_grid = make_btn("view-grid-symbolic", "Toggle Filmstrip (g)");
        btn_grid.add_css_class("active-highlight");
        container.append(&btn_grid);

        let btn_zoom_in = make_btn("zoom-in-symbolic", "Zoom In (+ / Ctrl+↑)");
        container.append(&btn_zoom_in);

        let btn_zoom_indicator = Button::new();
        btn_zoom_indicator.set_has_frame(false);
        btn_zoom_indicator.set_tooltip_text(Some("Toggle Fit / 100% (0 / f)"));
        btn_zoom_indicator.add_css_class("zoom-indicator-box");

        let dot = Box::new(Orientation::Horizontal, 0);
        dot.add_css_class("zoom-indicator-dot");
        dot.set_halign(gtk4::Align::Center);
        dot.set_valign(gtk4::Align::Center);
        btn_zoom_indicator.set_child(Some(&dot));
        container.append(&btn_zoom_indicator);

        let btn_zoom_out = make_btn("zoom-out-symbolic", "Zoom Out (- / Ctrl+↓)");
        container.append(&btn_zoom_out);

        let btn_crop = make_btn("edit-cut-symbolic", "Crop Mode (c)");
        container.append(&btn_crop);

        let btn_rotate_cw = make_btn(
            "object-rotate-right-symbolic",
            "Rotate 90° CW (r / Shift+R)",
        );
        container.append(&btn_rotate_cw);

        let btn_adjust = make_btn("preferences-color-symbolic", "Adjustments & Levels (a / e)");
        container.append(&btn_adjust);

        let btn_picker = make_btn(
            "color-select-symbolic",
            "Color Picker (Hold Alt or Shift+C)",
        );
        container.append(&btn_picker);

        let btn_info = make_btn("dialog-information-symbolic", "Image Info / EXIF (i)");
        container.append(&btn_info);

        let btn_open_raw = make_btn(
            "camera-photo-symbolic",
            "Open RAW in External Editor (Ctrl+O / o)",
        );
        btn_open_raw.set_visible(false);
        container.append(&btn_open_raw);

        let btn_trash = make_btn("user-trash-symbolic", "Move to Trash (Delete / d)");
        container.append(&btn_trash);

        let btn_save = make_btn("document-save-symbolic", "Save Changes (Ctrl+S / s)");
        btn_save.add_css_class("toolbar-save-btn");
        btn_save.set_visible(false);
        container.append(&btn_save);

        // Adjustments Popover with Live Histogram + Levels + HDR Exposure + Hue/Gamma + View Options
        let adjustments_popover = Popover::new();
        adjustments_popover.add_css_class("adjustments-panel");
        adjustments_popover.set_offset(0, -10);
        adjustments_popover.set_parent(&btn_adjust);

        let pop_key = gtk4::EventControllerKey::new();
        pop_key.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let pop_for_key = adjustments_popover.downgrade();
        pop_key.connect_key_pressed(move |_, key, _, state| {
            let no_mods = !state.contains(gdk4::ModifierType::CONTROL_MASK)
                && !state.contains(gdk4::ModifierType::ALT_MASK);
            if no_mods
                && matches!(
                    key,
                    gdk4::Key::a | gdk4::Key::A | gdk4::Key::e | gdk4::Key::E | gdk4::Key::Escape
                )
            {
                if let Some(p) = pop_for_key.upgrade() {
                    p.popdown();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        adjustments_popover.add_controller(pop_key);

        let outer_box = Box::new(Orientation::Vertical, 8);
        outer_box.set_size_request(280, -1);

        let adj_title = Label::new(None);
        adj_title.set_markup("<b>Adjustments &amp; Levels</b>");
        adj_title.set_halign(gtk4::Align::Start);
        outer_box.append(&adj_title);

        let histogram_data = Rc::new(RefCell::new(Histogram::default()));
        let histogram_area = DrawingArea::new();
        histogram_area.set_content_height(72);
        histogram_area.set_hexpand(true);
        histogram_area.add_css_class("histogram-canvas");
        let h_draw = histogram_data.clone();
        histogram_area.set_draw_func(move |_, cr, w, h| {
            let hist = h_draw.borrow();
            let fw = w as f64;
            let fh = h as f64;
            let max_c = hist.max_count.max(1) as f64;

            cr.set_source_rgba(0.0, 0.0, 0.0, 0.25);
            cr.rectangle(0.0, 0.0, fw, fh);
            let _ = cr.fill();

            let draw_channel = |bins: &[u32; 256], color: (f64, f64, f64, f64)| {
                cr.set_source_rgba(color.0, color.1, color.2, color.3);
                cr.move_to(0.0, fh);
                for (i, &count) in bins.iter().enumerate() {
                    let x = (i as f64 / 255.0) * fw;
                    let norm = (count as f64 / max_c).sqrt().clamp(0.0, 1.0);
                    let y = fh - norm * (fh - 4.0);
                    cr.line_to(x, y);
                }
                cr.line_to(fw, fh);
                cr.close_path();
                let _ = cr.fill();
            };

            draw_channel(&hist.r, (0.95, 0.35, 0.42, 0.32));
            draw_channel(&hist.g, (0.40, 0.85, 0.50, 0.32));
            draw_channel(&hist.b, (0.42, 0.62, 0.98, 0.32));
            draw_channel(&hist.luma, (0.95, 0.96, 1.0, 0.26));
        });
        outer_box.append(&histogram_area);

        let adj_box = Box::new(Orientation::Vertical, 4);
        adj_box.set_margin_end(6);

        let hdr_mode = Rc::new(Cell::new(false));
        let make_slider = |label_text: &str,
                           min: f64,
                           max: f64,
                           step: f64,
                           default: f64,
                           fmt: fn(f64, bool) -> String,
                           hdr_flag: Rc<Cell<bool>>|
         -> (Scale, Label, Label) {
            let row = Box::new(Orientation::Horizontal, 8);
            let lbl = Label::new(Some(label_text));
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_hexpand(true);

            let val_lbl = Label::new(Some(&fmt(default, hdr_flag.get())));
            val_lbl.set_width_chars(7);
            val_lbl.set_xalign(1.0);

            row.append(&lbl);
            row.append(&val_lbl);
            adj_box.append(&row);

            let scale = Scale::with_range(Orientation::Horizontal, min, max, step);
            scale.set_value(default);
            scale.set_hexpand(true);
            scale.set_draw_value(false);

            let val_clone = val_lbl.clone();
            scale.connect_value_changed(move |s| {
                val_clone.set_text(&fmt(s.value(), hdr_flag.get()));
            });

            adj_box.append(&scale);
            (scale, lbl, val_lbl)
        };

        let (scale_exposure, exposure_lbl, exposure_val_lbl) = make_slider(
            "Exposure",
            -100.0,
            100.0,
            1.0,
            0.0,
            |v, is_hdr| {
                if is_hdr {
                    format!("{:+.2} EV", v / 25.0)
                } else {
                    format!("{}", v.round() as i32)
                }
            },
            hdr_mode.clone(),
        );
        let (scale_black, _, _) = make_slider(
            "Black Point",
            0.0,
            95.0,
            1.0,
            0.0,
            |v, _| format!("{}%", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_midtones, _, _) = make_slider(
            "Midtones",
            0.2,
            3.0,
            0.02,
            1.0,
            |v, _| format!("{:.2}", v),
            hdr_mode.clone(),
        );
        let (scale_white, _, _) = make_slider(
            "White Point",
            5.0,
            100.0,
            1.0,
            100.0,
            |v, _| format!("{}%", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_contrast, _, _) = make_slider(
            "Contrast",
            -100.0,
            100.0,
            1.0,
            0.0,
            |v, _| format!("{}", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_saturation, _, _) = make_slider(
            "Saturation",
            -100.0,
            100.0,
            1.0,
            0.0,
            |v, _| format!("{}", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_warmth, _, _) = make_slider(
            "Warmth",
            -100.0,
            100.0,
            1.0,
            0.0,
            |v, _| format!("{}", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_hue, _, _) = make_slider(
            "Hue",
            -180.0,
            180.0,
            1.0,
            0.0,
            |v, _| format!("{}°", v.round() as i32),
            hdr_mode.clone(),
        );
        let (scale_gamma, _, _) = make_slider(
            "Gamma",
            0.2,
            3.0,
            0.02,
            1.0,
            |v, _| format!("{:.2}", v),
            hdr_mode.clone(),
        );

        let chk_pixel_grid = CheckButton::with_label("Pixel grid at 8×–24× zoom");
        chk_pixel_grid.set_active(true);
        chk_pixel_grid.set_margin_top(6);
        adj_box.append(&chk_pixel_grid);

        let chk_auto_hide_cursor = CheckButton::with_label("Hide pointer after inactivity");
        chk_auto_hide_cursor.set_active(true);
        adj_box.append(&chk_auto_hide_cursor);

        let scrolled = ScrolledWindow::new();
        scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scrolled.set_max_content_height(280);
        scrolled.set_propagate_natural_height(true);
        scrolled.set_child(Some(&adj_box));
        outer_box.append(&scrolled);

        let reset_btn = Button::with_label("Reset Adjustments");
        reset_btn.set_margin_top(4);
        let s_exp = scale_exposure.clone();
        let s_blk = scale_black.clone();
        let s_mid = scale_midtones.clone();
        let s_wht = scale_white.clone();
        let s_con = scale_contrast.clone();
        let s_sat = scale_saturation.clone();
        let s_wrm = scale_warmth.clone();
        let s_hue = scale_hue.clone();
        let s_gam = scale_gamma.clone();
        reset_btn.connect_clicked(move |_| {
            s_exp.set_value(0.0);
            s_blk.set_value(0.0);
            s_mid.set_value(1.0);
            s_wht.set_value(100.0);
            s_con.set_value(0.0);
            s_sat.set_value(0.0);
            s_wrm.set_value(0.0);
            s_hue.set_value(0.0);
            s_gam.set_value(1.0);
        });
        outer_box.append(&reset_btn);

        adjustments_popover.set_child(Some(&outer_box));

        let pop_clone = adjustments_popover.clone();
        btn_adjust.connect_clicked(move |_| {
            if pop_clone.is_visible() {
                pop_clone.popdown();
            } else {
                pop_clone.popup();
            }
        });

        let on_pixel_grid_toggled: Callback<dyn Fn(bool)> = Rc::new(RefCell::new(None));
        let on_auto_hide_cursor_toggled: Callback<dyn Fn(bool)> = Rc::new(RefCell::new(None));
        let pg_cb = on_pixel_grid_toggled.clone();
        chk_pixel_grid.connect_toggled(move |c| {
            if let Some(ref f) = *pg_cb.borrow() {
                f(c.is_active());
            }
        });
        let ah_cb = on_auto_hide_cursor_toggled.clone();
        chk_auto_hide_cursor.connect_toggled(move |c| {
            if let Some(ref f) = *ah_cb.borrow() {
                f(c.is_active());
            }
        });

        Self {
            container,
            btn_prev,
            btn_grid,
            btn_zoom_in,
            btn_zoom_indicator,
            btn_zoom_out,
            btn_crop,
            btn_rotate_cw,
            btn_picker,
            btn_info,
            btn_open_raw,
            btn_trash,
            btn_save,
            adjustments_popover,
            histogram_area,
            histogram_data,
            hdr_mode,
            exposure_lbl,
            exposure_val_lbl,
            scale_exposure,
            scale_black,
            scale_midtones,
            scale_white,
            scale_contrast,
            scale_saturation,
            scale_warmth,
            scale_hue,
            scale_gamma,
            chk_pixel_grid,
            resetting_adjustments: Rc::new(Cell::new(false)),
            on_pixel_grid_toggled,
            on_auto_hide_cursor_toggled,
        }
    }

    pub fn update_histogram(&self, hist: Histogram) {
        *self.histogram_data.borrow_mut() = hist;
        self.histogram_area.queue_draw();
    }

    pub fn set_hdr_mode(&self, is_hdr: bool) {
        self.hdr_mode.set(is_hdr);
        self.exposure_lbl.set_text(if is_hdr {
            "Exposure (HDR EV)"
        } else {
            "Exposure"
        });
        let v = self.scale_exposure.value();
        self.exposure_val_lbl.set_text(&if is_hdr {
            format!("{:+.2} EV", v / 25.0)
        } else {
            format!("{}", v.round() as i32)
        });
    }

    pub fn set_picker_active(&self, active: bool) {
        if active {
            self.btn_picker.add_css_class("active-highlight");
        } else {
            self.btn_picker.remove_css_class("active-highlight");
        }
    }

    pub fn set_pixel_grid_checked(&self, enabled: bool) {
        self.chk_pixel_grid.set_active(enabled);
    }

    pub fn connect_picker<F: Fn() + 'static>(&self, f: F) {
        self.btn_picker.connect_clicked(move |_| f());
    }

    pub fn connect_pixel_grid_toggled<F: Fn(bool) + 'static>(&self, f: F) {
        *self.on_pixel_grid_toggled.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn connect_auto_hide_cursor_toggled<F: Fn(bool) + 'static>(&self, f: F) {
        *self.on_auto_hide_cursor_toggled.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn connect_open_raw<F: Fn() + 'static>(&self, callback: F) {
        self.btn_open_raw.connect_clicked(move |_| callback());
    }

    pub fn connect_open_raw_secondary<F: Fn() + 'static>(&self, callback: F) {
        let gesture = gtk4::GestureClick::new();
        gesture.set_button(gdk4::BUTTON_SECONDARY);
        gesture.connect_pressed(move |_, _, _, _| {
            callback();
        });
        self.btn_open_raw.add_controller(gesture);
    }

    pub fn open_raw_button(&self) -> &Button {
        &self.btn_open_raw
    }

    pub fn set_open_raw_visible(&self, visible: bool, tooltip: Option<&str>) {
        self.btn_open_raw.set_visible(visible);
        if let Some(tip) = tooltip {
            self.btn_open_raw.set_tooltip_text(Some(tip));
        }
    }

    pub fn widget(&self) -> &Box {
        &self.container
    }

    pub fn set_save_visible(&self, visible: bool) {
        self.btn_save.set_visible(visible);
        if visible {
            self.btn_save.add_css_class("active-save-highlight");
        } else {
            self.btn_save.remove_css_class("active-save-highlight");
        }
    }

    pub fn connect_save<F: Fn() + 'static>(&self, callback: F) {
        self.btn_save.connect_clicked(move |_| callback());
    }

    pub fn set_filmstrip_active(&self, active: bool) {
        if active {
            self.btn_grid.add_css_class("active-highlight");
        } else {
            self.btn_grid.remove_css_class("active-highlight");
        }
    }

    pub fn toggle_adjustments(&self) {
        if self.adjustments_popover.is_visible() {
            self.adjustments_popover.popdown();
        } else {
            self.adjustments_popover.popup();
        }
    }

    pub fn is_adjustments_open(&self) -> bool {
        self.adjustments_popover.is_visible()
    }

    pub fn close_adjustments(&self) {
        self.adjustments_popover.popdown();
    }

    pub fn set_crop_active(&self, active: bool) {
        if active {
            self.btn_crop.add_css_class("active-highlight");
        } else {
            self.btn_crop.remove_css_class("active-highlight");
        }
    }

    pub fn info_button(&self) -> &Button {
        &self.btn_info
    }

    pub fn connect_prev<F: Fn() + 'static>(&self, f: F) {
        self.btn_prev.connect_clicked(move |_| f());
    }

    pub fn connect_grid_toggle<F: Fn() + 'static>(&self, f: F) {
        self.btn_grid.connect_clicked(move |_| f());
    }

    pub fn connect_zoom_in<F: Fn() + 'static>(&self, f: F) {
        self.btn_zoom_in.connect_clicked(move |_| f());
    }

    pub fn connect_zoom_indicator<F: Fn() + 'static>(&self, f: F) {
        self.btn_zoom_indicator.connect_clicked(move |_| f());
    }

    pub fn connect_zoom_out<F: Fn() + 'static>(&self, f: F) {
        self.btn_zoom_out.connect_clicked(move |_| f());
    }

    pub fn connect_crop<F: Fn() + 'static>(&self, f: F) {
        self.btn_crop.connect_clicked(move |_| f());
    }

    pub fn connect_rotate_cw<F: Fn() + 'static>(&self, f: F) {
        self.btn_rotate_cw.connect_clicked(move |_| f());
    }

    pub fn connect_trash<F: Fn() + 'static>(&self, f: F) {
        self.btn_trash.connect_clicked(move |_| f());
    }

    pub fn connect_adjustments_changed<F: Fn(&ImageEdits) + 'static>(&self, f: F) {
        let f = Rc::new(f);
        let resetting = self.resetting_adjustments.clone();
        let se = self.scale_exposure.clone();
        let sb = self.scale_black.clone();
        let sm = self.scale_midtones.clone();
        let swt = self.scale_white.clone();
        let sc = self.scale_contrast.clone();
        let ss = self.scale_saturation.clone();
        let sw = self.scale_warmth.clone();
        let sh = self.scale_hue.clone();
        let sg = self.scale_gamma.clone();

        let trigger = Rc::new(RefCell::new(move || {
            if !resetting.get() {
                let edits = ImageEdits {
                    exposure: se.value(),
                    black_point: sb.value() / 100.0,
                    midtones: sm.value(),
                    white_point: swt.value() / 100.0,
                    contrast: sc.value(),
                    saturation: ss.value(),
                    warmth: sw.value(),
                    hue: sh.value(),
                    gamma: sg.value(),
                    ..Default::default()
                };
                f(&edits);
            }
        }));

        for scale in [
            &self.scale_exposure,
            &self.scale_black,
            &self.scale_midtones,
            &self.scale_white,
            &self.scale_contrast,
            &self.scale_saturation,
            &self.scale_warmth,
            &self.scale_hue,
            &self.scale_gamma,
        ] {
            let t = trigger.clone();
            scale.connect_value_changed(move |_| (t.borrow())());
        }
    }

    pub fn reset_adjustments_ui(&self) {
        self.resetting_adjustments.set(true);
        self.scale_exposure.set_value(0.0);
        self.scale_black.set_value(0.0);
        self.scale_midtones.set_value(1.0);
        self.scale_white.set_value(100.0);
        self.scale_contrast.set_value(0.0);
        self.scale_saturation.set_value(0.0);
        self.scale_warmth.set_value(0.0);
        self.scale_hue.set_value(0.0);
        self.scale_gamma.set_value(1.0);
        self.resetting_adjustments.set(false);
    }
}
