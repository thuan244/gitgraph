//! Print a context menu as text.
//!
//! A menu is a popover, and a popover renders on its own surface, so the
//! screenshot hook cannot photograph one. The menu itself is only data though,
//! so it can be read out and checked.
//!
//! Run: `cargo run -p gg-app --example menu_dump -- <repo> [ref-name]`

use gg_core::history::LoadOptions;
use gg_core::{History, Repo};
use gtk::gio;
use gtk::prelude::*;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: menu_dump <repo> [ref-name]");
    let wanted = args.next();

    let repo = Repo::discover(&path).expect("open repository");
    let mut history = History::new();
    history.read_state(&repo).expect("read refs");
    history.walk(&repo, &LoadOptions::default(), 4096, |_| true).expect("walk");

    let head = history.head.as_ref().and_then(|h| h.branch_name()).unwrap_or("(detached)");
    println!("on branch: {head}\n");

    for git_ref in &history.refs {
        if let Some(wanted) = &wanted
            && git_ref.short_name != *wanted
        {
            continue;
        }
        println!("=== {} [{:?}] ===", git_ref.short_name, git_ref.kind);
        dump(&gg_app::ui::menus::for_ref(&history, git_ref).upcast(), 1);
        println!();
        if wanted.is_some() {
            return;
        }
    }
    if wanted.is_some() {
        println!("no such ref");
    }
}

fn dump(menu: &gio::MenuModel, depth: usize) {
    let pad = "  ".repeat(depth);
    for i in 0..menu.n_items() {
        let label = menu
            .item_attribute_value(i, "label", None)
            .and_then(|v| v.str().map(str::to_string))
            .unwrap_or_default();
        let target = menu
            .item_attribute_value(i, "target", None)
            .map(|v| v.print(false).to_string())
            .unwrap_or_default();

        if let Some(section) = menu.item_link(i, gio::MENU_LINK_SECTION) {
            println!("{pad}--------");
            dump(&section, depth);
        } else if let Some(sub) = menu.item_link(i, gio::MENU_LINK_SUBMENU) {
            println!("{pad}{label} >");
            dump(&sub, depth + 1);
        } else {
            println!("{pad}{label}   {target}");
        }
    }
}
