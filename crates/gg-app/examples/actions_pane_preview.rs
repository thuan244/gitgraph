//! Draw the Actions tab from a made-up run, so the view can be checked without
//! a GitHub account or a workflow that happens to be running.
//!
//! Run: `cargo run --release -p gg-app --example actions_pane_preview`

use adw::prelude::*;
use gg_core::ci::{Session, parse_snapshot};
use gg_app::ui::ActionsPane;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

const US: char = '\u{1f}';

fn row(fields: &[&str]) -> String {
    fields.join(&US.to_string())
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("dev.nwgg.ActionsPreview")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        let p = gtk::CssProvider::new();
        p.load_from_string(include_str!("../src/style.css"));
        if let Some(d) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &d,
                &p,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk::IconTheme::for_display(&d)
                .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
        }
    });

    app.connect_activate(|app| {
        let text = [
            row(&["RUN", "42", "in_progress", "", "Deploy", "fix(deploy): env_get không được fail", "77", "https://github.com/o/r/actions/runs/42"]),
            row(&["JOB", "101", "completed", "success", "build", "2026-08-22T10:00:00Z", "2026-08-22T10:01:18Z"]),
            row(&["STEP", "1", "completed", "success", "Set up job"]),
            row(&["STEP", "2", "completed", "success", "Checkout"]),
            row(&["STEP", "3", "completed", "success", "docker build"]),
            row(&["JOB", "102", "completed", "failure", "test", "2026-08-22T10:01:20Z", "2026-08-22T10:03:02Z"]),
            row(&["STEP", "1", "completed", "success", "Set up job"]),
            row(&["STEP", "2", "completed", "failure", "pytest"]),
            row(&["JOB", "103", "in_progress", "", "deploy prod", "2026-08-22T10:03:05Z", ""]),
            row(&["STEP", "1", "completed", "success", "Set up job"]),
            row(&["STEP", "2", "in_progress", "", "kubectl apply"]),
            row(&["STEP", "3", "queued", "", "smoke test"]),
        ]
        .join("\n");

        let snapshot = parse_snapshot(&text).expect("preview snapshot parses");
        let mut session = Session::new(snapshot.run.clone());
        session.apply(snapshot);
        session.store_log(
            102,
            "2026-08-22T10:02:58Z ==> pytest\n\
             2026-08-22T10:03:00Z FAILED tests/test_deploy.py::test_env_get\n\
             2026-08-22T10:03:01Z   AssertionError: env_get('DB_URL') returned None\n\
             2026-08-22T10:03:02Z ##[error]Process completed with exit code 1.\n"
                .to_string(),
        );

        let shared = Rc::new(RefCell::new(Some(session)));
        let pane = ActionsPane::new(
            Rc::clone(&shared),
            Rc::new(|| {}),
            Rc::new(|| {}),
            Rc::new(|_| {}),
            Rc::new(|_| {}),
        );
        pane.set_status("Deploy #77 — following");
        pane.set_subtitle("fix(deploy): env_get không được fail");
        pane.refresh();

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(1000)
            .default_height(460)
            .build();
        // The window normally puts this row beside the tab switcher.
        pane.bar.set_visible(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.append(&gtk::Label::new(Some("Commit   Actions")));
        row.append(&pane.bar);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&row);
        body.append(&pane.root);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&body));
        window.set_content(Some(&toolbar));
        window.present();

        let w = window.clone();
        let app = app.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || {
            let p = gtk::WidgetPaintable::new(Some(&w));
            let s = gtk::Snapshot::new();
            p.snapshot(&s, w.width() as f64, w.height() as f64);
            if let (Some(node), Some(r)) = (s.to_node(), w.native().and_then(|n| n.renderer())) {
                let out = std::env::var("OUT").unwrap_or_else(|_| "actions.png".into());
                let _ = r.render_texture(&node, None).save_to_png(&out);
                println!("wrote {out}");
            }
            app.quit();
        });
    });

    app.run_with_args::<&str>(&[])
}
