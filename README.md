# Omaview

<div align="center">
  <img src="data/icons/hicolor/scalable/apps/omaview.svg" alt="Omaview Logo" width="128" height="128" />
  <h3>Dead-simple, instant, theme-aware image viewer for Omarchy Linux under Hyprland</h3>
  <p>
    <a href="https://github.com/HaroldFinch02/Omaview/releases/tag/v1.2.0"><img src="https://img.shields.io/github/v/release/HaroldFinch02/Omaview?color=7aa2f7&label=Release" alt="Latest Release" /></a>
    <img src="https://img.shields.io/badge/architecture-x86__64%20%7C%20aarch64-bb9af7" alt="Supported Architectures" />
    <img src="https://img.shields.io/badge/license-MIT-7dcfff" alt="License" />
  </p>
</div>

---

## 📦 Downloads & Installation

Latest release: **[v1.2.0](https://github.com/HaroldFinch02/Omaview/releases/tag/v1.2.0)**.

### Option 1: One-Line Universal Installer (Recommended)
Automatically detects your architecture (x86_64 or ARM64), downloads the latest binary, and sets up desktop integration:
```bash
curl -fsSL https://raw.githubusercontent.com/HaroldFinch02/Omaview/main/install.sh | bash
```

### Option 2: Pre-compiled Binaries (GitHub Releases)
Download standalone archives containing the binary, `.desktop` launcher, and icons:

| Architecture | Platform | Download Link | Checksum |
| :--- | :--- | :--- | :--- |
| **x86_64** (Intel / AMD) | Linux | [omaview-x86_64-linux.tar.gz](https://github.com/HaroldFinch02/Omaview/releases/download/v1.2.0/omaview-x86_64-linux.tar.gz) | [SHA256](https://github.com/HaroldFinch02/Omaview/releases/download/v1.2.0/omaview-x86_64-linux.tar.gz.sha256) |
| **aarch64** (ARM64 / Pi / Asahi) | Linux | [omaview-aarch64-linux.tar.gz](https://github.com/HaroldFinch02/Omaview/releases/download/v1.2.0/omaview-aarch64-linux.tar.gz) | [SHA256](https://github.com/HaroldFinch02/Omaview/releases/download/v1.2.0/omaview-aarch64-linux.tar.gz.sha256) |

*To install manually from a downloaded archive:*
```bash
tar -xzf omaview-*-linux.tar.gz
cd omaview-*-linux
./install.sh
```

### Option 3: Omarchy / Arch Linux (AUR & PKGBUILD)
```bash
# Build & install local PKGBUILD:
makepkg -si

# Or install via yay:
yay -S omaview
```

---

<p align="center">
  <img src="assets/omaview_sample1.png" alt="Omaview Image Viewer" width="100%" />
</p>

<p align="center">
  <img src="assets/omaview_sample2.png" alt="Omaview Home and Albums Screen" width="100%" />
</p>

---

## ✦ Philosophy & Identity

Omaview is designed from first principles for **Omarchy Linux** and the **Hyprland** wayland compositor:
- **Zero Bloat**: Pure Rust 2024 edition on top of GTK4 + Libadwaita. No external heavy frameworks, no electron, no background daemons, no database engines.
- **Instantaneous**: Starts in `< 150 ms`, with asynchronous background decoding, neighbor prefetching, and multi-resolution thumbnail generation.
- **Hyprland Native**: Glass translucency, subtle borders, floating pill chrome, and native Wayland fractional scaling.
- **Theme Aware**: Listens to Omarchy's theme engine (`~/.local/state/omarchy/current/theme/colors.toml`) and live-recolors immediately via hot-reload without restarting the application.
- **Safe & Non-Destructive**: Core editing (crop, rotate, flip, adjustments) runs entirely in-process. File deletion delegates strictly to `gio::File::trash`—never permanent unrecoverable deletion by default.

---

## ✦ Features & Layout

1. **Broad Image, HDR, Texture, RAW, Animation & Video Format Support**
   - **Standard & Modern Image Formats**: PNG, JPEG, WebP, GIF, BMP, TIFF, ICO, QOI, TGA, Farbfeld (`.ff`), PNM/PBM/PGM/PPM/PAM, JPEG XL (`.jxl`), JPEG 2000 (`.jp2`/`.j2k`/`.j2c`/`.jpx`), **BNG** (`.bng`, pure-Rust v1 decoder & atomic encoder), HEIC/HEIF/HIF, and AVIF.
   - **High-Precision HDR & Float Formats**: OpenEXR (`.exr`), Radiance HDR (`.hdr`/`.rgbe`), and Portable FloatMap (`.pfm`) with preserved `f32` linear pixel buffers, linear-EV exposure adjustments, and accurate linear→sRGB rendering.
   - **Pro & Game-Dev Formats**: Adobe Photoshop (`.psd`/`.psb`) and DirectDraw Surface (`.dds`, DX9/DX10) with an interactive **DDS Inspector** pill for array layers, cube map faces (4×3 cube-net), and mipmap levels.
   - **Legacy Rasters (via FFmpeg / ImageMagick)**: `.pcx`, `.sgi`/`.rgb`/`.rgba`, `.dpx`, `.fits`, `.xbm`, `.xpm`, `.xwd`, `.wbmp`, `.ras`/`.sun`, `.vbn`, `.iff`/`.ilbm`.
   - **Camera RAW Support**: Sony (`.arw`, `.srf`, `.sr2`), Canon (`.cr2`, `.cr3`, `.crw`), Nikon (`.nef`, `.nrw`), Fujifilm (`.raf`), Panasonic (`.rw2`), Olympus (`.orf`), Adobe / Leica (`.dng`), Pentax (`.pef`), Hasselblad (`.3fr`), Phase One (`.iiq`), Kodak (`.dcr`, `.kdc`), Minolta (`.mrw`), Samsung (`.srw`), Sigma (`.x3f`).
   - **Intelligent Companion Pairing**: Automatically detects and pairs `RAW + JPG` or `RAW + HEIF` twins to prevent duplicate thumbnails while maintaining access to full camera data.
   - **Animated Images & Video Playback**: Play, pause, scrub, step frame-by-frame (`Shift+←`/`Shift+→`), adjust speed (`0.25×`–`2×`), loop, toggle audio (videos via `ffplay`), export the current frame, and trim/export video ranges (`[` / `]` via `ffmpeg`) for GIF, APNG, animated WebP/JXL/HEICS/AVIFS, MP4, MKV, MOV, WebM, AVI, M4V, OGV, etc.

2. **Home Screen & Album Management**
   - Launches directly into the **Home Screen** when opened from application launchers (no file arguments passed).
   - **Add Folder as Album**: Centered floating pill button (`[ 📁 Add Folder as Album ]`) allows adding any folder from your filesystem as an album.
   - **Default Pictures Album**: Defaults to Omarchy's `~/Pictures` folder automatically.
   - **Horizontal Album Strips**: Each album is displayed as a horizontal shelf with folder name, photo count, path hint, quick-open button (`▶`), and remove button (`✕`).
   - **Large Thumbnails**: Beautiful cards with rounded corners (`10px`), aspect-fill crop, filename label, and subtle hover accent glow.
   - **Instant Viewer Launch**: Clicking any thumbnail opens the full image viewer centered on that photo with the album's photos loaded in the right rail.

3. **Top-Left Home Navigation**
   - Floating pill button (`[ ⌂ ]`) at top-left next to the metadata pill in the image viewer.
   - Instantly returns to the Home Screen (<kbd>Home</kbd> or <kbd>Esc</kbd>).

4. **Expansive Viewport (~85–90% width)**
   - Centered image rendering with smooth bilinear anti-aliasing and rounded corners (`12px`).
   - Hardware-accelerated drawing via Cairo.
   - Smooth pan & zoom centered at mouse cursor or window center.
   - Interactive Crop mode with Rule-of-Thirds grid guidelines and 8 draggable bounding box handles.
   - Drag-and-drop file ingestion directly onto the viewport.

5. **Center-Pinned Filmstrip Rail**
   - Vertical thumbnail rail along the right edge.
   - Exact mathematical center-pinning algorithm keeping the active image centered:
     $$\text{offset}_y = \frac{H}{2} - \left(i \cdot h + \frac{h}{2}\right)$$
   - Soft alpha fade towards top and bottom edges.
   - Glowing accent ring (`--accent`) around the active thumbnail.
   - Vertical active indicator pill on the left edge and numeric index indicator below the thumbnail.
   - Smooth click-to-jump and mouse wheel navigation.

6. **Floating Bottom Pill Toolbar**
   - Rounded capsule floating at the bottom center matching the Omarchy design system:
     `[ Previous ] [ Filmstrip ] [ Zoom In ] (•) [ Zoom Out ] [ Crop ] [ Rotate ] [ Adjustments ] [ Info ] [ Trash ]`
   - Active highlight indicators for toggled states.
   - Real-time adjustments drawer with **Live Levels Histogram**:
     - **Exposure** (linear EV stops on HDR/EXR/PFM images, `-100..+100` on SDR)
     - **Levels**: Black Point, Midtones, White Point
     - **Contrast**, **Saturation**, **Warmth / Temperature**, **Hue** (`-180°..+180°`), **Gamma**
     - View toggles: **Pixel Grid** (`8×–24×` zoom), **Auto-Hide Pointer**
   - **Color Picker (Eyedropper)**: Hold <kbd>Alt</kbd> (or toggle <kbd>Shift</kbd>+<kbd>C</kbd>) for a 7×7 magnified loupe showing Loaded vs Edited swatches and HEX, RGB, Float (HDR `> 1.0`), Linear RGB, HSV, and CSS `rgb()`/`hsl()` values. Click to copy, right-click to switch source, scroll to cycle format.
   - **Zoom-Adaptive Rendering**: Crisp area-averaged mip downscaling below `0.5×`, bilinear at normal zoom, nearest-neighbor from `2×` upward, and fading pixel grid from `8×` to `24×`.
   - **Right-Click Context Menu**: Copy Image, Copy File Path, Copy Filename, Reveal in File Manager, Rename, Set as Wallpaper, Export Frame (media), Save Copy, and Move to Trash.

7. **Floating Top Metadata Pill**
   - Sleek auto-hiding capsule at the top-left showing:
     `filename | width × height | zoom% | index/total`
   - Auto-hides along with chrome during idle mouse inactivity.

8. **Floating Navigation Chevrons**
   - Semi-transparent left (`<`) and right (`>`) navigation chevrons vertically centered on the viewport edges for effortless one-click paging.

9. **Zen Mode**
   - Press <kbd>Tab</kbd> or <kbd>z</kbd> to vanish all chrome, toolbars, pills, and filmstrip for complete edge-to-edge immersion.

---

## ✦ Keyboard & Mouse Controls

### Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| <kbd>j</kbd> / <kbd>→</kbd> | Next image / video |
| <kbd>k</kbd> / <kbd>←</kbd> / <kbd>Backspace</kbd> | Previous image / video |
| <kbd>Space</kbd> | Play / Pause (animated media & video), Next (still image) |
| <kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>Shift</kbd>+<kbd>→</kbd> | Step frame backward / forward |
| <kbd>[</kbd> / <kbd>]</kbd> | Set video trim start / end |
| <kbd>+</kbd> / <kbd>=</kbd> / <kbd>Ctrl</kbd>+<kbd>↑</kbd> | Zoom in |
| <kbd>-</kbd> / <kbd>_</kbd> / <kbd>Ctrl</kbd>+<kbd>↓</kbd> | Zoom out |
| <kbd>1</kbd> / <kbd>2</kbd> / <kbd>3</kbd> | Fit / Fill / 1:1 (or crop ratios during crop mode) |
| <kbd>0</kbd> | Actual size (100%) |
| <kbd>f</kbd> | Fit to window |
| Hold <kbd>Alt</kbd> / <kbd>Shift</kbd>+<kbd>C</kbd> | Color picker loupe (click: copy, right-click: source, scroll: format) |
| <kbd>p</kbd> | Toggle pixel grid (8×–24× zoom) |
| <kbd>r</kbd> | Rotate 90° Clockwise |
| <kbd>R</kbd> (<kbd>Shift</kbd>+<kbd>r</kbd>) | Rotate 90° Counter-Clockwise |
| <kbd>h</kbd> | Flip horizontal |
| <kbd>v</kbd> | Flip vertical |
| <kbd>c</kbd> | Toggle interactive crop mode |
| <kbd>Enter</kbd> | Apply crop |
| <kbd>a</kbd> / <kbd>e</kbd> | Toggle adjustments drawer & live Levels histogram |
| <kbd>i</kbd> | Toggle detailed EXIF / HDR / DDS / Media metadata popover |
| <kbd>d</kbd> / <kbd>Delete</kbd> | Move image to Trash (via `gio::File::trash`) |
| <kbd>g</kbd> | Toggle filmstrip visibility |
| <kbd>s</kbd> | Save changes (defaults to Save Copy; Overwrite optional) |
| <kbd>u</kbd> | Check for updates (GitHub Releases with SHA-256 verification) |
| <kbd>Tab</kbd> / <kbd>z</kbd> | Toggle Zen mode (edge-to-edge view) |
| <kbd>F11</kbd> | Toggle fullscreen |
| <kbd>Esc</kbd> | Cancel crop / Close popup / Quit |
| <kbd>q</kbd> | Quit application |
| <kbd>?</kbd> / <kbd>F1</kbd> | Open Keyboard Shortcuts dialog |

### Mouse & Gesture Controls

- **Scroll Wheel**: Zoom in / out centered at cursor position.
- **Left Click + Drag**: Pan image when zoomed in past fit size.
- **Double Click**: Toggle between Fit to Window and 100% Actual Size.
- **Middle Click**: Reset zoom to Fit to Window.
- **Drag and Drop**: Drag an image file or directory into the window to open it immediately.

---

## ✦ Hyprland Integration

Add the following rules to your `~/.config/hypr/hyprland.conf`:

```ini
# Blur and translucency for Omaview floating chrome
windowrulev2 = blur, class:^(org.omarchy.omaview|omaview)$
windowrulev2 = opacity 0.96 0.90, class:^(org.omarchy.omaview|omaview)$

# Optional: Open floating by default with standard dimensions
windowrulev2 = float, class:^(org.omarchy.omaview|omaview)$
windowrulev2 = size 1120 760, class:^(org.omarchy.omaview|omaview)$
windowrulev2 = center, class:^(org.omarchy.omaview|omaview)$
```

---

## ✦ Live Theme Recoloring

Omaview monitors `~/.local/state/omarchy/current/theme/colors.toml` using `notify` (inotify on Linux).
When Omarchy switches colors or modes (e.g. Catppuccin, Tokyo Night, Gruvbox, Nord):
- CSS variables (`--accent`, `--bg-base`, `--fg-primary`, etc.) are updated live.
- Viewport backgrounds, pill borders, selection rings, and Cairo gradient fades redraw automatically with zero frame drops and without restarting the app.

---

## ✦ Building from Source

### Prerequisites

- Rust 1.88+ (Rust 2024 edition)
- GTK4 (`gtk4 >= 4.14`)
- Libadwaita (`libadwaita >= 1.5`)
- pkg-config

On Arch Linux / Omarchy:
```bash
sudo pacman -S --needed gtk4 libadwaita cargo pkgconf
```

### Build & Run

```bash
# Build release binary
cargo build --release --locked

# Run with test image or folder
./target/release/omaview path/to/image.jpg
```

---

## ✦ Cross-Compilation Notes

Omaview is pure Rust except for GTK4 / Libadwaita C bindings.

### Cross-compiling for `aarch64` (e.g. Raspberry Pi 5, Asahi Linux, Pinebook Pro)

1. Install cross-toolchain and target libraries:
   ```bash
   sudo pacman -S aarch64-linux-gnu-gcc
   rustup target add aarch64-unknown-linux-gnu
   ```
2. Export PKG_CONFIG sysroot pointing to aarch64 libraries:
   ```bash
   export PKG_CONFIG_SYSROOT_DIR="/usr/aarch64-linux-gnu"
   export PKG_CONFIG_PATH="/usr/aarch64-linux-gnu/lib/pkgconfig"
   cargo build --target aarch64-unknown-linux-gnu --release
   ```
   Or use `cross`:
   ```bash
   cross build --target aarch64-unknown-linux-gnu --release
   ```

### Cross-compiling for `riscv64` (e.g. VisionFive 2, Star64, Lichee Pi 4A)

1. Add target:
   ```bash
   rustup target add riscv64gc-unknown-linux-gnu
   ```
2. Build with native sysroot or containerized build with `cross`:
   ```bash
   cross build --target riscv64gc-unknown-linux-gnu --release
   ```

---

## ✦ Packaging (Arch Linux / Omarchy)

A clean `PKGBUILD` is provided in the root directory:

```bash
makepkg -si
```

This installs:
- `/usr/bin/omaview`
- `/usr/share/applications/omaview.desktop`
- `/usr/share/icons/hicolor/scalable/apps/omaview.svg`

---

## ✦ License

MIT License. Crafted with care for Omarchy Linux.
