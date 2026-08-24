//! Draw the run-workflow dialog with the inputs of a real workflow file.
//!
//! Run: `cargo run --release -p gg-app --example run_workflow_preview`

use adw::prelude::*;
use gg_core::ci::{Workflow, parse_dispatch};
use gg_app::ui::RunWorkflow;
use gtk::{gio, glib};
use std::rc::Rc;

const DEPLOY_PROD: &str = include_str!("../../gg-core/tests/fixtures/deploy_prod.yml");

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("dev.nwgg.RunWorkflowPreview")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(|app| {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(900)
            .default_height(620)
            .build();
        window.set_content(Some(&adw::ToolbarView::new()));
        window.present();

        let workflows = vec![
            Workflow { id: 1, name: "CI".into(), path: "ci.yml".into(), active: true },
            Workflow {
                id: 2,
                name: "Build & Deploy PROD".into(),
                path: "deploy-prod.yml".into(),
                active: true,
            },
        ];

        let dialog = RunWorkflow::show(
            &window,
            workflows,
            "main",
            Some("a058fbe1c3d4e5f60718293a4b5c6d7e8f901234".to_string()),
            Some(("origin/main".to_string(), "77d285ca539b1a2b3c4d5e6f708192a3b4c5d6e7".to_string())),
            Rc::new(|_| {}),
            Rc::new(|id, r, inputs| println!("would run {id} on {r} with {inputs:?}")),
        );
        // Straight to the interesting one: what the real deploy workflow asks
        // for, read out of its own file.
        dialog.set_dispatch(parse_dispatch(DEPLOY_PROD));

        let w = window.clone();
        let app = app.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || {
            let subject: gtk::Widget = match w.visible_dialog() {
                Some(d) => d.upcast(),
                None => w.clone().upcast(),
            };
            let p = gtk::WidgetPaintable::new(Some(&subject));
            let s = gtk::Snapshot::new();
            p.snapshot(&s, subject.width() as f64, subject.height() as f64);
            if let (Some(n), Some(r)) = (s.to_node(), w.native().and_then(|n| n.renderer())) {
                let out = std::env::var("OUT").unwrap_or_else(|_| "run-workflow.png".into());
                let _ = r.render_texture(&n, None).save_to_png(&out);
                println!("wrote {out}");
            }
            app.quit();
        });
    });

    app.run_with_args::<&str>(&[])
}
