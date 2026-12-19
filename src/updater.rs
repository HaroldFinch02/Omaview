//! In-app GitHub Releases auto-updater (zero extra Cargo dependencies).
//!
//! Checks `https://api.github.com/repos/HaroldFinch02/Omaview/releases/latest`
//! on a background thread using `curl`, compares semantic versions against
//! `CARGO_PKG_VERSION`, displays release notes in a glassmorphic update dialog,
//! verifies the release archive's `.sha256` checksum via `sha256sum`, extracts
//! the archive with `tar`, and atomically replaces the installed binary.

use gtk4::prelude::*;
use gtk4::{Box, Button, Label, Orientation, ScrolledWindow, TextView, Window};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

pub const REPO: &str = "HaroldFinch02/Omaview";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub notes: String,
    pub html_url: String,
    pub tarball_url: String,
    pub sha256_url: Option<String>,
    pub published_at: String,
    pub tarball_name: String,
}

#[derive(Debug, Clone)]
pub enum UpdateCheckResult {
    UpdateAvailable(ReleaseInfo),
    UpToDate(String),
}

pub fn detect_arch() -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        other => Err(format!(
            "Unsupported architecture '{other}' for prebuilt binaries (supported: x86_64, aarch64)"
        )),
    }
}

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Minimal RFC 8259 JSON string decoder starting immediately after opening `"`.
fn parse_json_string(input: &str, start_after_quote: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut chars = input[start_after_quote..].char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, start_after_quote + idx + 1)),
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            hex.push(chars.next()?.1);
                        }
                        if let Ok(code) = u32::from_str_radix(&hex, 16)
                            && let Some(uc) = char::from_u32(code)
                        {
                            out.push(uc);
                        }
                    }
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    None
}

/// Extracts a top-level string field from a JSON object slice.
fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let bytes = json.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            b'"' => {
                if depth == 1 && json[i..].starts_with(&needle) {
                    let mut j = i + needle.len();
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'"' {
                            return parse_json_string(json, j + 1).map(|(v, _)| v);
                        }
                    }
                }
                in_str = true;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Extracts `(name, browser_download_url)` pairs from the top-level `"assets"` array.
fn extract_assets(json: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let needle = "\"assets\"";
    let bytes = json.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut arr_start: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            b'"' => {
                if depth == 1 && json[i..].starts_with(needle) {
                    let mut j = i + needle.len();
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'[' {
                            arr_start = Some(j);
                            break;
                        }
                    }
                }
                in_str = true;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(arr_start) = arr_start else {
        return out;
    };
    let arr = &json[arr_start..];
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut obj_start: Option<usize> = None;
    for (i, ch) in arr.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            '{' => {
                if depth == 1 {
                    obj_start = Some(i);
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 1
                    && let Some(start) = obj_start.take()
                {
                    let obj = &arr[start..=i];
                    if let (Some(name), Some(url)) = (
                        extract_json_string_field(obj, "name"),
                        extract_json_string_field(obj, "browser_download_url"),
                    ) {
                        out.push((name, url));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn parse_latest_release_json(json: &str, arch: &str) -> Result<ReleaseInfo, String> {
    let tag =
        extract_json_string_field(json, "tag_name").ok_or("Release response missing tag_name")?;
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let notes = extract_json_string_field(json, "body").unwrap_or_default();
    let html_url = extract_json_string_field(json, "html_url")
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases/tag/{tag}"));
    let published_at = extract_json_string_field(json, "published_at")
        .unwrap_or_default()
        .chars()
        .take(10)
        .collect();

    let tarball_name = format!("omaview-{arch}-linux.tar.gz");
    let sha_name = format!("{tarball_name}.sha256");
    let assets = extract_assets(json);
    let tarball_url = assets
        .iter()
        .find(|(n, _)| n == &tarball_name)
        .map(|(_, u)| u.clone())
        .ok_or_else(|| format!("Release {tag} does not include {tarball_name}"))?;
    let sha256_url = assets
        .iter()
        .find(|(n, _)| n == &sha_name)
        .map(|(_, u)| u.clone());

    Ok(ReleaseInfo {
        tag,
        version,
        notes,
        html_url,
        tarball_url,
        sha256_url,
        published_at,
        tarball_name,
    })
}

pub fn check_for_updates() -> Result<UpdateCheckResult, String> {
    let arch = detect_arch()?;
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "12",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: omaview-updater",
            &url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Update check failed: {}", stderr.trim()));
    }
    let body = String::from_utf8(output.stdout).map_err(|e| format!("Invalid UTF-8: {e}"))?;
    let info = parse_latest_release_json(&body, arch)?;
    if is_newer_version(CURRENT_VERSION, &info.version) {
        Ok(UpdateCheckResult::UpdateAvailable(info))
    } else {
        Ok(UpdateCheckResult::UpToDate(info.tag))
    }
}

fn verify_sha256(file_path: &Path, expected_text: &str) -> Result<(), String> {
    let expected = expected_text
        .split_whitespace()
        .next()
        .ok_or("Empty SHA-256 checksum file")?
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid SHA-256 checksum format".into());
    }
    let out = Command::new("sha256sum")
        .arg(file_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to run sha256sum: {e}"))?;
    if !out.status.success() {
        return Err("sha256sum verification command failed".into());
    }
    let actual = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch! Expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".omaview-write-probe-{}", std::process::id()));
    if fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok()
    {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn resolve_install_target() -> (PathBuf, bool) {
    let home_local = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".local/bin/omaview"))
        .unwrap_or_else(|_| PathBuf::from("omaview"));

    if let Ok(exe) = std::env::current_exe() {
        let canonical = exe.canonicalize().unwrap_or(exe);
        if let Some(parent) = canonical.parent()
            && is_dir_writable(parent)
        {
            return (canonical, true);
        }
        return (home_local, false);
    }
    (home_local, true)
}

/// Downloads, SHA-256 verifies, extracts, and atomically installs the latest release binary.
/// Returns the path of the newly installed executable.
pub fn download_and_install(
    info: &ReleaseInfo,
    on_progress: impl Fn(&str),
) -> Result<(PathBuf, bool), String> {
    let arch = detect_arch()?;
    let tmp_dir = std::env::temp_dir().join(format!(
        "omaview-update-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
    ));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Cannot create temp dir: {e}"))?;

    let result = (|| -> Result<(PathBuf, bool), String> {
        let tarball_path = tmp_dir.join(&info.tarball_name);
        on_progress(&format!("Downloading {}…", info.tarball_name));
        let dl = Command::new("curl")
            .args(["-fsSL", "--max-time", "120", "-o"])
            .arg(&tarball_path)
            .arg(&info.tarball_url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed to start curl download: {e}"))?;
        if !dl.status.success() {
            return Err(format!(
                "Download failed: {}",
                String::from_utf8_lossy(&dl.stderr).trim()
            ));
        }

        if let Some(ref sha_url) = info.sha256_url {
            on_progress("Verifying SHA-256 checksum…");
            let sha_out = Command::new("curl")
                .args(["-fsSL", "--max-time", "20", sha_url])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| format!("Failed to download checksum: {e}"))?;
            if !sha_out.status.success() {
                return Err("Could not download release SHA-256 checksum".into());
            }
            let sha_text = String::from_utf8_lossy(&sha_out.stdout);
            verify_sha256(&tarball_path, &sha_text)?;
        }

        on_progress("Extracting archive…");
        let tar_out = Command::new("tar")
            .args(["-xzf"])
            .arg(&tarball_path)
            .args(["-C"])
            .arg(&tmp_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed to run tar: {e}"))?;
        if !tar_out.status.success() {
            return Err(format!(
                "Extract failed: {}",
                String::from_utf8_lossy(&tar_out.stderr).trim()
            ));
        }

        let extracted_dir = tmp_dir.join(format!("omaview-{arch}-linux"));
        let new_bin = extracted_dir.join("omaview");
        if !new_bin.is_file() {
            return Err("Release archive did not contain omaview binary".into());
        }

        on_progress("Installing update…");
        let (target, replaced_current) = resolve_install_target();
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Cannot create install dir: {e}"))?;
        }
        // `install` unlinks/replaces cleanly without ETXTBSY on Linux.
        let inst = Command::new("install")
            .args(["-m", "755"])
            .arg(&new_bin)
            .arg(&target)
            .output()
            .map_err(|e| format!("Failed to run install: {e}"))?;
        if !inst.status.success() {
            return Err(format!(
                "Failed to install binary to {}: {}",
                target.display(),
                String::from_utf8_lossy(&inst.stderr).trim()
            ));
        }

        // Refresh desktop entry and icons under ~/.local/share when present.
        if let Ok(home) = std::env::var("HOME") {
            let home_p = PathBuf::from(home);
            let app_dir = home_p.join(".local/share/applications");
            let icon_dir = home_p.join(".local/share/icons/hicolor/scalable/apps");
            let desktop = extracted_dir.join("omaview.desktop");
            if desktop.is_file() && fs::create_dir_all(&app_dir).is_ok() {
                let _ = fs::copy(&desktop, app_dir.join("omaview.desktop"));
                let _ = Command::new("update-desktop-database")
                    .arg(&app_dir)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let svg = extracted_dir.join("icons/omaview.svg");
            let png = extracted_dir.join("icons/omaview.png");
            if fs::create_dir_all(&icon_dir).is_ok() {
                if svg.is_file() {
                    let _ = fs::copy(&svg, icon_dir.join("omaview.svg"));
                }
                if png.is_file() {
                    let _ = fs::copy(&png, icon_dir.join("omaview.png"));
                }
            }
        }

        Ok((target, replaced_current))
    })();

    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

/// Opens the glassmorphic Update dialog for either a known release or a live check.
pub fn show_update_dialog(parent: &impl IsA<Window>, known_release: Option<ReleaseInfo>) {
    let dialog = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Omaview Updates")
        .default_width(480)
        .default_height(380)
        .build();
    dialog.add_css_class("update-dialog");

    let vbox = Box::new(Orientation::Vertical, 12);
    vbox.set_margin_top(20);
    vbox.set_margin_bottom(20);
    vbox.set_margin_start(22);
    vbox.set_margin_end(22);

    let title = Label::new(None);
    title.set_markup("<span weight='bold' size='large'>Software Update</span>");
    title.set_halign(gtk4::Align::Start);
    vbox.append(&title);

    let subtitle = Label::new(Some(&format!("Current version: v{CURRENT_VERSION}")));
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.add_css_class("update-subtitle");
    vbox.append(&subtitle);

    let status_lbl = Label::new(Some("Checking GitHub Releases…"));
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    vbox.append(&status_lbl);

    let notes_view = TextView::new();
    notes_view.set_editable(false);
    notes_view.set_cursor_visible(false);
    notes_view.set_cursor_from_name(Some("default"));
    notes_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    notes_view.set_left_margin(12);
    notes_view.set_right_margin(12);
    notes_view.set_top_margin(10);
    notes_view.set_bottom_margin(10);
    notes_view.add_css_class("update-notes-view");

    let scrolled = ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_min_content_height(150);
    scrolled.add_css_class("update-notes-scroll");
    scrolled.set_child(Some(&notes_view));
    vbox.append(&scrolled);

    let esc_ctrl = gtk4::EventControllerKey::new();
    let d_esc = dialog.downgrade();
    esc_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gtk4::gdk::Key::Escape {
            if let Some(d) = d_esc.upgrade() {
                d.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(esc_ctrl);

    let btn_row = Box::new(Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);

    let btn_release_page = Button::with_label("Release Notes");
    btn_release_page.set_sensitive(false);

    let btn_close = Button::with_label("Close");
    let d_close = dialog.downgrade();
    btn_close.connect_clicked(move |_| {
        if let Some(d) = d_close.upgrade() {
            d.close();
        }
    });

    let btn_action = Button::with_label("Update Now");
    btn_action.add_css_class("suggested-action");
    btn_action.set_sensitive(false);

    btn_row.append(&btn_release_page);
    btn_row.append(&btn_close);
    btn_row.append(&btn_action);
    vbox.append(&btn_row);

    dialog.set_child(Some(&vbox));

    let active_release: Rc<RefCell<Option<ReleaseInfo>>> = Rc::new(RefCell::new(None));
    let installed_exe: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));

    let apply_release = {
        let subtitle = subtitle.clone();
        let status_lbl = status_lbl.clone();
        let notes_view = notes_view.clone();
        let btn_action = btn_action.clone();
        let btn_release_page = btn_release_page.clone();
        let active_release = active_release.clone();
        Rc::new(move |info: ReleaseInfo| {
            subtitle.set_text(&format!(
                "v{CURRENT_VERSION}  →  {}  ({})",
                info.tag, info.published_at
            ));
            status_lbl.set_text(&format!(
                "Update {} is ready to download and verify via SHA-256.",
                info.tag
            ));
            let text = if info.notes.trim().is_empty() {
                "See GitHub release page for changelog details.".to_string()
            } else {
                info.notes.clone()
            };
            notes_view.buffer().set_text(&text);
            btn_action.set_sensitive(true);
            btn_release_page.set_sensitive(true);
            *active_release.borrow_mut() = Some(info);
        })
    };

    let rel_for_page = active_release.clone();
    btn_release_page.connect_clicked(move |_| {
        if let Some(ref info) = *rel_for_page.borrow() {
            let _ = Command::new("xdg-open").arg(&info.html_url).spawn();
        }
    });

    let rel_for_install = active_release.clone();
    let exe_for_restart = installed_exe.clone();
    let status_for_install = status_lbl.clone();
    let btn_for_install = btn_action.clone();
    let btn_close_lock = btn_close.clone();
    let parent_weak = parent.downgrade();
    let dialog_weak = dialog.downgrade();
    btn_action.connect_clicked(move |_| {
        if let Some(exe) = exe_for_restart.borrow().clone() {
            let _ = Command::new(exe).spawn();
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
            if let Some(p) = parent_weak.upgrade() {
                p.close();
            }
            return;
        }

        let Some(info) = rel_for_install.borrow().clone() else {
            return;
        };
        btn_for_install.set_sensitive(false);
        btn_close_lock.set_sensitive(false);
        status_for_install.set_text("Preparing update…");

        let (tx, rx) = std::sync::mpsc::channel::<Result<(PathBuf, bool), String>>();
        let (ptx, prx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let res = download_and_install(&info, |msg| {
                let _ = ptx.send(msg.to_string());
            });
            let _ = tx.send(res);
        });

        let st_lbl = status_for_install.clone();
        let b_act = btn_for_install.clone();
        let b_cls = btn_close_lock.clone();
        let exe_cell = exe_for_restart.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            while let Ok(msg) = prx.try_recv() {
                st_lbl.set_text(&msg);
            }
            match rx.try_recv() {
                Ok(Ok((path, replaced_current))) => {
                    b_cls.set_sensitive(true);
                    if replaced_current {
                        st_lbl.set_text(&format!(
                            "Updated {}! Click Restart to launch the new version.",
                            path.display()
                        ));
                    } else {
                        st_lbl.set_text(&format!(
                            "Installed to {} (system binary was read-only). Click Restart to launch it.",
                            path.display()
                        ));
                    }
                    b_act.set_label("Restart Omaview");
                    b_act.set_sensitive(true);
                    *exe_cell.borrow_mut() = Some(path);
                    glib::ControlFlow::Break
                }
                Ok(Err(e)) => {
                    b_cls.set_sensitive(true);
                    b_act.set_sensitive(true);
                    st_lbl.set_text(&e);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => {
                    b_cls.set_sensitive(true);
                    b_act.set_sensitive(true);
                    st_lbl.set_text("Update worker stopped unexpectedly.");
                    glib::ControlFlow::Break
                }
            }
        });
    });

    if let Some(info) = known_release {
        apply_release(info);
    } else {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(check_for_updates());
        });
        let apply = apply_release.clone();
        let st_lbl = status_lbl.clone();
        let notes = notes_view.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
            Ok(Ok(UpdateCheckResult::UpdateAvailable(info))) => {
                apply(info);
                glib::ControlFlow::Break
            }
            Ok(Ok(UpdateCheckResult::UpToDate(tag))) => {
                st_lbl.set_text(&format!("You are up to date (latest: {tag})."));
                notes
                    .buffer()
                    .set_text("No newer release was found on GitHub.");
                glib::ControlFlow::Break
            }
            Ok(Err(e)) => {
                st_lbl.set_text(&e);
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(_) => glib::ControlFlow::Break,
        });
    }

    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert_eq!(parse_semver("v1.2.0"), Some((1, 2, 0)));
        assert_eq!(parse_semver("1.10.3-beta1"), Some((1, 10, 3)));
        assert!(is_newer_version("1.1.0", "v1.2.0"));
        assert!(is_newer_version("1.1.0", "v1.1.1"));
        assert!(is_newer_version("1.9.9", "v2.0.0"));
        assert!(!is_newer_version("1.2.0", "v1.2.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.0"));
    }

    #[test]
    fn parse_github_release_json_and_assets() {
        let sample = r####"{
  "tag_name": "v1.3.0",
  "html_url": "https://github.com/HaroldFinch02/Omaview/releases/tag/v1.3.0",
  "published_at": "2026-12-20T10:00:00Z",
  "body": "### Highlights\n- Faster JPEG decoding\n- Mentions \"assets\": [fake] in prose\n- \"Quotes\" & \\slashes\\",
  "assets": [
    {
      "name": "omaview-aarch64-linux.tar.gz",
      "browser_download_url": "https://example.com/aarch64.tar.gz"
    },
    {
      "name": "omaview-x86_64-linux.tar.gz",
      "browser_download_url": "https://example.com/x86_64.tar.gz"
    },
    {
      "name": "omaview-x86_64-linux.tar.gz.sha256",
      "browser_download_url": "https://example.com/x86_64.tar.gz.sha256"
    }
  ]
}"####;
        let info = parse_latest_release_json(sample, "x86_64").unwrap();
        assert_eq!(info.tag, "v1.3.0");
        assert_eq!(info.version, "1.3.0");
        assert_eq!(info.published_at, "2026-12-20");
        assert_eq!(info.tarball_url, "https://example.com/x86_64.tar.gz");
        assert_eq!(
            info.sha256_url.as_deref(),
            Some("https://example.com/x86_64.tar.gz.sha256")
        );
        assert!(info.notes.contains("Faster JPEG decoding"));
        assert!(info.notes.contains("\"Quotes\" & \\slashes\\"));
    }

    #[test]
    fn sha256_verifier_accepts_match_and_rejects_mismatch() {
        let dir = std::env::temp_dir().join(format!("omaview-sha-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("payload.bin");
        fs::write(&file, b"hello omaview").unwrap();
        let out = Command::new("sha256sum").arg(&file).output().unwrap();
        let valid = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(verify_sha256(&file, &valid).is_ok());
        assert!(
            verify_sha256(
                &file,
                "0000000000000000000000000000000000000000000000000000000000000000  payload.bin"
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
