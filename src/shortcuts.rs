use gdk4::Key;
use gtk4::prelude::*;
use gtk4::{EventControllerKey, Window};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum AppAction {
    Home,
    NextImage,
    PrevImage,
    SpaceKey,
    StepFramePrev,
    StepFrameNext,
    ZoomIn,
    ZoomOut,
    Zoom100,
    ZoomFit,
    ZoomFill,
    RotateCw,
    RotateCcw,
    FlipH,
    FlipV,
    ToggleCrop,
    ApplyCrop,
    CropRatioFreeform,
    CropRatioSquare,
    CropRatio16_9,
    ToggleAdjustments,
    ToggleColorPicker,
    ColorPickerHold(bool),
    TogglePixelGrid,
    TrimIn,
    TrimOut,
    ToggleInfo,
    Trash,
    ToggleZen,
    ToggleFilmstrip,
    Save,
    CheckUpdates,
    OpenExternal,
    OpenExternalChooser,
    ShowHelp,
    ToggleFullscreen,
    Escape,
    Quit,
}

pub fn create_key_controller<F: Fn(AppAction) -> glib::Propagation + 'static>(
    handler: F,
) -> EventControllerKey {
    let controller = EventControllerKey::new();
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let handler_rc = std::rc::Rc::new(handler);
    let h_press = handler_rc.clone();
    controller.connect_key_pressed(move |controller, key, _keycode, state| {
        // Popover text fields receive all keys; sliders keep navigation/arrow keys
        // while still allowing Escape and a/e to close the Adjustments popover.
        if let Some(window) = controller
            .widget()
            .and_then(|w| w.downcast::<Window>().ok())
            && let Some(focus) = gtk4::prelude::GtkWindowExt::focus(&window)
        {
            if focus.is::<gtk4::Editable>() || focus.is::<gtk4::TextView>() {
                return glib::Propagation::Proceed;
            }
            if focus.is::<gtk4::Range>()
                && !matches!(
                    key,
                    Key::Escape | Key::a | Key::A | Key::e | Key::E | Key::q | Key::Q
                )
            {
                return glib::Propagation::Proceed;
            }
        }
        let is_ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
        let is_shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

        let action = match key {
            Key::Alt_L | Key::Alt_R => Some(AppAction::ColorPickerHold(true)),
            Key::Home => Some(AppAction::Home),
            Key::space => Some(AppAction::SpaceKey),
            Key::Left if is_shift => Some(AppAction::StepFramePrev),
            Key::Right if is_shift => Some(AppAction::StepFrameNext),
            Key::j | Key::Right => Some(AppAction::NextImage),
            Key::k | Key::Left | Key::BackSpace => Some(AppAction::PrevImage),

            Key::plus | Key::equal | Key::KP_Add => Some(AppAction::ZoomIn),
            Key::Up if is_ctrl => Some(AppAction::ZoomIn),

            Key::minus | Key::underscore | Key::KP_Subtract => Some(AppAction::ZoomOut),
            Key::Down if is_ctrl => Some(AppAction::ZoomOut),

            Key::_0 | Key::KP_0 => Some(AppAction::Zoom100),
            Key::_1 | Key::KP_1 => Some(AppAction::CropRatioSquare),
            Key::_2 | Key::KP_2 => Some(AppAction::CropRatio16_9),
            Key::_3 | Key::KP_3 => Some(AppAction::Zoom100),
            Key::f | Key::F => Some(AppAction::ZoomFit),

            Key::r if !is_shift => Some(AppAction::RotateCw),
            Key::R | Key::r if is_shift => Some(AppAction::RotateCcw),

            Key::h | Key::H => Some(AppAction::FlipH),
            Key::v | Key::V => Some(AppAction::FlipV),

            Key::c | Key::C if !is_shift => Some(AppAction::ToggleCrop),
            Key::C | Key::c if is_shift => Some(AppAction::ToggleColorPicker),
            Key::Return | Key::KP_Enter => Some(AppAction::ApplyCrop),

            Key::p | Key::P => Some(AppAction::TogglePixelGrid),
            Key::bracketleft => Some(AppAction::TrimIn),
            Key::bracketright => Some(AppAction::TrimOut),

            Key::a | Key::A | Key::e | Key::E => Some(AppAction::ToggleAdjustments),
            Key::i | Key::I => Some(AppAction::ToggleInfo),

            Key::Delete | Key::d | Key::D => Some(AppAction::Trash),

            Key::Tab | Key::z | Key::Z => Some(AppAction::ToggleZen),
            Key::g | Key::G => Some(AppAction::ToggleFilmstrip),

            Key::s | Key::S => Some(AppAction::Save),
            Key::u | Key::U => Some(AppAction::CheckUpdates),
            Key::o | Key::O if !is_shift => Some(AppAction::OpenExternal),
            Key::O | Key::o if is_shift => Some(AppAction::OpenExternalChooser),

            Key::question | Key::slash if is_shift => Some(AppAction::ShowHelp),
            Key::F1 => Some(AppAction::ShowHelp),
            Key::F11 => Some(AppAction::ToggleFullscreen),

            Key::Escape => Some(AppAction::Escape),
            Key::q | Key::Q => Some(AppAction::Quit),

            _ => None,
        };

        if let Some(act) = action {
            h_press(act)
        } else {
            glib::Propagation::Proceed
        }
    });

    controller.connect_key_released(move |_, key, _keycode, _state| {
        if matches!(key, Key::Alt_L | Key::Alt_R) {
            let _ = handler_rc(AppAction::ColorPickerHold(false));
        }
    });

    controller
}

pub fn show_shortcuts_dialog(parent: &impl IsA<Window>) {
    let dialog = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Keyboard Shortcuts")
        .default_width(420)
        .default_height(560)
        .build();

    dialog.add_css_class("floating-pill");

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    vbox.set_margin_top(20);
    vbox.set_margin_bottom(20);
    vbox.set_margin_start(24);
    vbox.set_margin_end(24);

    let title = gtk4::Label::new(None);
    title.set_markup("<span weight='bold' size='large'>Omaview Shortcuts</span>");
    title.set_halign(gtk4::Align::Center);
    vbox.append(&title);

    let shortcuts = [
        ("Home", "Return to Albums / Home screen"),
        ("j / →", "Next image / video"),
        ("k / ← / Backspace", "Previous image / video"),
        ("Space", "Play/Pause (media) or Next (still)"),
        ("Shift+← / Shift+→", "Step frame backward / forward"),
        ("[ / ]", "Set video trim start / end"),
        ("+ / = / Ctrl+↑", "Zoom in"),
        ("- / Ctrl+↓", "Zoom out"),
        ("1 / 2 / 3", "Fit / Fill / 1:1 (or crop ratios in crop)"),
        ("0 / f", "100% Actual size / Fit to window"),
        (
            "Hold Alt / Shift+C",
            "Color picker (HDR float, HEX, RGB, HSL)",
        ),
        ("p", "Toggle pixel grid (8×–24× zoom)"),
        ("r / R", "Rotate CW / CCW"),
        ("h / v", "Flip Horizontal / Vertical"),
        ("c / Enter", "Crop mode / Apply crop"),
        ("a / e", "Adjustments & Levels histogram"),
        ("i", "Image / DDS / Media details & EXIF"),
        ("Delete / d", "Move to trash (gio safe)"),
        ("Tab / z", "Zen mode (hide chrome)"),
        ("g", "Toggle filmstrip"),
        ("s / Ctrl+S", "Save changes (Copy / Overwrite)"),
        ("u", "Check for Omaview updates"),
        ("o / Shift+O", "Open / choose RAW external editor"),
        ("Right-click", "Context menu (copy, reveal, wallpaper)"),
        ("F11", "Toggle fullscreen"),
        ("q / Esc", "Quit / Close drawer"),
    ];

    let grid = gtk4::Grid::new();
    grid.set_column_spacing(24);
    grid.set_row_spacing(8);

    for (row, (key, desc)) in shortcuts.iter().enumerate() {
        let key_lbl = gtk4::Label::new(Some(key));
        key_lbl.set_halign(gtk4::Align::Start);
        key_lbl.add_css_class("dim-label");

        let desc_lbl = gtk4::Label::new(Some(desc));
        desc_lbl.set_halign(gtk4::Align::Start);

        grid.attach(&key_lbl, 0, row as i32, 1, 1);
        grid.attach(&desc_lbl, 1, row as i32, 1, 1);
    }

    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_child(Some(&grid));
    scrolled.set_vexpand(true);
    vbox.append(&scrolled);

    let close_btn = gtk4::Button::with_label("Close");
    let dialog_weak = dialog.downgrade();
    close_btn.connect_clicked(move |_| {
        if let Some(d) = dialog_weak.upgrade() {
            d.close();
        }
    });
    close_btn.set_halign(gtk4::Align::Center);
    vbox.append(&close_btn);

    dialog.set_child(Some(&vbox));
    dialog.present();
}
