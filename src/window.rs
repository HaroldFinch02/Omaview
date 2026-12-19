use gtk4::prelude::*;
use gtk4::{
    Box, Button, CenterBox, Entry, EventControllerMotion, Label, Orientation, Overlay, Popover,
    Stack, StackTransitionType,
};
use libadwaita::ApplicationWindow;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::crop_bar::CropBar;
use crate::dds_bar::DdsBar;
use crate::filmstrip::Filmstrip;
use crate::home::HomeScreen;
use crate::image_loader::{DecodedImage, ImageCache};
use crate::image_ops::{ImageEdits, apply_all_edits_with_hdr, save_image};
use crate::media_bar::MediaBar;
use crate::media_loader::{
    AnimationFrame, AudioPlayer, MediaInfo, MediaKind, VideoStream, decode_animated_frames,
    decode_frame_at, default_trim_output_path, trim_video,
};
use crate::metadata::{MetadataPill, create_exif_popover};
use crate::shortcuts::{AppAction, create_key_controller, show_shortcuts_dialog};
use crate::theme::{ThemeManager, parse_hex_color};
use crate::toolbar::BottomToolbar;
use crate::util::{is_supported_image, trash_file};
use crate::viewport::{CropRatio, Viewport};

thread_local! {
    static ACTIVE_WINDOW: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
}

struct MediaPlaybackState {
    path: Option<PathBuf>,
    info: Option<MediaInfo>,
    playing: bool,
    looping: bool,
    speed: f64,
    muted: bool,
    trim_in: Option<f64>,
    trim_out: Option<f64>,
    // Animated image
    frames: Vec<AnimationFrame>,
    frame_idx: usize,
    anim_timer: Option<glib::SourceId>,
    // Video streaming
    pos_secs: f64,
    video_stop: Option<Arc<AtomicBool>>,
    video_timer: Option<glib::SourceId>,
    audio: AudioPlayer,
}

impl Default for MediaPlaybackState {
    fn default() -> Self {
        Self {
            path: None,
            info: None,
            playing: false,
            looping: true,
            speed: 1.0,
            muted: true,
            trim_in: None,
            trim_out: None,
            frames: Vec::new(),
            frame_idx: 0,
            anim_timer: None,
            pos_secs: 0.0,
            video_stop: None,
            video_timer: None,
            audio: AudioPlayer::new(),
        }
    }
}

pub struct WindowState {
    pub paths: Vec<PathBuf>,
    pub current_index: usize,
    pub zen_mode: bool,
    pub filmstrip_visible: bool,
    pub idle_hide_pill_source: Option<glib::SourceId>,
    pub load_generation: u64,
}

#[derive(Clone)]
pub struct MainWindow {
    window: ApplicationWindow,
    stack: Stack,
    home_screen: HomeScreen,
    viewport: Viewport,
    crop_bar: CropBar,
    media_bar: MediaBar,
    dds_bar: DdsBar,
    filmstrip: Filmstrip,
    toolbar: BottomToolbar,
    metadata_pill: MetadataPill,
    top_bar: CenterBox,
    bottom_bar: Box,
    btn_home: Button,
    btn_top_update: Button,
    btn_top_save: Button,
    btn_nav_left: Button,
    btn_nav_right: Button,
    cache: ImageCache,
    _theme_manager: Rc<ThemeManager>,
    state: Rc<RefCell<WindowState>>,
    media: Rc<RefCell<MediaPlaybackState>>,
    available_update: Rc<RefCell<Option<crate::updater::ReleaseInfo>>>,
    raw_chooser_popover: Rc<RefCell<Option<Popover>>>,
    context_popover: Rc<RefCell<Option<Popover>>>,
    toast_overlay: libadwaita::ToastOverlay,
    saving: Rc<Cell<bool>>,
}

impl MainWindow {
    pub fn new(app: &libadwaita::Application, theme_manager: Rc<ThemeManager>) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("Omaview")
            .default_width(1120)
            .default_height(760)
            .build();

        window.add_css_class("omaview-window");

        let cache = ImageCache::new(24, 300);
        let colors = theme_manager.get_colors();

        let home_screen = HomeScreen::new(cache.clone(), colors.clone());
        let viewport = Viewport::new();
        if let Some(accent) = colors.accent.as_deref().and_then(parse_hex_color) {
            viewport.set_accent_color(accent);
        }
        let crop_bar = CropBar::new();
        let media_bar = MediaBar::new();
        let dds_bar = DdsBar::new();
        let filmstrip = Filmstrip::new(cache.clone(), colors);
        let toolbar = BottomToolbar::new();
        let metadata_pill = MetadataPill::new();

        let filmstrip_theme = filmstrip.clone();
        let home_theme = home_screen.clone();
        let vp_theme = viewport.clone();
        theme_manager.on_theme_changed(move |new_colors| {
            filmstrip_theme.set_colors(new_colors.clone());
            home_theme.set_colors(new_colors.clone());
            if let Some(accent) = new_colors.accent.as_deref().and_then(parse_hex_color) {
                vp_theme.set_accent_color(accent);
            }
        });

        let top_left_box = Box::new(Orientation::Horizontal, 8);
        top_left_box.add_css_class("top-bar-box");
        top_left_box.set_halign(gtk4::Align::Start);
        top_left_box.set_valign(gtk4::Align::Center);

        let btn_home = Button::from_icon_name("go-home-symbolic");
        btn_home.add_css_class("nav-home-btn");
        btn_home.set_has_frame(false);
        btn_home.set_valign(gtk4::Align::Center);
        btn_home.set_tooltip_text(Some("Albums / Home (Home / Esc)"));

        let btn_top_update = Button::with_label("Update");
        btn_top_update.set_has_frame(false);
        btn_top_update.add_css_class("update-pill-btn");
        btn_top_update.set_valign(gtk4::Align::Center);
        btn_top_update.set_tooltip_text(Some("Install latest Omaview update from GitHub (u)"));
        btn_top_update.set_visible(false);

        let btn_top_save = Button::new();
        btn_top_save.set_has_frame(false);
        btn_top_save.add_css_class("save-pill-btn");
        btn_top_save.set_halign(gtk4::Align::End);
        btn_top_save.set_valign(gtk4::Align::Center);
        btn_top_save.set_tooltip_text(Some("Save Changes (Ctrl+S / s)"));
        let save_lbl = Label::new(Some("Save"));
        btn_top_save.set_child(Some(&save_lbl));
        btn_top_save.set_visible(false);

        let top_right_box = Box::new(Orientation::Horizontal, 8);
        top_right_box.add_css_class("top-bar-box");
        top_right_box.set_halign(gtk4::Align::End);
        top_right_box.set_valign(gtk4::Align::Center);
        top_right_box.append(&btn_top_update);
        top_right_box.append(&btn_top_save);

        top_left_box.append(&btn_home);
        top_left_box.append(metadata_pill.widget());

        let btn_nav_left = Button::from_icon_name("go-previous-symbolic");
        btn_nav_left.add_css_class("nav-chevron-btn");
        btn_nav_left.set_has_frame(false);
        btn_nav_left.set_halign(gtk4::Align::Start);
        btn_nav_left.set_valign(gtk4::Align::Center);
        btn_nav_left.set_margin_start(16);

        let btn_nav_right = Button::from_icon_name("go-next-symbolic");
        btn_nav_right.add_css_class("nav-chevron-btn");
        btn_nav_right.set_has_frame(false);
        btn_nav_right.set_halign(gtk4::Align::End);
        btn_nav_right.set_valign(gtk4::Align::Center);
        btn_nav_right.set_margin_end(16);

        let state = Rc::new(RefCell::new(WindowState {
            paths: Vec::new(),
            current_index: 0,
            zen_mode: false,
            filmstrip_visible: true,
            idle_hide_pill_source: None,
            load_generation: 0,
        }));

        let top_bar = CenterBox::new();
        top_bar.add_css_class("viewer-top-bar");
        top_bar.set_margin_top(14);
        top_bar.set_margin_bottom(8);
        top_bar.set_margin_start(16);
        top_bar.set_margin_end(16);
        top_bar.set_start_widget(Some(&top_left_box));
        top_bar.set_center_widget(Some(crop_bar.widget()));
        top_bar.set_end_widget(Some(&top_right_box));

        let middle_overlay = Overlay::new();
        middle_overlay.add_css_class("viewer-middle-overlay");
        middle_overlay.set_hexpand(true);
        middle_overlay.set_vexpand(true);
        middle_overlay.set_child(Some(viewport.widget()));
        middle_overlay.add_overlay(&btn_nav_left);
        middle_overlay.add_overlay(&btn_nav_right);

        // Bottom Controls Bar: Optional Media/DDS Pill stacked cleanly above Bottom Toolbar
        let bottom_bar = Box::new(Orientation::Vertical, 2);
        bottom_bar.add_css_class("viewer-bottom-bar");
        bottom_bar.set_halign(gtk4::Align::Fill);
        bottom_bar.set_valign(gtk4::Align::Center);
        bottom_bar.set_margin_top(4);
        bottom_bar.set_margin_bottom(14);

        bottom_bar.append(media_bar.widget());
        bottom_bar.append(dds_bar.widget());
        toolbar.widget().set_halign(gtk4::Align::Center);
        toolbar.widget().set_valign(gtk4::Align::Center);
        toolbar.widget().set_hexpand(true);
        bottom_bar.append(toolbar.widget());

        let center_column = Box::new(Orientation::Vertical, 0);
        center_column.add_css_class("viewer-center-column");
        center_column.set_hexpand(true);
        center_column.set_vexpand(true);
        center_column.append(&top_bar);
        center_column.append(&middle_overlay);
        center_column.append(&bottom_bar);

        let main_h_box = Box::new(Orientation::Horizontal, 0);
        main_h_box.add_css_class("omaview-main-box");
        main_h_box.append(&center_column);
        main_h_box.append(filmstrip.widget());

        let stack = Stack::new();
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(180);
        stack.add_named(home_screen.widget(), Some("home"));
        stack.add_named(&main_h_box, Some("viewer"));

        let toast_overlay = libadwaita::ToastOverlay::new();
        toast_overlay.set_child(Some(&stack));
        window.set_content(Some(&toast_overlay));

        let win = Self {
            window,
            stack,
            home_screen,
            viewport,
            crop_bar,
            media_bar,
            dds_bar,
            filmstrip,
            toolbar,
            metadata_pill,
            top_bar,
            bottom_bar,
            btn_home,
            btn_top_update,
            btn_top_save,
            btn_nav_left,
            btn_nav_right,
            cache,
            _theme_manager: theme_manager,
            state,
            media: Rc::new(RefCell::new(MediaPlaybackState::default())),
            available_update: Rc::new(RefCell::new(None)),
            raw_chooser_popover: Rc::new(RefCell::new(None)),
            context_popover: Rc::new(RefCell::new(None)),
            toast_overlay,
            saving: Rc::new(Cell::new(false)),
        };

        win.setup_controllers(&center_column);
        win.setup_signals();
        #[cfg(not(test))]
        win.schedule_background_update_check();

        ACTIVE_WINDOW.with(|cell| {
            *cell.borrow_mut() = Some(win.clone());
        });

        win
    }

    pub fn window(&self) -> &ApplicationWindow {
        &self.window
    }

    fn setup_controllers(&self, container: &Box) {
        let win_self = self.clone();
        let key_controller = create_key_controller(move |action| win_self.handle_action(action));
        self.window.add_controller(key_controller);

        let win_close = self.clone();
        self.window.connect_close_request(move |_| {
            win_close.stop_media();
            glib::Propagation::Proceed
        });

        let nav_l = self.btn_nav_left.clone();
        let nav_r = self.btn_nav_right.clone();
        let state_motion = self.state.clone();
        let motion_controller = EventControllerMotion::new();

        motion_controller.connect_motion(move |_, _, _| {
            let mut s = state_motion.borrow_mut();
            if s.zen_mode {
                return;
            }
            nav_l.set_visible(true);
            nav_r.set_visible(true);
            if let Some(src) = s.idle_hide_pill_source.take() {
                src.remove();
            }
            let nav_l_clone = nav_l.clone();
            let nav_r_clone = nav_r.clone();
            let state_timer = state_motion.clone();
            let source_id = glib::timeout_add_local_once(Duration::from_millis(3500), move || {
                let mut st = state_timer.borrow_mut();
                st.idle_hide_pill_source = None;
                if !st.zen_mode {
                    nav_l_clone.set_visible(false);
                    nav_r_clone.set_visible(false);
                }
            });
            s.idle_hide_pill_source = Some(source_id);
        });
        container.add_controller(motion_controller);
    }

    fn setup_signals(&self) {
        let win_home = self.clone();
        self.btn_home.connect_clicked(move |_| win_home.show_home());

        let win_h_open = self.clone();
        self.home_screen
            .connect_open_image(move |paths, idx| win_h_open.load_initial_paths(paths, idx));

        let win_f = self.clone();
        self.filmstrip
            .connect_select(move |idx| win_f.go_to_index(idx));

        let win_d = self.clone();
        self.viewport
            .connect_drop_files(move |paths| win_d.handle_dropped_paths(paths));

        let win_z = self.clone();
        self.viewport
            .connect_zoom_changed(move |pct| win_z.update_metadata_pill(pct));

        let win_hist = self.clone();
        self.viewport
            .connect_histogram(move |hist| win_hist.toolbar.update_histogram(hist));

        let win_vp_toast = self.clone();
        self.viewport
            .connect_toast(move |msg| win_vp_toast.show_toast(msg));

        let win_ctx = self.clone();
        self.viewport
            .connect_context_menu(move |x, y| win_ctx.show_context_menu(x, y));

        let win_c = self.clone();
        self.viewport.connect_crop_applied(move || {
            win_c.toolbar.set_crop_active(false);
            win_c.crop_bar.set_visible(false);
            win_c.refresh_current_metadata();
            win_c.update_save_button();
        });

        let win_cb_ratio = self.clone();
        self.crop_bar
            .connect_ratio_selected(move |ratio| win_cb_ratio.viewport.set_crop_ratio(ratio));

        let win_cb_apply = self.clone();
        self.crop_bar.connect_apply(move || {
            win_cb_apply.handle_action(AppAction::ApplyCrop);
        });

        let win_cb_cancel = self.clone();
        self.crop_bar.connect_cancel(move || {
            win_cb_cancel.handle_action(AppAction::Escape);
        });

        let win_upd = self.clone();
        self.btn_top_update
            .connect_clicked(move |_| win_upd.open_update_dialog());
        let win_save_top = self.clone();
        self.btn_top_save
            .connect_clicked(move |_| win_save_top.save_current());
        let win_save_bar = self.clone();
        self.toolbar
            .connect_save(move || win_save_bar.save_current());

        let win_nl = self.clone();
        self.btn_nav_left
            .connect_clicked(move |_| win_nl.prev_image());
        let win_nr = self.clone();
        self.btn_nav_right
            .connect_clicked(move |_| win_nr.next_image());

        let win_prev = self.clone();
        self.toolbar.connect_prev(move || win_prev.prev_image());
        let win_grid = self.clone();
        self.toolbar
            .connect_grid_toggle(move || win_grid.toggle_filmstrip());
        let win_zi = self.clone();
        self.toolbar
            .connect_zoom_in(move || win_zi.viewport.zoom_in());

        let win_z_ind = self.clone();
        self.toolbar.connect_zoom_indicator(move || {
            if win_z_ind.viewport.get_zoom_pct() == 100 {
                win_z_ind.viewport.zoom_fit();
            } else {
                win_z_ind.viewport.zoom_100();
            }
        });

        let win_zo = self.clone();
        self.toolbar
            .connect_zoom_out(move || win_zo.viewport.zoom_out());

        let win_crop = self.clone();
        self.toolbar.connect_crop(move || {
            let active = win_crop.viewport.toggle_crop();
            win_crop.toolbar.set_crop_active(active);
            win_crop.crop_bar.set_visible(active);
        });

        let win_rcw = self.clone();
        self.toolbar.connect_rotate_cw(move || {
            win_rcw.viewport.rotate_cw();
            win_rcw.refresh_current_metadata();
            win_rcw.update_save_button();
        });

        let win_adj = self.clone();
        self.toolbar.connect_adjustments_changed(move |edits| {
            win_adj.viewport.update_edits_adjustments(edits);
            win_adj.update_save_button();
        });

        let win_picker = self.clone();
        self.toolbar.connect_picker(move || {
            let active = win_picker.viewport.toggle_color_picker_pinned();
            win_picker.toolbar.set_picker_active(active);
        });

        let win_pg = self.clone();
        self.toolbar
            .connect_pixel_grid_toggled(move |on| win_pg.viewport.set_pixel_grid_enabled(on));

        let win_ah = self.clone();
        self.toolbar
            .connect_auto_hide_cursor_toggled(move |on| win_ah.viewport.set_auto_hide_cursor(on));

        let win_info = self.clone();
        self.toolbar
            .info_button()
            .connect_clicked(move |_| win_info.show_info_popover());

        let win_trash = self.clone();
        self.toolbar
            .connect_trash(move || win_trash.trash_current());

        let win_open_raw = self.clone();
        self.toolbar
            .connect_open_raw(move || win_open_raw.open_current_in_raw_editor());
        let win_open_raw_sec = self.clone();
        self.toolbar
            .connect_open_raw_secondary(move || win_open_raw_sec.show_raw_chooser_popover());

        // DDS Inspector callbacks
        let win_dds = self.clone();
        self.dds_bar.connect_select(move |layer, face, mip| {
            win_dds.load_dds_slice(layer, face, mip);
        });

        // Media Bar callbacks
        let win_mp = self.clone();
        self.media_bar
            .connect_toggle_play(move || win_mp.toggle_media_play());
        let win_ms = self.clone();
        self.media_bar
            .connect_step_frame(move |delta| win_ms.step_media_frame(delta));
        let win_mseek = self.clone();
        self.media_bar
            .connect_seek(move |pos| win_mseek.seek_media(pos));
        let win_mspd = self.clone();
        self.media_bar
            .connect_speed_changed(move |spd| win_mspd.set_media_speed(spd));
        let win_mloop = self.clone();
        self.media_bar
            .connect_toggle_loop(move || win_mloop.toggle_media_loop());
        let win_mmute = self.clone();
        self.media_bar
            .connect_toggle_mute(move || win_mmute.toggle_media_mute());
        let win_ti = self.clone();
        self.media_bar
            .connect_set_trim_in(move || win_ti.set_trim_in());
        let win_to = self.clone();
        self.media_bar
            .connect_set_trim_out(move || win_to.set_trim_out());
        let win_te = self.clone();
        self.media_bar
            .connect_export_trim(move || win_te.export_trimmed_clip());
        let win_fe = self.clone();
        self.media_bar
            .connect_export_frame(move || win_fe.export_current_frame());
    }

    pub fn handle_action(&self, action: AppAction) -> glib::Propagation {
        if self.saving.get() {
            return glib::Propagation::Stop;
        }
        match action {
            AppAction::Home => self.show_home(),
            AppAction::OpenExternal => self.open_current_in_raw_editor(),
            AppAction::OpenExternalChooser => self.show_raw_chooser_popover(),
            AppAction::NextImage => self.next_image(),
            AppAction::PrevImage => self.prev_image(),
            AppAction::SpaceKey => {
                if self.media.borrow().info.is_some() {
                    self.toggle_media_play();
                } else {
                    self.next_image();
                }
            }
            AppAction::StepFramePrev => {
                if self.media.borrow().info.is_some() {
                    self.step_media_frame(-1);
                } else {
                    self.prev_image();
                }
            }
            AppAction::StepFrameNext => {
                if self.media.borrow().info.is_some() {
                    self.step_media_frame(1);
                } else {
                    self.next_image();
                }
            }
            AppAction::ZoomIn => self.viewport.zoom_in(),
            AppAction::ZoomOut => self.viewport.zoom_out(),
            AppAction::Zoom100 => {
                if self.viewport.is_in_crop_mode() {
                    self.crop_bar.set_active_ratio(CropRatio::Freeform);
                    self.viewport.set_crop_ratio(CropRatio::Freeform);
                } else {
                    self.viewport.zoom_100();
                }
            }
            AppAction::ZoomFit => self.viewport.zoom_fit(),
            AppAction::ZoomFill => self.viewport.zoom_fill(),
            AppAction::RotateCw => {
                self.viewport.rotate_cw();
                self.refresh_current_metadata();
                self.update_save_button();
            }
            AppAction::RotateCcw => {
                self.viewport.rotate_ccw();
                self.refresh_current_metadata();
                self.update_save_button();
            }
            AppAction::FlipH => {
                self.viewport.flip_h();
                self.update_save_button();
            }
            AppAction::FlipV => {
                self.viewport.flip_v();
                self.update_save_button();
            }
            AppAction::ToggleCrop => {
                let active = self.viewport.toggle_crop();
                self.toolbar.set_crop_active(active);
                self.crop_bar.set_visible(active);
            }
            AppAction::CropRatioFreeform => {
                if self.viewport.is_in_crop_mode() {
                    self.crop_bar.set_active_ratio(CropRatio::Freeform);
                    self.viewport.set_crop_ratio(CropRatio::Freeform);
                }
            }
            AppAction::CropRatioSquare => {
                if self.viewport.is_in_crop_mode() {
                    self.crop_bar.set_active_ratio(CropRatio::Square);
                    self.viewport.set_crop_ratio(CropRatio::Square);
                } else {
                    self.viewport.zoom_fit();
                }
            }
            AppAction::CropRatio16_9 => {
                if self.viewport.is_in_crop_mode() {
                    self.crop_bar.set_active_ratio(CropRatio::SixteenNine);
                    self.viewport.set_crop_ratio(CropRatio::SixteenNine);
                } else {
                    self.viewport.zoom_fill();
                }
            }
            AppAction::ApplyCrop => {
                if self.viewport.is_in_crop_mode() {
                    self.viewport.apply_crop();
                    self.toolbar.set_crop_active(false);
                    self.crop_bar.set_visible(false);
                    self.refresh_current_metadata();
                    self.update_save_button();
                }
            }
            AppAction::ToggleAdjustments => self.toolbar.toggle_adjustments(),
            AppAction::ToggleColorPicker => {
                let active = self.viewport.toggle_color_picker_pinned();
                self.toolbar.set_picker_active(active);
            }
            AppAction::ColorPickerHold(active) => {
                self.viewport.set_color_picker_active(active);
                return glib::Propagation::Proceed;
            }
            AppAction::TogglePixelGrid => {
                let next = !self.viewport.is_pixel_grid_enabled();
                self.viewport.set_pixel_grid_enabled(next);
                self.toolbar.set_pixel_grid_checked(next);
                self.show_toast(if next {
                    "Pixel grid enabled (8×–24×)"
                } else {
                    "Pixel grid hidden"
                });
            }
            AppAction::TrimIn => self.set_trim_in(),
            AppAction::TrimOut => self.set_trim_out(),
            AppAction::ToggleInfo => self.show_info_popover(),
            AppAction::Trash => self.trash_current(),
            AppAction::ToggleZen => self.toggle_zen(),
            AppAction::ToggleFilmstrip => self.toggle_filmstrip(),
            AppAction::Save => self.save_current(),
            AppAction::CheckUpdates => self.open_update_dialog(),
            AppAction::ShowHelp => show_shortcuts_dialog(&self.window),
            AppAction::ToggleFullscreen => {
                if self.window.is_fullscreen() {
                    self.window.unfullscreen();
                } else {
                    self.window.fullscreen();
                }
            }
            AppAction::Escape => {
                if self.toolbar.is_adjustments_open() {
                    self.toolbar.close_adjustments();
                } else if self.stack.visible_child_name().as_deref() == Some("home") {
                    self.window.close();
                } else if self.viewport.is_in_crop_mode() {
                    self.viewport.cancel_crop();
                    self.toolbar.set_crop_active(false);
                    self.crop_bar.set_visible(false);
                } else {
                    self.show_home();
                }
            }
            AppAction::Quit => self.window.close(),
        }
        glib::Propagation::Stop
    }

    pub fn show_home(&self) {
        self.stop_media();
        self.home_screen.refresh();
        self.stack.set_visible_child_name("home");
        self.window.set_title(Some("Omaview - Albums"));
    }

    pub fn show_viewer(&self) {
        self.stack.set_visible_child_name("viewer");
        self.window.set_title(Some("Omaview"));
    }

    pub fn load_initial_paths(&self, paths: Vec<PathBuf>, initial_index: usize) {
        if paths.is_empty() {
            self.show_home();
            return;
        }
        let initial_index = initial_index.min(paths.len() - 1);
        {
            let mut s = self.state.borrow_mut();
            s.paths = paths.clone();
            s.current_index = initial_index;
        }
        self.filmstrip.set_paths(paths, initial_index);
        self.go_to_index(initial_index);
        self.show_viewer();
    }

    pub fn go_to_index(&self, index: usize) {
        self.stop_media();
        self.dds_bar.hide();
        self.media_bar.hide();

        let (path, total, index, generation) = {
            let mut s = self.state.borrow_mut();
            let total = s.paths.len();
            if total == 0 {
                return;
            }
            let idx = index.min(total.saturating_sub(1));
            s.current_index = idx;
            s.load_generation = s.load_generation.wrapping_add(1);
            (s.paths[idx].clone(), total, idx, s.load_generation)
        };

        if self.viewport.is_in_crop_mode() {
            self.viewport.cancel_crop();
            self.toolbar.set_crop_active(false);
            self.crop_bar.set_visible(false);
        }

        self.cache.set_protected_path(Some(path.clone()));
        self.filmstrip.set_active_index(index);
        self.viewport.begin_loading();
        self.toolbar.reset_adjustments_ui();
        self.toolbar.set_hdr_mode(false);
        self.update_save_button();
        self.update_raw_button_tooltip(&path);

        if let Some(loaded) = self.cache.get_image(&path) {
            self.present_loaded_image(loaded, index, total);
            self.preload_neighbors(index);
            return;
        }

        let path_clone = path.clone();
        self.metadata_pill.update(
            path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            0,
            0,
            100,
            index,
            total,
        );
        self.cache.request_image(path, move |result| {
            glib::idle_add_once(move || {
                ACTIVE_WINDOW.with(|cell| {
                    if let Some(win) = cell.borrow().clone() {
                        let is_current = {
                            let s = win.state.borrow();
                            s.load_generation == generation
                                && s.paths.get(s.current_index) == Some(&path_clone)
                        };
                        if !is_current {
                            return;
                        }
                        match result {
                            Ok(loaded) => win.present_loaded_image(loaded, index, total),
                            Err(error) => win.show_toast(&error),
                        }
                    }
                });
            });
        });
        self.preload_neighbors(index);
    }

    fn present_loaded_image(&self, loaded: Arc<DecodedImage>, index: usize, total: usize) {
        self.toolbar.set_hdr_mode(loaded.hdr.is_some());
        self.viewport.set_image(loaded.clone());
        self.update_metadata_pill_with(&loaded, index, total);
        self.update_save_button();

        if let Some(ref dds) = loaded.dds_info {
            self.dds_bar.configure(dds);
        } else {
            self.dds_bar.hide();
        }

        if let Some(ref media_info) = loaded.media_info {
            self.start_media(loaded.path.clone(), media_info.clone());
        } else {
            self.media_bar.hide();
        }
    }

    fn load_dds_slice(&self, layer: u32, face: u32, mip: u32) {
        let (path, generation) = {
            let s = self.state.borrow();
            let Some(p) = s.paths.get(s.current_index).cloned() else {
                return;
            };
            (p, s.load_generation)
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let p_clone = path.clone();
        crate::image_loader::run_background(move || {
            let res = crate::dds_loader::load_dds_subresource(&p_clone, layer, face, mip);
            let _ = tx.send(res);
        });
        let win = self.clone();
        glib::timeout_add_local(Duration::from_millis(12), move || {
            let res = match rx.try_recv() {
                Ok(r) => r,
                Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(_) => return glib::ControlFlow::Break,
            };
            if win.state.borrow().load_generation != generation {
                return glib::ControlFlow::Break;
            }
            match res {
                Ok((img, hdr, info)) => {
                    let rgba = if let Some(ref h) = hdr {
                        crate::image_ops::render_hdr_with_edits(h, &ImageEdits::default())
                    } else {
                        img.to_rgba8()
                    };
                    let (w, h) = (rgba.width(), rgba.height());
                    let cairo_data = crate::image_loader::rgba_to_argb32_bytes(&rgba);
                    let mip_levels = Arc::new(crate::image_loader::build_mip_pyramid_bgra(
                        &cairo_data,
                        w,
                        h,
                    ));
                    let histogram = crate::image_loader::histogram_from_bgra(&cairo_data, w, h);
                    let decoded = Arc::new(DecodedImage {
                        path: path.clone(),
                        image: Some(Arc::new(if hdr.is_some() {
                            image::DynamicImage::ImageRgba8(rgba)
                        } else {
                            img
                        })),
                        hdr: hdr.map(Arc::new),
                        bit_depth_label: Some(info.format_name.clone()),
                        dds_info: Some(info),
                        media_info: None,
                        cairo_data: Arc::new(cairo_data),
                        mip_levels,
                        histogram,
                        width: w,
                        height: h,
                        file_size_formatted: std::fs::metadata(&path)
                            .map(|m| crate::util::format_file_size(m.len()))
                            .unwrap_or_default(),
                    });
                    win.viewport.replace_subresource(decoded);
                    win.refresh_current_metadata();
                }
                Err(e) => win.show_toast(&e),
            }
            glib::ControlFlow::Break
        });
    }

    // -----------------------------------------------------------------------
    // Animated Image & Video Playback
    // -----------------------------------------------------------------------

    fn stop_media(&self) {
        let mut m = self.media.borrow_mut();
        if let Some(src) = m.anim_timer.take() {
            src.remove();
        }
        if let Some(src) = m.video_timer.take() {
            src.remove();
        }
        if let Some(stop) = m.video_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        m.audio.stop();
        m.frames.clear();
        m.info = None;
        m.path = None;
        m.playing = false;
        m.trim_in = None;
        m.trim_out = None;
    }

    fn start_media(&self, path: PathBuf, info: MediaInfo) {
        self.stop_media();
        {
            let mut m = self.media.borrow_mut();
            m.path = Some(path.clone());
            m.info = Some(info.clone());
            m.playing = true;
            m.pos_secs = 0.0;
            m.frame_idx = 0;
            m.speed = 1.0;
            m.muted = true;
        }
        self.media_bar.configure_for_media(&info);

        match info.kind {
            MediaKind::AnimatedImage => {
                let generation = self.state.borrow().load_generation;
                let (tx, rx) = std::sync::mpsc::channel();
                crate::image_loader::run_background(move || {
                    let _ = tx.send(decode_animated_frames(&path));
                });
                let win = self.clone();
                glib::timeout_add_local(Duration::from_millis(16), move || {
                    let res = match rx.try_recv() {
                        Ok(r) => r,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            return glib::ControlFlow::Continue;
                        }
                        Err(_) => return glib::ControlFlow::Break,
                    };
                    if win.state.borrow().load_generation != generation {
                        return glib::ControlFlow::Break;
                    }
                    if let Ok(frames) = res
                        && frames.len() > 1
                    {
                        let count = frames.len();
                        {
                            let mut m = win.media.borrow_mut();
                            m.frames = frames;
                            m.frame_idx = 0;
                            if let Some(ref mut inf) = m.info {
                                inf.frame_count = count;
                            }
                        }
                        win.media_bar.update_progress_frame(0, count);
                        win.schedule_next_anim_frame();
                    }
                    glib::ControlFlow::Break
                });
            }
            MediaKind::Video => {
                self.start_video_stream(0.0);
            }
        }
    }

    fn schedule_next_anim_frame(&self) {
        let (delay, playing) = {
            let mut m = self.media.borrow_mut();
            if let Some(old) = m.anim_timer.take() {
                old.remove();
            }
            if !m.playing || m.frames.is_empty() {
                return;
            }
            let raw_delay = m.frames[m.frame_idx].delay;
            let scaled = Duration::from_secs_f64(
                (raw_delay.as_secs_f64() / m.speed.max(0.1)).clamp(0.016, 4.0),
            );
            (scaled, m.playing)
        };
        if !playing {
            return;
        }
        let win = self.clone();
        let src = glib::timeout_add_local_once(delay, move || {
            let (rgba, idx, total, should_continue) = {
                let mut m = win.media.borrow_mut();
                m.anim_timer = None;
                if !m.playing || m.frames.is_empty() {
                    return;
                }
                let total = m.frames.len();
                let mut next = m.frame_idx + 1;
                let mut cont = true;
                if next >= total {
                    if m.looping {
                        next = 0;
                    } else {
                        next = total - 1;
                        m.playing = false;
                        cont = false;
                    }
                }
                m.frame_idx = next;
                (m.frames[next].rgba.clone(), next, total, cont)
            };
            win.viewport.set_frame_rgba(rgba);
            win.media_bar.update_progress_frame(idx, total);
            if should_continue {
                win.schedule_next_anim_frame();
            } else {
                win.media_bar.set_playing(false);
            }
        });
        self.media.borrow_mut().anim_timer = Some(src);
    }

    fn start_video_stream(&self, start_secs: f64) {
        let (path, info, speed, muted, looping) = {
            let mut m = self.media.borrow_mut();
            if let Some(old_timer) = m.video_timer.take() {
                old_timer.remove();
            }
            if let Some(old_stop) = m.video_stop.take() {
                old_stop.store(true, Ordering::Relaxed);
            }
            m.audio.stop();
            let (Some(p), Some(i)) = (m.path.clone(), m.info.clone()) else {
                return;
            };
            m.pos_secs = start_secs;
            if !m.playing {
                return;
            }
            (p, i, m.speed, m.muted, m.looping)
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel::<image::RgbaImage>(2);
        let p_thread = path.clone();
        let fps = info.fps.clamp(1.0, 120.0);
        let frame_interval =
            Duration::from_secs_f64((1.0 / (fps * speed.max(0.1))).clamp(0.008, 1.0));

        std::thread::spawn(move || {
            let Ok(mut stream) =
                VideoStream::open(&p_thread, start_secs, info.width, info.height, 1280, speed)
            else {
                return;
            };
            let mut next_tick = std::time::Instant::now();
            while !stop_thread.load(Ordering::Relaxed) {
                let Some(frame) = stream.next_frame() else {
                    break;
                };
                if tx.send(frame).is_err() {
                    break;
                }
                next_tick += frame_interval;
                let now = std::time::Instant::now();
                if next_tick > now {
                    std::thread::sleep(next_tick - now);
                } else {
                    next_tick = now;
                }
            }
        });

        if !muted && info.has_audio {
            self.media.borrow_mut().audio.play(&path, start_secs, speed);
        }

        let win = self.clone();
        let dur = info.duration_secs.max(0.01);
        let dt_frame = 1.0 / fps;
        let stop_poll = stop.clone();
        let timer = glib::timeout_add_local(Duration::from_millis(12), move || {
            if stop_poll.load(Ordering::Relaxed) {
                return glib::ControlFlow::Break;
            }
            let mut latest = None;
            let mut count = 0usize;
            loop {
                match rx.try_recv() {
                    Ok(frame) => {
                        latest = Some(frame);
                        count += 1;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        let (should_loop, playing_now) = {
                            let mut m = win.media.borrow_mut();
                            m.video_timer = None;
                            m.video_stop = None;
                            m.audio.stop();
                            if m.playing && looping {
                                (true, true)
                            } else {
                                m.playing = false;
                                (false, false)
                            }
                        };
                        if should_loop {
                            win.start_video_stream(0.0);
                        } else if !playing_now {
                            win.media_bar.set_playing(false);
                        }
                        return glib::ControlFlow::Break;
                    }
                }
            }
            if let Some(frame) = latest {
                win.viewport.set_frame_rgba(Arc::new(frame));
                let (pos, tin, tout) = {
                    let mut m = win.media.borrow_mut();
                    m.pos_secs = (m.pos_secs + dt_frame * count as f64).min(dur);
                    (m.pos_secs, m.trim_in, m.trim_out)
                };
                win.media_bar.update_progress_video(pos, dur, tin, tout);
            }
            glib::ControlFlow::Continue
        });

        let mut m = self.media.borrow_mut();
        m.video_stop = Some(stop);
        m.video_timer = Some(timer);
    }

    fn toggle_media_play(&self) {
        let (kind, playing, pos) = {
            let mut m = self.media.borrow_mut();
            let Some(kind) = m.info.as_ref().map(|i| i.kind) else {
                return;
            };
            m.playing = !m.playing;
            (kind, m.playing, m.pos_secs)
        };
        self.media_bar.set_playing(playing);
        match kind {
            MediaKind::AnimatedImage => {
                if playing {
                    self.schedule_next_anim_frame();
                } else if let Some(t) = self.media.borrow_mut().anim_timer.take() {
                    t.remove();
                }
            }
            MediaKind::Video => {
                if playing {
                    self.start_video_stream(pos);
                } else {
                    let mut m = self.media.borrow_mut();
                    if let Some(t) = m.video_timer.take() {
                        t.remove();
                    }
                    if let Some(stop) = m.video_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    m.audio.stop();
                }
            }
        }
    }

    fn step_media_frame(&self, delta: i32) {
        let (kind, path, target_time, dur, tin, tout, anim_step) = {
            let mut m = self.media.borrow_mut();
            let Some((kind, fps, dur)) = m
                .info
                .as_ref()
                .map(|i| (i.kind, i.fps.max(1.0), i.duration_secs.max(0.01)))
            else {
                return;
            };
            m.playing = false;
            if let Some(t) = m.anim_timer.take() {
                t.remove();
            }
            if let Some(t) = m.video_timer.take() {
                t.remove();
            }
            if let Some(s) = m.video_stop.take() {
                s.store(true, Ordering::Relaxed);
            }
            m.audio.stop();

            let anim_step = if kind == MediaKind::AnimatedImage && !m.frames.is_empty() {
                let total = m.frames.len() as i32;
                let next = (m.frame_idx as i32 + delta).rem_euclid(total) as usize;
                m.frame_idx = next;
                Some((m.frames[next].rgba.clone(), next, total as usize))
            } else {
                None
            };

            m.pos_secs = (m.pos_secs + delta as f64 / fps).clamp(0.0, dur);
            (
                kind,
                m.path.clone(),
                m.pos_secs,
                dur,
                m.trim_in,
                m.trim_out,
                anim_step,
            )
        };
        self.media_bar.set_playing(false);
        if let Some((rgba, idx, total)) = anim_step {
            self.viewport.set_frame_rgba(rgba);
            self.media_bar.update_progress_frame(idx, total);
        } else if kind == MediaKind::Video
            && let Some(p) = path
        {
            self.media_bar
                .update_progress_video(target_time, dur, tin, tout);
            let (tx, rx) = std::sync::mpsc::channel();
            crate::image_loader::run_background(move || {
                let _ = tx.send(decode_frame_at(&p, target_time, Some(1280)));
            });
            let win = self.clone();
            glib::timeout_add_local(Duration::from_millis(12), move || match rx.try_recv() {
                Ok(Ok(img)) => {
                    win.viewport.set_frame_rgba(Arc::new(img.into_rgba8()));
                    glib::ControlFlow::Break
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        }
    }

    fn seek_media(&self, value: f64) {
        let (kind, playing, path, dur, tin, tout, anim_frame) = {
            let mut m = self.media.borrow_mut();
            let Some((kind, dur)) = m.info.as_ref().map(|i| (i.kind, i.duration_secs)) else {
                return;
            };
            if kind == MediaKind::AnimatedImage {
                if !m.frames.is_empty() {
                    let idx = (value.round() as usize).min(m.frames.len() - 1);
                    m.frame_idx = idx;
                    (
                        kind,
                        m.playing,
                        m.path.clone(),
                        dur,
                        m.trim_in,
                        m.trim_out,
                        Some((m.frames[idx].rgba.clone(), idx, m.frames.len())),
                    )
                } else {
                    return;
                }
            } else {
                m.pos_secs = value.clamp(0.0, dur.max(0.01));
                (
                    kind,
                    m.playing,
                    m.path.clone(),
                    dur,
                    m.trim_in,
                    m.trim_out,
                    None,
                )
            }
        };
        if let Some((rgba, idx, total)) = anim_frame {
            self.viewport.set_frame_rgba(rgba);
            self.media_bar.update_progress_frame(idx, total);
        } else if kind == MediaKind::Video {
            self.media_bar.update_progress_video(value, dur, tin, tout);
            if playing {
                self.start_video_stream(value);
            } else if let Some(p) = path {
                let (tx, rx) = std::sync::mpsc::channel();
                crate::image_loader::run_background(move || {
                    let _ = tx.send(decode_frame_at(&p, value, Some(1280)));
                });
                let win = self.clone();
                glib::timeout_add_local(Duration::from_millis(12), move || match rx.try_recv() {
                    Ok(Ok(img)) => {
                        win.viewport.set_frame_rgba(Arc::new(img.into_rgba8()));
                        glib::ControlFlow::Break
                    }
                    Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                });
            }
        }
    }

    fn set_media_speed(&self, speed: f64) {
        let (kind, playing, pos) = {
            let mut m = self.media.borrow_mut();
            m.speed = speed;
            (m.info.as_ref().map(|i| i.kind), m.playing, m.pos_secs)
        };
        if playing && kind == Some(MediaKind::Video) {
            self.start_video_stream(pos);
        }
    }

    fn toggle_media_loop(&self) {
        let looping = {
            let mut m = self.media.borrow_mut();
            m.looping = !m.looping;
            m.looping
        };
        self.media_bar.set_loop(looping);
    }

    fn toggle_media_mute(&self) {
        let (muted, playing, path, pos, speed) = {
            let mut m = self.media.borrow_mut();
            m.muted = !m.muted;
            if m.muted {
                m.audio.stop();
            }
            (m.muted, m.playing, m.path.clone(), m.pos_secs, m.speed)
        };
        self.media_bar.set_muted(muted);
        if !muted
            && playing
            && let Some(p) = path
        {
            self.media.borrow_mut().audio.play(&p, pos, speed);
        }
    }

    fn set_trim_in(&self) {
        let (pos, dur, tout) = {
            let mut m = self.media.borrow_mut();
            let Some((kind, dur)) = m.info.as_ref().map(|i| (i.kind, i.duration_secs)) else {
                return;
            };
            if kind != MediaKind::Video {
                return;
            }
            m.trim_in = Some(m.pos_secs);
            (m.pos_secs, dur, m.trim_out)
        };
        self.media_bar
            .update_progress_video(pos, dur, Some(pos), tout);
        self.show_toast(&format!(
            "Trim start: {}",
            crate::media_loader::format_duration(pos)
        ));
    }

    fn set_trim_out(&self) {
        let (pos, dur, tin) = {
            let mut m = self.media.borrow_mut();
            let Some((kind, dur)) = m.info.as_ref().map(|i| (i.kind, i.duration_secs)) else {
                return;
            };
            if kind != MediaKind::Video {
                return;
            }
            m.trim_out = Some(m.pos_secs);
            (m.pos_secs, dur, m.trim_in)
        };
        self.media_bar
            .update_progress_video(pos, dur, tin, Some(pos));
        self.show_toast(&format!(
            "Trim end: {}",
            crate::media_loader::format_duration(pos)
        ));
    }

    fn export_trimmed_clip(&self) {
        let (path, start, end) = {
            let m = self.media.borrow();
            let (Some(p), Some(info)) = (m.path.clone(), m.info.clone()) else {
                return;
            };
            if info.kind != MediaKind::Video {
                return;
            }
            (
                p,
                m.trim_in.unwrap_or(0.0),
                m.trim_out.unwrap_or(info.duration_secs),
            )
        };
        if end <= start + 0.05 {
            self.show_toast("Set a trim end after trim start first ([ and ])");
            return;
        }
        let default_out = default_trim_output_path(&path);
        let file_dialog = gtk4::FileDialog::new();
        file_dialog.set_title("Export Trimmed Video");
        if let Some(name) = default_out.file_name().and_then(|n| n.to_str()) {
            file_dialog.set_initial_name(Some(name));
        }
        if let Some(parent) = default_out.parent() {
            file_dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
        }
        let win = self.clone();
        file_dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(dest) = file.path()
            {
                let src = path.clone();
                let out = dest.clone();
                win.show_toast("Exporting trimmed clip…");
                let (tx, rx) = std::sync::mpsc::channel();
                crate::image_loader::run_background(move || {
                    let _ = tx.send(trim_video(&src, &out, start, end));
                });
                let w2 = win.clone();
                glib::timeout_add_local(Duration::from_millis(30), move || match rx.try_recv() {
                    Ok(Ok(())) => {
                        w2.show_toast(&format!(
                            "Saved {}",
                            dest.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        glib::ControlFlow::Break
                    }
                    Ok(Err(e)) => {
                        w2.show_toast(&e);
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(_) => glib::ControlFlow::Break,
                });
            }
        });
    }

    fn export_current_frame(&self) {
        let Some(rgba) = self.viewport.get_rendered_rgba() else {
            return;
        };
        let path = {
            let s = self.state.borrow();
            s.paths.get(s.current_index).cloned()
        };
        let file_dialog = gtk4::FileDialog::new();
        file_dialog.set_title("Export Current Frame");
        if let Some(ref p) = path {
            let stem = p.file_stem().unwrap_or_default().to_string_lossy();
            file_dialog.set_initial_name(Some(&format!("{stem}-frame.png")));
            if let Some(parent) = p.parent() {
                file_dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
            }
        }
        let win = self.clone();
        file_dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(dest) = file.path()
            {
                let img = image::DynamicImage::ImageRgba8((*rgba).clone());
                let (tx, rx) = std::sync::mpsc::channel();
                let d = dest.clone();
                crate::image_loader::run_background(move || {
                    let _ = tx.send(save_image(&img, &d));
                });
                let w2 = win.clone();
                glib::timeout_add_local(Duration::from_millis(20), move || match rx.try_recv() {
                    Ok(Ok(())) => {
                        w2.show_toast(&format!(
                            "Exported {}",
                            dest.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        glib::ControlFlow::Break
                    }
                    Ok(Err(e)) => {
                        w2.show_toast(&e);
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(_) => glib::ControlFlow::Break,
                });
            }
        });
    }

    // -----------------------------------------------------------------------
    // Context Menu & Quick Actions
    // -----------------------------------------------------------------------

    fn show_context_menu(&self, x: f64, y: f64) {
        let Some(path) = self
            .state
            .borrow()
            .paths
            .get(self.state.borrow().current_index)
            .cloned()
        else {
            return;
        };

        if let Some(old) = self.context_popover.borrow_mut().take() {
            old.popdown();
            old.unparent();
        }

        let popover = Popover::new();
        popover.add_css_class("context-menu-popover");
        popover.set_has_arrow(false);
        popover.set_parent(self.viewport.widget());
        popover.set_pointing_to(Some(&gdk4::Rectangle::new(x as i32, y as i32, 1, 1)));

        let vbox = Box::new(Orientation::Vertical, 2);
        vbox.set_size_request(210, -1);

        let add_item = |label: &str, danger: bool, action: std::rc::Rc<dyn Fn()>| {
            let btn = Button::with_label(label);
            btn.set_has_frame(false);
            btn.add_css_class("context-menu-btn");
            if danger {
                btn.add_css_class("danger");
            }
            if let Some(child) = btn.child().and_then(|c| c.downcast::<Label>().ok()) {
                child.set_halign(gtk4::Align::Start);
            }
            let p_weak = popover.downgrade();
            btn.connect_clicked(move |_| {
                if let Some(p) = p_weak.upgrade() {
                    p.popdown();
                }
                action();
            });
            vbox.append(&btn);
        };

        let vp_copy = self.viewport.clone();
        let win_ci = self.clone();
        add_item(
            "Copy Image",
            false,
            Rc::new(move || {
                let Some(rgba) = vp_copy.get_rendered_rgba() else {
                    return;
                };
                let (tx, rx) = std::sync::mpsc::channel();
                crate::image_loader::run_background(move || {
                    let mut png_bytes = Vec::new();
                    let ok = image::DynamicImage::ImageRgba8((*rgba).clone())
                        .write_to(
                            &mut std::io::Cursor::new(&mut png_bytes),
                            image::ImageFormat::Png,
                        )
                        .is_ok();
                    let _ = tx.send(if ok { Some(png_bytes) } else { None });
                });
                let win_done = win_ci.clone();
                glib::timeout_add_local(Duration::from_millis(20), move || match rx.try_recv() {
                    Ok(Some(png_bytes)) => {
                        let bytes = glib::Bytes::from_owned(png_bytes);
                        let provider = gdk4::ContentProvider::for_bytes("image/png", &bytes);
                        if let Some(display) = gdk4::Display::default() {
                            let _ = display.clipboard().set_content(Some(&provider));
                            win_done.show_toast("Image copied to clipboard");
                        }
                        glib::ControlFlow::Break
                    }
                    Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                });
            }),
        );

        let p_cp = path.clone();
        let win_cp = self.clone();
        add_item(
            "Copy File Path",
            false,
            Rc::new(move || {
                if let Some(display) = gdk4::Display::default() {
                    display.clipboard().set_text(&p_cp.to_string_lossy());
                    win_cp.show_toast("File path copied");
                }
            }),
        );

        let p_cn = path.clone();
        let win_cn = self.clone();
        add_item(
            "Copy Filename",
            false,
            Rc::new(move || {
                let name = p_cn.file_name().unwrap_or_default().to_string_lossy();
                if let Some(display) = gdk4::Display::default() {
                    display.clipboard().set_text(&name);
                    win_cn.show_toast("Filename copied");
                }
            }),
        );

        let p_rev = path.clone();
        add_item(
            "Reveal in File Manager",
            false,
            Rc::new(move || {
                if let Some(parent) = p_rev.parent() {
                    let _ = Command::new("xdg-open").arg(parent).spawn();
                }
            }),
        );

        let win_ren = self.clone();
        let p_ren = path.clone();
        add_item(
            "Rename…",
            false,
            Rc::new(move || {
                win_ren.show_rename_dialog(&p_ren);
            }),
        );

        let p_wp = path.clone();
        let win_wp = self.clone();
        if !crate::media_loader::is_video_file(&path) {
            add_item(
                "Set as Wallpaper",
                false,
                Rc::new(move || {
                    win_wp.set_as_wallpaper(&p_wp);
                }),
            );
        }

        if self.media.borrow().info.is_some() {
            let win_ef = self.clone();
            add_item(
                "Export Current Frame…",
                false,
                Rc::new(move || {
                    win_ef.export_current_frame();
                }),
            );
        }

        let win_sc = self.clone();
        add_item(
            "Save Copy…",
            false,
            Rc::new(move || {
                win_sc.save_current_force_copy();
            }),
        );

        let win_upd_ctx = self.clone();
        add_item(
            "Check for Updates…",
            false,
            Rc::new(move || {
                win_upd_ctx.open_update_dialog();
            }),
        );

        let win_tr = self.clone();
        add_item(
            "Move to Trash",
            true,
            Rc::new(move || {
                win_tr.trash_current();
            }),
        );

        popover.set_child(Some(&vbox));
        let pop_ref = self.context_popover.clone();
        popover.connect_closed(move |p| {
            p.unparent();
            let mut r = pop_ref.borrow_mut();
            if r.as_ref() == Some(p) {
                *r = None;
            }
        });
        *self.context_popover.borrow_mut() = Some(popover.clone());
        popover.popup();
    }

    fn show_rename_dialog(&self, path: &Path) {
        let dialog = libadwaita::AlertDialog::new(Some("Rename File"), None);
        let entry = Entry::new();
        entry.set_text(&path.file_name().unwrap_or_default().to_string_lossy());
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("rename", "Rename");
        dialog.set_response_appearance("rename", libadwaita::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));

        let win = self.clone();
        let orig = path.to_path_buf();
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, move |resp| {
            if resp == "rename" {
                let new_name = entry.text().trim().to_string();
                if new_name.is_empty() || new_name.contains('/') {
                    win.show_toast("Invalid filename");
                    return;
                }
                let target = orig
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(&new_name);
                if target.exists() {
                    win.show_toast("A file with that name already exists");
                    return;
                }
                match std::fs::rename(&orig, &target) {
                    Ok(()) => {
                        win.cache.remove(&orig);
                        let (paths, idx) = {
                            let mut s = win.state.borrow_mut();
                            let idx = s.current_index;
                            if let Some(slot) = s.paths.get_mut(idx) {
                                *slot = target.clone();
                            }
                            (s.paths.clone(), idx)
                        };
                        win.load_initial_paths(paths, idx);
                        win.show_toast(&format!("Renamed to {new_name}"));
                    }
                    Err(e) => win.show_toast(&format!("Rename failed: {e}")),
                }
            }
        });
    }

    fn set_as_wallpaper(&self, path: &Path) {
        let p = path.to_string_lossy().to_string();
        let ok = Command::new("omarchy-theme-bg-set")
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success())
            || Command::new("swww")
                .args(["img", &p])
                .status()
                .is_ok_and(|s| s.success())
            || Command::new("hyprctl")
                .args(["hyprpaper", "wallpaper", &format!(",{p}")])
                .status()
                .is_ok_and(|s| s.success());
        if ok {
            self.show_toast("Wallpaper updated");
        } else {
            self.show_toast(
                "No wallpaper tool available (omarchy-theme-bg-set / swww / hyprpaper)",
            );
        }
    }

    // -----------------------------------------------------------------------
    // Existing RAW / Save / Nav / Chrome Workflows
    // -----------------------------------------------------------------------

    pub fn open_current_in_raw_editor(&self) {
        let path = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            s.paths[s.current_index].clone()
        };

        if crate::raw_loader::is_raw_image(&path) {
            if !crate::external_editor::has_raw_compatible_app() {
                let win_clone = self.clone();
                self.show_toast_with_action(
                    "No RAW editor installed. Install Darktable, RawTherapee, or digiKam.",
                    "Choose…",
                    move || win_clone.show_raw_chooser_popover(),
                );
                return;
            }
            let config = crate::external_editor::load_config();
            if config.editor.always_launch_default {
                self.launch_default_raw_editor();
            } else {
                self.show_raw_chooser_popover();
            }
        }
    }

    pub fn show_toast(&self, message: &str) {
        let toast = libadwaita::Toast::new(message);
        toast.set_timeout(4);
        self.toast_overlay.add_toast(toast);
    }

    pub fn show_toast_with_action<F: Fn() + 'static>(
        &self,
        message: &str,
        button_label: &str,
        on_click: F,
    ) {
        let toast = libadwaita::Toast::new(message);
        toast.set_button_label(Some(button_label));
        toast.set_timeout(4);
        toast.connect_button_clicked(move |_| on_click());
        self.toast_overlay.add_toast(toast);
    }

    pub fn launch_default_raw_editor(&self) {
        let path = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            s.paths[s.current_index].clone()
        };
        if let Some(editor) = crate::external_editor::get_preferred_editor() {
            let config = crate::external_editor::load_config();
            if let Ok(name) = crate::external_editor::launch_raw_editor(
                &editor,
                &path,
                config.editor.custom_command.as_deref(),
            ) {
                self.show_toast(&format!("Opening in {}…", name));
            }
        } else {
            self.show_raw_chooser_popover();
        }
    }

    pub fn show_raw_chooser_popover(&self) {
        let path = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            s.paths[s.current_index].clone()
        };
        if let Some(existing) = self.raw_chooser_popover.borrow_mut().take() {
            existing.popdown();
            existing.unparent();
        }
        let win_refresh = self.clone();
        let win_toast = self.clone();
        let path_for_refresh = path.clone();
        let popover = crate::external_editor::create_raw_chooser_popover(
            &path,
            move |app_name| win_toast.show_toast(&format!("Opening in {}…", app_name)),
            move || win_refresh.update_raw_button_tooltip(&path_for_refresh),
        );
        popover.set_parent(self.toolbar.open_raw_button());
        let pop_ref = self.raw_chooser_popover.clone();
        popover.connect_closed(move |p| {
            p.unparent();
            let mut r = pop_ref.borrow_mut();
            if r.as_ref() == Some(p) {
                *r = None;
            }
        });
        *self.raw_chooser_popover.borrow_mut() = Some(popover.clone());
        popover.popup();
    }

    pub fn update_raw_button_tooltip(&self, path: &Path) {
        let is_raw = crate::raw_loader::is_raw_image(path);
        if is_raw {
            let config = crate::external_editor::load_config();
            let editor_name =
                crate::external_editor::get_preferred_editor().map(|e| e.display_name);
            let tip = match (editor_name, config.editor.always_launch_default) {
                (Some(name), true) => {
                    format!("Open RAW in {} (Ctrl+O / o) • Right-click to choose", name)
                }
                (Some(name), false) => {
                    format!("Choose RAW Editor (Ctrl+O / o) • Default: {}", name)
                }
                (None, _) => "Choose RAW Editor (Ctrl+O / o)".to_string(),
            };
            self.toolbar.set_open_raw_visible(true, Some(&tip));
        } else {
            self.toolbar.set_open_raw_visible(false, None);
        }
    }

    pub fn next_image(&self) {
        let (curr, total) = {
            let s = self.state.borrow();
            (s.current_index, s.paths.len())
        };
        if total > 0 && curr + 1 < total {
            self.go_to_index(curr + 1);
        }
    }

    pub fn prev_image(&self) {
        let curr = self.state.borrow().current_index;
        if curr > 0 {
            self.go_to_index(curr - 1);
        }
    }

    pub fn toggle_zen(&self) {
        let mut s = self.state.borrow_mut();
        s.zen_mode = !s.zen_mode;
        let zen = s.zen_mode;
        let filmstrip_visible = s.filmstrip_visible;
        drop(s);

        if zen {
            self.top_bar.set_visible(false);
            self.bottom_bar.set_visible(false);
            self.btn_nav_left.set_visible(false);
            self.btn_nav_right.set_visible(false);
            self.filmstrip.widget().set_visible(false);
        } else {
            self.top_bar.set_visible(true);
            self.bottom_bar.set_visible(true);
            self.btn_nav_left.set_visible(true);
            self.btn_nav_right.set_visible(true);
            self.filmstrip.widget().set_visible(filmstrip_visible);
            self.crop_bar.set_visible(self.viewport.is_in_crop_mode());
            self.update_save_button();
        }
    }

    pub fn toggle_filmstrip(&self) {
        let mut s = self.state.borrow_mut();
        s.filmstrip_visible = !s.filmstrip_visible;
        let vis = s.filmstrip_visible && !s.zen_mode;
        self.filmstrip.widget().set_visible(vis);
        self.toolbar.set_filmstrip_active(vis);
    }

    pub fn trash_current(&self) {
        self.stop_media();
        let (current_path, curr_idx) = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            (s.paths[s.current_index].clone(), s.current_index)
        };
        if let Err(e) = trash_file(&current_path) {
            self.show_toast(&e);
            return;
        }
        self.cache.remove(&current_path);
        let new_paths = {
            let mut s = self.state.borrow_mut();
            s.paths.retain(|p| p != &current_path);
            s.paths.clone()
        };
        if new_paths.is_empty() {
            let mut s = self.state.borrow_mut();
            s.current_index = 0;
            self.filmstrip.set_paths(Vec::new(), 0);
            self.metadata_pill.update("", 0, 0, 100, 0, 0);
            drop(s);
            self.show_home();
            return;
        }
        let new_idx = curr_idx.min(new_paths.len() - 1);
        self.load_initial_paths(new_paths, new_idx);
    }

    pub fn open_update_dialog(&self) {
        let known = self.available_update.borrow().clone();
        crate::updater::show_update_dialog(&self.window, known);
    }

    #[cfg(not(test))]
    fn schedule_background_update_check(&self) {
        let win = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::updater::check_for_updates());
            });
            let w = win.clone();
            glib::timeout_add_local(Duration::from_millis(100), move || match rx.try_recv() {
                Ok(Ok(crate::updater::UpdateCheckResult::UpdateAvailable(info))) => {
                    w.btn_top_update.set_label(&format!("Update {}", info.tag));
                    w.btn_top_update.set_visible(true);
                    w.show_toast_with_action(
                        &format!("Omaview {} is available", info.tag),
                        "Update…",
                        {
                            let w2 = w.clone();
                            move || w2.open_update_dialog()
                        },
                    );
                    *w.available_update.borrow_mut() = Some(info);
                    glib::ControlFlow::Break
                }
                Ok(_) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }

    pub fn update_save_button(&self) {
        let has_edits = self.viewport.get_edits().has_any_edits();
        self.toolbar.set_save_visible(has_edits);
        self.btn_top_save
            .set_visible(has_edits && !self.state.borrow().zen_mode);
    }

    fn save_current_force_copy(&self) {
        let (current_path, edits) = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            (s.paths[s.current_index].clone(), self.viewport.get_edits())
        };
        let Some(loaded) = self.viewport.get_current_image() else {
            return;
        };
        self.prompt_save_as(loaded, edits, current_path);
    }

    fn prompt_save_as(&self, loaded: Arc<DecodedImage>, edits: ImageEdits, orig_path: PathBuf) {
        let file_dialog = gtk4::FileDialog::new();
        file_dialog.set_title("Save As Copy…");
        let stem = orig_path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = if crate::raw_loader::is_raw_image(&orig_path)
            || crate::media_loader::is_video_file(&orig_path)
            || crate::media_loader::is_psd_image(&orig_path)
            || crate::media_loader::is_jxl_image(&orig_path)
            || crate::dds_loader::is_dds_image(&orig_path)
        {
            "png".to_string()
        } else {
            orig_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_string()
        };
        file_dialog.set_initial_name(Some(&format!("{stem}-edited.{ext}")));
        if let Some(parent) = orig_path.parent() {
            file_dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
        }

        let win_save = self.clone();
        file_dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(dest_path) = file.path()
            {
                win_save.save_processed(
                    loaded.dynamic_image(),
                    loaded.hdr.clone(),
                    edits.clone(),
                    dest_path,
                    true,
                );
            }
        });
    }

    pub fn save_current(&self) {
        if self.saving.get() {
            return;
        }
        let (current_path, edits) = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            (s.paths[s.current_index].clone(), self.viewport.get_edits())
        };
        if !edits.has_any_edits() {
            return;
        }
        let Some(loaded) = self.viewport.get_current_image() else {
            return;
        };

        let copy_only = crate::raw_loader::is_raw_image(&current_path)
            || crate::media_loader::is_video_file(&current_path)
            || crate::media_loader::is_psd_image(&current_path)
            || crate::media_loader::is_jxl_image(&current_path)
            || crate::dds_loader::is_dds_image(&current_path);

        let dialog = libadwaita::AlertDialog::new(
            Some("Save Changes?"),
            Some(if copy_only {
                "Save the edited image as a new copy (original remains untouched)."
            } else {
                "Save to a new file (keeps original untouched) or overwrite the original."
            }),
        );

        dialog.add_response("cancel", "Cancel");
        if !copy_only {
            dialog.add_response("overwrite", "Overwrite");
            dialog
                .set_response_appearance("overwrite", libadwaita::ResponseAppearance::Destructive);
        }
        dialog.add_response("save_as", "Save Copy…");
        dialog.set_response_appearance("save_as", libadwaita::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save_as"));
        dialog.set_close_response("cancel");

        let win_clone = self.clone();
        let path_to_save = current_path.clone();

        dialog.choose(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |response| match response.as_str() {
                "overwrite" => {
                    win_clone.save_processed(
                        loaded.dynamic_image(),
                        loaded.hdr.clone(),
                        edits.clone(),
                        path_to_save.clone(),
                        false,
                    );
                }
                "save_as" => {
                    win_clone.prompt_save_as(loaded.clone(), edits.clone(), path_to_save.clone());
                }
                _ => {}
            },
        );
    }

    fn save_processed(
        &self,
        image: Arc<image::DynamicImage>,
        hdr: Option<Arc<crate::image_loader::HdrBuffer>>,
        edits: ImageEdits,
        path: PathBuf,
        as_copy: bool,
    ) {
        if self.saving.replace(true) {
            return;
        }
        self.stack.set_sensitive(false);
        let generation = self.state.borrow().load_generation;
        let dest = path.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        crate::image_loader::run_background(move || {
            let processed = apply_all_edits_with_hdr(&image, hdr.as_deref(), &edits);
            let _ = sender.send(save_image(&processed, &dest));
        });
        let win = self.clone();
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(_) => Err("Image save worker stopped".into()),
            };
            win.saving.set(false);
            win.stack.set_sensitive(true);
            match result {
                Ok(()) => {
                    win.cache.remove(&path);
                    win.filmstrip.invalidate(&path);
                    win.home_screen.invalidate(&path);
                    if win.state.borrow().load_generation == generation {
                        if as_copy {
                            let (paths, idx) = {
                                let mut s = win.state.borrow_mut();
                                let idx = if let Some(idx) = s.paths.iter().position(|p| p == &path)
                                {
                                    idx
                                } else {
                                    s.paths.push(path.clone());
                                    s.paths.len() - 1
                                };
                                (s.paths.clone(), idx)
                            };
                            win.load_initial_paths(paths, idx);
                        } else {
                            let idx = win.state.borrow().current_index;
                            win.go_to_index(idx);
                        }
                    }
                }
                Err(error) => win.show_toast(&error),
            }
            glib::ControlFlow::Break
        });
    }

    pub fn show_info_popover(&self) {
        let (current_path, loaded) = {
            let s = self.state.borrow();
            if s.paths.is_empty() {
                return;
            }
            (
                s.paths[s.current_index].clone(),
                self.viewport.get_current_image(),
            )
        };

        if let Some(loaded_img) = loaded {
            let popover = create_exif_popover(
                &current_path,
                loaded_img.width,
                loaded_img.height,
                &loaded_img.file_size_formatted,
                loaded_img.bit_depth_label.as_deref(),
                loaded_img.dds_info.as_ref(),
                loaded_img.media_info.as_ref(),
            );
            popover.set_parent(self.toolbar.info_button());
            popover.connect_closed(|p| p.unparent());
            popover.popup();
        }
    }

    fn update_metadata_pill(&self, zoom_pct: u32) {
        let s = self.state.borrow();
        if s.paths.is_empty() {
            self.metadata_pill.update("", 0, 0, zoom_pct, 0, 0);
            return;
        }
        if let Some(loaded) = self.viewport.get_current_image() {
            let filename = loaded
                .path
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or("");
            let (rw, rh) = self.viewport.rendered_dimensions();
            let (w, h) = if rw > 0 && rh > 0 {
                (rw, rh)
            } else {
                (loaded.width, loaded.height)
            };
            self.metadata_pill
                .update(filename, w, h, zoom_pct, s.current_index, s.paths.len());
        }
    }

    fn update_metadata_pill_with(&self, loaded: &DecodedImage, idx: usize, total: usize) {
        let filename = loaded
            .path
            .file_name()
            .and_then(|f| f.to_str())
            .unwrap_or("");
        let zoom_pct = self.viewport.get_zoom_pct();
        self.metadata_pill
            .update(filename, loaded.width, loaded.height, zoom_pct, idx, total);
    }

    fn refresh_current_metadata(&self) {
        let zoom_pct = self.viewport.get_zoom_pct();
        self.update_metadata_pill(zoom_pct);
    }

    fn preload_neighbors(&self, current_idx: usize) {
        let (near, far, current_path) = {
            let s = self.state.borrow();
            let mut near = Vec::new();
            let mut far = Vec::new();
            if current_idx + 1 < s.paths.len() {
                near.push(s.paths[current_idx + 1].clone());
            }
            if current_idx > 0 {
                near.push(s.paths[current_idx - 1].clone());
            }
            if current_idx + 2 < s.paths.len() {
                far.push(s.paths[current_idx + 2].clone());
            }
            if current_idx >= 2 {
                far.push(s.paths[current_idx - 2].clone());
            }
            if current_idx + 3 < s.paths.len() {
                far.push(s.paths[current_idx + 3].clone());
            }
            (near, far, s.paths.get(current_idx).cloned())
        };

        let mut wanted = near.clone();
        wanted.extend(far.iter().cloned());
        if let Some(cp) = current_path {
            wanted.push(cp);
        }
        self.cache.retain_image_requests(&wanted);
        for path in near {
            self.cache.prefetch_image_priority(path, 1);
        }
        for path in far {
            self.cache.prefetch_image_priority(path, 2);
        }
    }

    fn handle_dropped_paths(&self, raw_paths: Vec<PathBuf>) {
        let mut valid_images = Vec::new();
        for p in raw_paths {
            if p.is_dir() {
                valid_images.append(&mut crate::util::scan_directory_images(&p));
            } else if p.is_file() && is_supported_image(&p) {
                valid_images.push(p);
            }
        }
        if !valid_images.is_empty() {
            self.load_initial_paths(valid_images, 0);
        }
    }
}

#[cfg(test)]
pub fn verify_gui_regressions() {
    fn pump_until(condition: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "GTK operation timed out"
            );
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let dir = std::env::temp_dir().join(format!("omaview-gui-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("first.png");
    let second = dir.join("second.png");
    image::DynamicImage::new_rgb8(16, 8).save(&first).unwrap();
    image::DynamicImage::new_rgb8(12, 6).save(&second).unwrap();
    let app = libadwaita::Application::builder()
        .application_id("org.omarchy.omaview.tests")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let win = MainWindow::new(&app, Rc::new(ThemeManager::new()));
    win.load_initial_paths(vec![first.clone(), second.clone()], 99);
    assert_eq!(win.state.borrow().current_index, 1);
    pump_until(|| win.viewport.get_current_image().is_some());
    assert_eq!(win.viewport.get_current_image().unwrap().path, second);
    win.window.present();
    pump_until(|| win.viewport.widget().width() > 0);
    win.toggle_zen();
    win.toggle_zen();
    win.viewport.rotate_cw();
    assert_eq!(win.viewport.get_edits().rotation, 90);
    win.go_to_index(0);
    assert!(!win.viewport.get_edits().has_any_edits());
    pump_until(|| win.viewport.get_current_image().is_some());
    assert_eq!(win.viewport.get_current_image().unwrap().path, first);
    win.viewport.zoom_in();
    pump_until(|| {
        !win.viewport.widget().settings().is_gtk_enable_animations()
            || win.viewport.get_zoom_pct() > 100
    });
    win.viewport.zoom_fit();
    let image = win.viewport.get_current_image().unwrap().dynamic_image();
    win.save_processed(
        image,
        None,
        ImageEdits {
            rotation: 90,
            ..Default::default()
        },
        first.clone(),
        false,
    );
    pump_until(|| !win.saving.get() && win.viewport.get_current_image().is_some());
    let reloaded = win.viewport.get_current_image().unwrap();
    assert_eq!((reloaded.width, reloaded.height), (8, 16));
    win.viewport.zoom_100();
    win.viewport.zoom_fill();
    win.viewport.zoom_fit();
    win.window.close();
    ACTIVE_WINDOW.with(|cell| *cell.borrow_mut() = None);
    std::fs::remove_dir_all(dir).unwrap();
}
