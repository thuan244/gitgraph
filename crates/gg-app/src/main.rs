//! nw-git-graph: a native commit-graph browser.

use adw::prelude::*;
use gg_app::{config, theme, window};
use gtk::{gdk, gio, glib};

const APP_ID: &str = "dev.nwgg.GitGraph";
const STYLE: &str = include_str!("style.css");

#[cfg(feature = "memprobe")]
#[global_allocator]
static ALLOC: gg_app::memprobe::Counting = gg_app::memprobe::Counting;

fn main() -> glib::ExitCode {
    choose_renderer();
    let requested = std::env::args().nth(1);

    // NON_UNIQUE because two repositories side by side is a normal thing to
    // want. Without it GApplication treats a second launch as "activate the
    // window that already exists" and the new process exits without showing
    // anything.
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        // Applied before the first window is built so it never flashes the
        // wrong theme.
        theme::apply(&theme::saved());

        // An installed copy finds its icons under /usr/share/icons/hicolor.
        // Running straight out of the build tree does not, so the source tree is
        // offered as a search path when it happens to be there.
        if let Some(display) = gdk::Display::default() {
            let dev_icons = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons");
            if std::path::Path::new(dev_icons).is_dir() {
                gtk::IconTheme::for_display(&display).add_search_path(dev_icons);
            }
        }

        let provider = gtk::CssProvider::new();
        provider.load_from_string(STYLE);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });

    app.connect_activate(move |app| {
        let window = window::Window::new(app);
        window.window.present();
        // Argument, then the working directory if it happens to be a checkout,
        // then whatever was open last time.
        let start = requested
            .clone()
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::current_dir().ok().filter(|d| gg_core::Repo::discover(d).is_ok()))
            .or_else(|| config::recent_repositories().first().map(std::path::PathBuf::from));
        if let Some(path) = start
            && gg_core::Repo::discover(&path).is_ok()
        {
            window.open(path);
        }
        if let Ok(shot) = std::env::var("NWGG_SCREENSHOT") {
            window.capture_to(shot.into());
        }
        #[cfg(feature = "memprobe")]
        if let Ok(what) = std::env::var("NWGG_CI_DEMO") {
            let window = window.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
                window.ci_demo(&what);
            });
        }
        #[cfg(feature = "memprobe")]
        if let Ok(n) = std::env::var("NWGG_SOAK") {
            let (mode, count) = n.split_once(':').unwrap_or(("rows", &n));
            window.soak(mode.to_string(), count.parse().unwrap_or(200));
        }
    });

    app.run_with_args::<&str>(&[])
}

/// Pick the GSK renderer before GTK starts.
///
/// GTK defaults to Vulkan, which pulls in Mesa and a 24 MB copy of LLVM for a
/// window made of text and thin lines. Measured on this interface, cairo uses
/// about 50 MB less resident memory *and* renders a frame in 3.0 ms against
/// 3.9 ms — a GPU path costs more in upload and synchronisation than it saves
/// on geometry this simple.
///
/// `GSK_RENDERER` in the environment always wins, and `renderer=` in the
/// settings file overrides the choice for people on huge or high-DPI displays,
/// where the GPU path scales better.
fn choose_renderer() {
    if std::env::var_os("GSK_RENDERER").is_some() {
        return;
    }
    let choice = config::get("renderer").unwrap_or_else(|| "cairo".to_string());
    if choice.is_empty() || choice == "default" {
        return;
    }
    // Sound here: this runs at the top of main, before any thread exists.
    unsafe { std::env::set_var("GSK_RENDERER", &choice) };
}
