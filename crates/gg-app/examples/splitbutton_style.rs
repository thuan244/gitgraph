//! Why does AdwSplitButton render flat next to a GtkButton?
//! Run with STYLE=1 to also load the application stylesheet.

use adw::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("dev.nwgg.SplitStyle")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| {
        if std::env::var("STYLE").is_ok() {
            let p = gtk::CssProvider::new();
            p.load_from_string(include_str!("../src/style.css"));
            if let Some(d) = gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &d,
                    &p,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
        }
    });
    app.connect_activate(|app| {
        let header = adw::HeaderBar::new();
        let plain = gtk::Button::with_label("Button");
        let split = adw::SplitButton::builder().label("SplitButton").build();
        let plain2 = gtk::Button::with_label("Tool");
        plain2.add_css_class("tool-button");
        let split2 = adw::SplitButton::builder().label("SplitTool").build();
        split2.add_css_class("tool-button");
        header.pack_start(&plain);
        header.pack_start(&split);
        header.pack_start(&plain2);
        header.pack_start(&split2);
        let w = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(700)
            .default_height(120)
            .build();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
        b.append(&header);
        w.set_content(Some(&b));
        w.present();
        // What CSS nodes does AdwSplitButton actually have?
        fn walk(w: &gtk::Widget, depth: usize) {
            println!(
                "{:indent$}{} .{:?}",
                "",
                w.css_name(),
                w.css_classes().iter().map(|c| c.to_string()).collect::<Vec<_>>(),
                indent = depth * 2
            );
            let mut child = w.first_child();
            while let Some(c) = child {
                walk(&c, depth + 1);
                child = c.next_sibling();
            }
        }
        {
            let linked = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            linked.add_css_class("linked");
            let b = gtk::Button::with_label("Plain");
            let sb = adw::SplitButton::builder().label("Split").build();
            linked.append(&b);
            linked.append(&sb);
            header.pack_end(&linked);
            walk(&linked.clone().upcast(), 0);
        }

        let w2 = w.clone();
        let app = app.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
            let p = gtk::WidgetPaintable::new(Some(&w2));
            let s = gtk::Snapshot::new();
            p.snapshot(&s, w2.width() as f64, w2.height() as f64);
            if let (Some(n), Some(r)) = (s.to_node(), w2.native().and_then(|n| n.renderer())) {
                let out = std::env::var("OUT").unwrap_or_else(|_| "split.png".into());
                let _ = r.render_texture(&n, None).save_to_png(&out);
                println!("wrote {out}");
            }
            app.quit();
        });
    });
    app.run_with_args::<&str>(&[])
}
