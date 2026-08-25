//! Which account this repository belongs to.
//!
//! One machine, two GitHub accounts. The three things that decide who you are
//! acting as — the name on the commit, the key that pushes, the account the
//! Actions tab looks through — are set together here, because setting one and
//! forgetting another is the whole failure: a commit authored by the work
//! account and pushed with the personal key.
//!
//! Everything written goes into the repository's own `.git/config`, so a commit
//! made from a terminal is the same commit as one made from this window.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gg_core::git::identity::{Effective, Identity, Origin, SshKey};
use gtk::pango;

pub type OnSave = Rc<dyn Fn(Identity)>;

/// The first entry of each picker: leave it to whatever git or gh already does.
const INHERIT: &str = "\u{2014}  leave as it is";

pub struct RepoSettings {
    name: gtk::Entry,
    email: gtk::Entry,
    key_picker: gtk::DropDown,
    keys: Vec<SshKey>,
    account_picker: gtk::DropDown,
    accounts: Vec<String>,
    /// Set while a key is being chosen, so prefilling the identity from it does
    /// not read as the user typing.
    filling: RefCell<bool>,
}

impl RepoSettings {
    pub fn show(
        parent: &impl IsA<gtk::Widget>,
        repo_name: &str,
        current: Effective,
        keys: Vec<SshKey>,
        accounts: Vec<String>,
        on_save: OnSave,
    ) -> Rc<Self> {
        let name = gtk::Entry::builder()
            .text(current.identity.name.clone().unwrap_or_default())
            .hexpand(true)
            .build();
        let email = gtk::Entry::builder()
            .text(current.identity.email.clone().unwrap_or_default())
            .hexpand(true)
            .build();

        let mut key_labels = vec![INHERIT.to_string()];
        key_labels.extend(keys.iter().map(|k| match k.comment.is_empty() {
            true => k.file_name(),
            false => format!("{}  \u{00b7}  {}", k.file_name(), k.comment),
        }));
        let key_picker = gtk::DropDown::from_strings(
            &key_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        key_picker.set_hexpand(true);
        if let Some(chosen) = &current.identity.ssh_key
            && let Some(i) = keys.iter().position(|k| k.path == *chosen)
        {
            key_picker.set_selected(i as u32 + 1);
        }

        let mut account_labels = vec![INHERIT.to_string()];
        account_labels.extend(accounts.iter().cloned());
        let account_picker = gtk::DropDown::from_strings(
            &account_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        account_picker.set_hexpand(true);
        if let Some(chosen) = &current.identity.gh_account
            && let Some(i) = accounts.iter().position(|a| a == chosen)
        {
            account_picker.set_selected(i as u32 + 1);
        }

        let form = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
        for (row, (caption, widget)) in [
            ("Name", name.clone().upcast::<gtk::Widget>()),
            ("Email", email.clone().upcast()),
            ("SSH key", key_picker.clone().upcast()),
            ("GitHub CLI", account_picker.clone().upcast()),
        ]
        .into_iter()
        .enumerate()
        {
            form.attach(&dim_label(caption), 0, row as i32, 1, 1);
            form.attach(&widget, 1, row as i32, 1, 1);
        }

        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.set_width_request(460);
        body.append(&form);
        body.append(&provenance(&current));
        if accounts.is_empty() {
            body.append(&hint(
                "gh is not logged in to any account, so there is none to choose. \
                 Run `gh auth login` in a terminal.",
            ));
        }
        body.append(&hint(
            "Written to this repository's .git/config, so the terminal and every other \
             tool use the same account. Left as it is means inherit your global settings.",
        ));

        let dialog = adw::AlertDialog::new(
            Some("Repository Settings"),
            Some(&format!("Which account {repo_name} belongs to.")),
        );
        dialog.set_extra_child(Some(&body));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("save", "Save");
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");

        let this = Rc::new(RepoSettings {
            name: name.clone(),
            email: email.clone(),
            key_picker: key_picker.clone(),
            keys,
            account_picker: account_picker.clone(),
            accounts,
            filling: RefCell::new(false),
        });

        {
            // Choosing a key is the closest thing to choosing an account, and on
            // this machine the key's own comment is the email. Offered only into
            // empty boxes: it must never overwrite something typed.
            let this = Rc::clone(&this);
            key_picker.connect_selected_notify(move |_| this.suggest_from_key());
        }

        {
            let this = Rc::clone(&this);
            dialog.connect_response(None, move |_, response| {
                if response == "save" {
                    on_save(this.chosen());
                }
            });
        }

        dialog.present(Some(parent));
        this
    }

    fn suggest_from_key(&self) {
        if *self.filling.borrow() {
            return;
        }
        let index = self.key_picker.selected() as usize;
        let Some(key) = index.checked_sub(1).and_then(|i| self.keys.get(i)) else { return };
        let Some(email) = key.email() else { return };

        *self.filling.borrow_mut() = true;
        if self.email.text().is_empty() {
            self.email.set_text(email);
        }
        *self.filling.borrow_mut() = false;
    }

    /// What the boxes say. An empty box means "unset it", which is a real
    /// answer: most repositories should inherit.
    fn chosen(&self) -> Identity {
        let text = |entry: &gtk::Entry| {
            let value = entry.text().trim().to_string();
            (!value.is_empty()).then_some(value)
        };
        Identity {
            name: text(&self.name),
            email: text(&self.email),
            ssh_key: (self.key_picker.selected() as usize)
                .checked_sub(1)
                .and_then(|i| self.keys.get(i))
                .map(|k| k.path.clone()),
            gh_account: (self.account_picker.selected() as usize)
                .checked_sub(1)
                .and_then(|i| self.accounts.get(i))
                .cloned(),
        }
    }
}

/// Say where the current values come from.
///
/// A repository quietly inheriting the work email looks exactly like one
/// deliberately set to it, and that is the case people get wrong.
fn provenance(current: &Effective) -> gtk::Label {
    let describe = |origin: Origin| match origin {
        Origin::Local => "set on this repository",
        Origin::Inherited => "inherited from your global settings",
        Origin::Unset => "not set anywhere",
    };
    // Both together when they agree, which they usually do; saying it twice
    // reads like a stutter.
    let text = if current.name_origin == current.email_origin {
        format!("Name and email are {}.", describe(current.name_origin))
    } else {
        format!(
            "Name is {}; email is {}.",
            describe(current.name_origin),
            describe(current.email_origin)
        )
    };
    hint(&text)
}

fn hint(text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build();
    label.add_css_class("dim-label");
    label.add_css_class("caption");
    label
}

fn dim_label(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(1.0).build();
    label.add_css_class("dim-label");
    label
}
