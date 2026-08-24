//! Does `items_changed` over a whole model leak, with none of our code in it?
//!
//! Run: `cargo run --release -p gg-app --example items_changed_leak -- [rows] [rounds]`

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// How many times the model has been asked for an item.
static CALLS: AtomicUsize = AtomicUsize::new(0);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Row {
        pub n: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "LeakProbeRow";
        type Type = super::Row;
    }
    impl ObjectImpl for Row {}

    #[derive(Default)]
    pub struct Model {
        pub len: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Model {
        const NAME: &'static str = "LeakProbeModel";
        type Type = super::Model;
        type Interfaces = (gio::ListModel,);
    }
    impl ObjectImpl for Model {}

    impl ListModelImpl for Model {
        fn item_type(&self) -> glib::Type {
            super::Row::static_type()
        }
        fn n_items(&self) -> u32 {
            self.len.get()
        }
        /// The pattern under suspicion: a brand new object every time.
        fn item(&self, position: u32) -> Option<glib::Object> {
            if position >= self.len.get() {
                return None;
            }
            CALLS.fetch_add(1, Relaxed);
            let obj: super::Row = glib::Object::new();
            obj.imp().n.set(position);
            Some(obj.upcast())
        }
    }
}

glib::wrapper! {
    pub struct Row(ObjectSubclass<imp::Row>);
}
glib::wrapper! {
    pub struct Model(ObjectSubclass<imp::Model>) @implements gio::ListModel;
}
impl Model {
    fn new(len: u32) -> Self {
        let m: Self = glib::Object::new();
        m.imp().len.set(len);
        m
    }
}

fn rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmRSS:"))
                .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        })
        .unwrap_or(0.0)
        / 1024.0
}

fn main() -> glib::ExitCode {
    let rows: u32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(7000);
    let rounds: u32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(100);

    let app = gtk::Application::builder()
        .application_id("dev.nwgg.LeakProbe")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(move |app| {
        // A stock model and a stock factory: nothing from nw-git-graph.
        let list = Model::new(rows);
        let selection = gtk::SingleSelection::new(Some(list.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        let factory = gtk::SignalListItemFactory::new();
        let cycle = std::env::var("CYCLE").is_ok();
        factory.connect_setup(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let label = gtk::Label::new(None);
            item.set_child(Some(&label));
            if cycle {
                // The shape used by attach_row_menu: a controller on the child
                // whose closure owns the list item that owns the child.
                let gesture = gtk::GestureClick::new();
                let held = item.clone();
                gesture.connect_pressed(move |_, _, _, _| {
                    let _ = held.position();
                });
                label.add_controller(gesture);
            }
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let label = item.child().and_downcast::<gtk::Label>().unwrap();
            let row = item.item().and_downcast::<Row>().unwrap();
            label.set_text(&format!("row {}", row.imp().n.get()));
        });
        let view = gtk::ColumnView::new(Some(selection));
        view.append_column(&gtk::ColumnViewColumn::new(Some("Text"), Some(factory)));

        let scroller = gtk::ScrolledWindow::builder().child(&view).vexpand(true).build();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(900)
            .default_height(700)
            .child(&scroller)
            .build();
        window.present();

        let round = Cell::new(0u32);
        let start = Cell::new(0.0f64);
        let app = app.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(30), move || {
            let i = round.get();
            if i == 0 {
                start.set(rss_mb());
                println!("rows={rows} baseline rss={:.1}MB", start.get());
            }
            if i >= rounds {
                let now = rss_mb();
                println!(
                    "after {rounds} items_changed: rss={now:.1}MB  \
                     growth={:.1}MB = {:.0} KB per call | item() called {} times \
                     = {} per call (rows={rows})",
                    now - start.get(),
                    (now - start.get()) * 1024.0 / rounds as f64,
                    CALLS.load(Relaxed),
                    CALLS.load(Relaxed) as u32 / rounds.max(1),
                );
                app.quit();
                return glib::ControlFlow::Break;
            }
            list.items_changed(0, rows, rows);
            round.set(i + 1);
            glib::ControlFlow::Continue
        });
    });

    app.run_with_args::<&str>(&[])
}
