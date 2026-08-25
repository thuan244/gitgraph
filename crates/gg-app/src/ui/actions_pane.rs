//! The Actions tab: one workflow run, followed until it ends.
//!
//! A deliberately small view. It shows the jobs and steps of a single run with
//! where each has got to, and the log of whichever job is selected. It does not
//! list workflows, browse history, or start anything — the graph is still the
//! point of the window, and this is here so a deploy can be waited for without
//! leaving it.
//!
//! Logs arrive job by job as jobs finish, because that is all GitHub serves:
//! there is no log for a job that is still running.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gg_core::ci::{Conclusion, Job, Phase, RunSummary, Session};
use gtk::prelude::*;
use gtk::{glib, pango};

/// Shared with the window, which owns the polling and writes the session.
pub type SharedSession = Rc<RefCell<Option<Session>>>;

/// What the run picker was asked for.
pub enum RunChoice {
    /// Follow, or read, this run.
    Open(u64),
    /// Widen the list past the branch in hand, or narrow it back.
    Filter { branch_only: bool },
}

pub type OnPickRun = Rc<dyn Fn(RunChoice)>;
/// Asked for the log of one job, when someone actually looks at it.
pub type OnNeedLog = Rc<dyn Fn(u64)>;

pub struct ActionsPane {
    pub root: gtk::Box,
    /// The tab's own controls. Placed by the window beside the tab switcher
    /// rather than inside the pane, so following a run does not cost a whole
    /// row of the window that the log could be using.
    pub bar: gtk::Box,
    session: SharedSession,
    jobs: gtk::ListBox,
    log: gtk::TextView,
    log_scroller: gtk::ScrolledWindow,
    status: gtk::Label,
    subtitle: gtk::Label,
    open_button: gtk::Button,
    /// Which job's log is on show, so a refresh does not steal the selection.
    showing: Cell<Option<u64>>,
    /// Set while the job list is being rebuilt, so that does not read as the
    /// user picking a row.
    filling: Cell<bool>,
    /// The recent runs behind the picker, in the order it shows them.
    runs: RefCell<Vec<RunSummary>>,
    picker: gtk::DropDown,
    /// Same guard as `filling`, for the run picker.
    filling_runs: Cell<bool>,
    /// Whether the list is narrowed to the branch in hand.
    branch_only: Cell<bool>,
    on_need_log: OnNeedLog,
}

impl ActionsPane {
    pub fn new(
        session: SharedSession,
        on_reload: Rc<dyn Fn()>,
        on_dispatch: Rc<dyn Fn()>,
        on_pick_run: OnPickRun,
        on_need_log: OnNeedLog,
    ) -> Rc<Self> {
        let reload = gtk::Button::builder()
            .child(&adw::ButtonContent::builder()
                .icon_name("nwgg-reload-symbolic")
                .label("Check for a Run")
                .build())
            .tooltip_text("Look for a workflow run in progress on this branch and follow it")
            .build();

        // Deliberately worded as a request, and placed apart from the button
        // that only looks: this one reaches outside the machine.
        let dispatch = gtk::Button::builder()
            .child(&adw::ButtonContent::builder()
                .icon_name("media-playback-start-symbolic")
                .label("Run Workflow\u{2026}")
                .build())
            .tooltip_text("Ask GitHub to run a workflow on this repository")
            .build();

        // The recent runs. The one that just broke is usually the reason
        // anybody opens this tab, and it is never the one still running.
        let picker = gtk::DropDown::from_strings(&[]);
        picker.set_tooltip_text(Some("Recent workflow runs"));
        picker.set_visible(false);

        let status = gtk::Label::builder().xalign(0.0).build();
        status.add_css_class("dim-label");

        let subtitle = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        subtitle.add_css_class("caption");
        subtitle.add_css_class("dim-label");

        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.set_hexpand(true);
        titles.set_valign(gtk::Align::Center);
        titles.append(&status);
        titles.append(&subtitle);

        // The one door out to a browser, for the things this tab deliberately
        // does not reimplement: re-running, approving, artefacts.
        let open_button = gtk::Button::builder()
            .icon_name("adw-external-link-symbolic")
            .tooltip_text("Open this run on github.com")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        open_button.add_css_class("flat");

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.set_margin_start(12);
        bar.set_margin_end(4);
        bar.set_hexpand(true);
        // Hidden until the tab is the one on show: these two reach out to
        // GitHub, and they have no business being visible while the user is
        // reading a diff.
        bar.set_visible(false);
        bar.append(&reload);
        bar.append(&dispatch);
        bar.append(&picker);
        bar.append(&titles);
        bar.append(&open_button);

        let jobs = gtk::ListBox::new();
        jobs.set_selection_mode(gtk::SelectionMode::Single);
        jobs.add_css_class("navigation-sidebar");
        let jobs_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&jobs)
            .width_request(240)
            .build();

        let log = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .left_margin(8)
            .right_margin(8)
            .top_margin(4)
            .bottom_margin(4)
            .wrap_mode(gtk::WrapMode::None)
            .build();
        let log_scroller = gtk::ScrolledWindow::builder().child(&log).hexpand(true).build();

        let split = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .position(260)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .start_child(&jobs_scroller)
            .end_child(&log_scroller)
            .vexpand(true)
            .build();

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&split);

        let pane = Rc::new(ActionsPane {
            root,
            bar,
            session,
            jobs,
            log,
            log_scroller,
            status,
            subtitle,
            open_button,
            showing: Cell::new(None),
            filling: Cell::new(false),
            runs: RefCell::new(Vec::new()),
            picker: picker.clone(),
            filling_runs: Cell::new(false),
            branch_only: Cell::new(true),
            on_need_log,
        });

        reload.connect_clicked(move |_| on_reload());
        dispatch.connect_clicked(move |_| on_dispatch());

        {
            let this = Rc::clone(&pane);
            picker.connect_selected_notify(move |picker| {
                if this.filling_runs.get() {
                    return;
                }
                let index = picker.selected() as usize;
                let runs = this.runs.borrow();
                match runs.get(index) {
                    Some(run) => on_pick_run(RunChoice::Open(run.id)),
                    // The entry past the end is the filter, not a run.
                    None => on_pick_run(RunChoice::Filter {
                        branch_only: !this.branch_only.get(),
                    }),
                }
            });
        }

        {
            let this = Rc::clone(&pane);
            pane.jobs.connect_row_selected(move |_, row| {
                if this.filling.get() {
                    return;
                }
                let Some(row) = row else { return };
                // Step rows carry their job's id too, so clicking a step shows
                // the log the step is in rather than doing nothing.
                let id: u64 = unsafe { row.data::<u64>("job-id").map(|p| *p.as_ref()) }
                    .unwrap_or(0);
                if id != 0 {
                    this.showing.set(Some(id));
                    this.render_log(id);
                }
            });
        }

        {
            let this = Rc::clone(&pane);
            pane.open_button.connect_clicked(move |_| {
                let url = this.session.borrow().as_ref().map(|s| s.run().url.clone());
                if let Some(url) = url.filter(|u| !u.is_empty()) {
                    gtk::UriLauncher::new(&url).launch(
                        None::<&gtk::Window>,
                        gtk::gio::Cancellable::NONE,
                        |_| {},
                    );
                }
            });
        }

        pane.clear();
        pane
    }

    /// Back to nothing: a new session must not show the previous one's log.
    pub fn clear(&self) {
        self.filling.set(true);
        while let Some(child) = self.jobs.first_child() {
            self.jobs.remove(&child);
        }
        self.filling.set(false);
        self.showing.set(None);
        self.log.buffer().set_text("");
        self.open_button.set_visible(false);
        self.subtitle.set_text("");
        self.status.set_text("No run being followed.");
    }

    /// Put the recent runs behind the picker.
    ///
    /// `branch` is the branch the list was narrowed to, if it was. The last
    /// entry is not a run: it is the way to widen the list, or narrow it again.
    pub fn set_runs(&self, runs: Vec<RunSummary>, branch: Option<&str>, selected: Option<u64>) {
        self.branch_only.set(branch.is_some());

        let mut labels: Vec<String> = runs.iter().map(describe_run).collect();
        labels.push(match branch {
            Some(_) => "\u{2026} show every branch".to_string(),
            None => "\u{2026} only this branch".to_string(),
        });

        let index = selected
            .and_then(|id| runs.iter().position(|r| r.id == id))
            .unwrap_or(0);

        self.filling_runs.set(true);
        let borrowed: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.picker.set_model(Some(&gtk::StringList::new(&borrowed)));
        self.picker.set_selected(index as u32);
        self.filling_runs.set(false);

        self.picker.set_visible(!runs.is_empty());
        *self.runs.borrow_mut() = runs;
    }

    /// Move the picker onto a run without asking the window to open it again.
    pub fn mark_run(&self, id: u64) {
        let index = self.runs.borrow().iter().position(|r| r.id == id);
        if let Some(index) = index {
            self.filling_runs.set(true);
            self.picker.set_selected(index as u32);
            self.filling_runs.set(false);
        }
    }

    pub fn set_status(&self, text: &str) {
        self.status.set_text(text);
    }

    pub fn set_subtitle(&self, text: &str) {
        self.subtitle.set_text(text);
    }

    /// Redraw the job list from the session.
    pub fn refresh(&self) {
        let session = self.session.borrow();
        let Some(session) = session.as_ref() else {
            return;
        };

        self.open_button.set_visible(!session.run().url.is_empty());

        self.filling.set(true);
        while let Some(child) = self.jobs.first_child() {
            self.jobs.remove(&child);
        }

        // What to show when the user has not picked anything. A job that failed
        // comes first: that is what someone called back from another window has
        // come to read. Otherwise whatever is running, otherwise the last one.
        let default = session
            .jobs()
            .iter()
            .find(|j| j.conclusion.as_ref().is_some_and(|c| !c.is_good()))
            .or_else(|| session.jobs().iter().find(|j| j.phase == Phase::Running))
            .or_else(|| session.jobs().last())
            .map(|j| j.id);
        let wanted = self.showing.get().or(default);
        let mut to_select = None;

        for job in session.jobs() {
            let row = job_row(job);
            self.jobs.append(&row);
            if Some(job.id) == wanted {
                to_select = Some(row.clone());
            }
            for step in &job.steps {
                let row = step_row(step.number, &step.name, step.phase, step.conclusion.as_ref());
                unsafe { row.set_data("job-id", job.id) };
                self.jobs.append(&row);
            }
        }
        self.filling.set(false);

        if let Some(row) = to_select {
            self.jobs.select_row(Some(&row));
        }
        if let Some(id) = wanted {
            self.showing.set(Some(id));
            self.render_log(id);
        }
    }

    /// Put the selected job's log on screen, or say why there is none yet.
    fn render_log(&self, job_id: u64) {
        let session = self.session.borrow();
        let Some(session) = session.as_ref() else { return };

        let text = match session.log(job_id) {
            Some(text) => text.to_string(),
            None => {
                // Nobody downloads a log until somebody reads it.
                //
                // Asked for on the next turn of the loop, not here: this runs
                // inside a borrow of the session, and the window answers by
                // borrowing the same cell mutably. Calling straight through
                // panicked the moment a finished run was opened.
                if session.jobs().iter().any(|j| j.id == job_id && j.phase == Phase::Done) {
                    let ask = Rc::clone(&self.on_need_log);
                    glib::idle_add_local_once(move || ask(job_id));
                }
                let job = session.jobs().iter().find(|j| j.id == job_id);
                match job.map(|j| j.phase) {
                    Some(Phase::Done) => "Fetching the log\u{2026}".to_string(),
                    // Saying so plainly is better than an empty pane: this is a
                    // limit of the GitHub API, not something still loading.
                    Some(Phase::Running) => {
                        "This job is still running.\n\nGitHub does not serve a log until a \
                         job finishes, so there is nothing to show yet. The steps on the \
                         left update as it goes, and the log appears here the moment the \
                         job is done."
                            .to_string()
                    }
                    _ => "This job has not started yet.".to_string(),
                }
            }
        };

        self.log.buffer().set_text(&text);
        // A log is read from the end, which is where a failure explains itself.
        let buffer = self.log.buffer();
        let end = buffer.end_iter();
        self.log.scroll_to_iter(&mut end.clone(), 0.0, false, 0.0, 0.0);
        let adjustment = self.log_scroller.vadjustment();
        glib::idle_add_local_once(move || adjustment.set_value(adjustment.upper()));
    }
}

/// One line for the run picker: how it went, which workflow, which branch, when.
fn describe_run(run: &RunSummary) -> String {
    let mark = match (run.phase, &run.conclusion) {
        (Phase::Done, Some(c)) if c.is_good() => "\u{2713}",
        (Phase::Done, Some(_)) => "\u{2717}",
        (Phase::Running, _) => "\u{25b6}",
        _ => "\u{00b7}",
    };
    let mut out = format!("{mark} #{} {}", run.number, run.workflow);
    if !run.branch.is_empty() {
        out.push_str(&format!("  \u{00b7}  {}", run.branch));
    }
    if let Some(ago) = ago(&run.created_at) {
        out.push_str(&format!("  \u{00b7}  {ago}"));
    }
    out
}

/// How long ago, coarsely. Exactness is not the point; "which of these is the
/// one I just broke" is.
fn ago(timestamp: &str) -> Option<String> {
    let then = parse_utc(timestamp)?;
    let secs = now_utc()?.saturating_sub(then);
    Some(match secs {
        0..=89 => "just now".to_string(),
        90..=5399 => format!("{}m ago", secs / 60),
        5400..=86399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    })
}

fn phase_icon(phase: Phase, conclusion: Option<&Conclusion>) -> (&'static str, &'static str) {
    match (phase, conclusion) {
        (Phase::Queued, _) => ("content-loading-symbolic", "ci-queued"),
        (Phase::Running, _) => ("media-playback-start-symbolic", "ci-running"),
        (Phase::Done, Some(c)) if c.is_good() => ("object-select-symbolic", "ci-good"),
        (Phase::Done, Some(_)) => ("dialog-error-symbolic", "ci-bad"),
        (Phase::Done, None) => ("object-select-symbolic", "ci-good"),
    }
}

fn job_row(job: &Job) -> gtk::ListBoxRow {
    let (icon_name, style) = phase_icon(job.phase, job.conclusion.as_ref());
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class(style);

    let label = gtk::Label::builder()
        .label(&job.name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    label.add_css_class("heading");

    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    box_.set_margin_start(6);
    box_.set_margin_end(6);
    box_.set_margin_top(4);
    box_.set_margin_bottom(4);
    box_.append(&icon);
    box_.append(&label);

    if let Some(text) = duration(&job.started_at, &job.completed_at) {
        let time = gtk::Label::new(Some(&text));
        time.add_css_class("dim-label");
        time.add_css_class("caption");
        box_.append(&time);
    }

    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&box_));
    unsafe { row.set_data("job-id", job.id) };
    row
}

fn step_row(
    number: u32,
    name: &str,
    phase: Phase,
    conclusion: Option<&Conclusion>,
) -> gtk::ListBoxRow {
    let (icon_name, style) = phase_icon(phase, conclusion);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.add_css_class(style);
    icon.add_css_class("ci-step-icon");

    let label = gtk::Label::builder()
        .label(format!("{number}. {name}"))
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    label.add_css_class("caption");
    if phase != Phase::Running {
        label.add_css_class("dim-label");
    }

    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    box_.set_margin_start(26);
    box_.set_margin_end(6);
    box_.set_margin_top(1);
    box_.set_margin_bottom(1);
    box_.append(&icon);
    box_.append(&label);

    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&box_));
    // A step is a status line, not a thing to open: only jobs have logs, so
    // only jobs highlight.
    row.set_selectable(false);
    row.set_activatable(false);
    row
}

/// How long a job took, or has been going. Timestamps come from GitHub as
/// RFC 3339 in UTC.
fn duration(started: &str, completed: &str) -> Option<String> {
    let start = parse_utc(started)?;
    let end = if completed.is_empty() { now_utc()? } else { parse_utc(completed)? };
    let secs = end.saturating_sub(start);
    Some(if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    })
}

/// Seconds since the epoch from `2026-08-22T10:00:00Z`.
///
/// Written out rather than pulled in: the crate has no date library, and this
/// is the only place a date is read.
fn parse_utc(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let n = |a: usize, b: usize| text.get(a..b)?.parse::<u64>().ok();
    let (y, mo, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, s) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1..=12).contains(&mo) {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Days since 1970-01-01, by Howard Hinnant's civil calendar algorithm.
fn days_from_civil(y: u64, m: u64, d: u64) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn now_utc() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_github_timestamp() {
        // 2026-08-22T10:00:00Z, checked against `date -u -d ... +%s`.
        assert_eq!(parse_utc("2026-08-22T10:00:00Z"), Some(1_787_392_800));
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("2000-02-29T12:34:56Z"), Some(951_827_696));
    }

    #[test]
    fn rejects_what_is_not_a_timestamp() {
        assert_eq!(parse_utc(""), None);
        assert_eq!(parse_utc("not a date at all"), None);
        assert_eq!(parse_utc("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn reports_how_long_a_finished_job_took() {
        assert_eq!(
            duration("2026-08-22T10:00:00Z", "2026-08-22T10:00:42Z").as_deref(),
            Some("42s")
        );
        assert_eq!(
            duration("2026-08-22T10:00:00Z", "2026-08-22T10:01:18Z").as_deref(),
            Some("1m18s")
        );
    }

    #[test]
    fn a_job_with_no_start_time_reports_nothing_rather_than_zero() {
        assert_eq!(duration("", ""), None);
    }
}
