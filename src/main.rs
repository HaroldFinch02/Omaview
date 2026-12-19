mod albums;
mod app;
mod bng_loader;
mod crop_bar;
mod dds_bar;
mod dds_loader;
mod external_editor;
mod filmstrip;
mod heif_loader;
mod home;
mod image_loader;
mod image_ops;
mod media_bar;
mod media_loader;
mod metadata;
mod raw_loader;
mod shortcuts;
mod theme;
mod toolbar;
mod turbojpeg_loader;
mod updater;
mod util;
mod viewport;
mod window;

use app::OmaviewApp;

fn main() -> glib::ExitCode {
    glib::set_prgname(Some("omaview"));
    glib::set_application_name("Omaview");
    let _ = gtk4::init();
    let app = OmaviewApp::new();
    app.run()
}
