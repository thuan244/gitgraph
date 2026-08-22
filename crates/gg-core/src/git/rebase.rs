//! Planning an interactive rebase.
//!
//! git drives `rebase -i` through a todo file it opens in an editor. A graphical
//! tool cannot open an editor and wait, so it writes the todo file itself and
//! points `GIT_SEQUENCE_EDITOR` at a command that copies it into place.

use std::fmt;

use crate::git::{Git, GitError};
use crate::model::Oid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// Keep the commit as it is.
    Pick,
    /// Fold into the commit above, keeping both messages.
    Squash,
    /// Fold into the commit above, discarding this message.
    Fixup,
    /// Keep the change, replace the message.
    Reword,
    /// Stop here so the working tree can be edited.
    Edit,
    /// Leave the commit out entirely.
    Drop,
}

impl Step {
    pub fn keyword(self) -> &'static str {
        match self {
            Step::Pick => "pick",
            Step::Squash => "squash",
            Step::Fixup => "fixup",
            // Reword is not emitted as a keyword; see `Plan::to_todo`.
            Step::Reword | Step::Edit => "edit",
            Step::Drop => "drop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Step::Pick => "Keep",
            Step::Squash => "Squash into previous",
            Step::Fixup => "Fixup into previous",
            Step::Reword => "Reword",
            Step::Edit => "Stop to edit",
            Step::Drop => "Drop",
        }
    }

    pub const ALL: [Step; 6] =
        [Step::Pick, Step::Squash, Step::Fixup, Step::Reword, Step::Edit, Step::Drop];
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Debug)]
pub struct PlanEntry {
    pub oid: Oid,
    pub subject: String,
    pub step: Step,
    /// The replacement message for a `Reword` step.
    pub new_message: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// In the order they will be replayed: oldest first, as git's todo file has
    /// it, which is the reverse of how the graph shows them.
    pub entries: Vec<PlanEntry>,
}

impl Plan {
    /// The commits between `onto` and HEAD, oldest first, all set to be kept.
    pub fn between(git: &Git, onto: &str) -> Result<Plan, GitError> {
        let text = git.text(&["log", "--reverse", "--format=%H%x00%s", &format!("{onto}..HEAD")])?;
        let entries = text
            .lines()
            .filter_map(|line| {
                let (oid, subject) = line.split_once('\u{0}')?;
                Some(PlanEntry {
                    oid: Oid::parse(oid)?,
                    subject: subject.to_string(),
                    step: Step::Pick,
                    new_message: None,
                })
            })
            .collect();
        Ok(Plan { entries })
    }

    pub fn move_up(&mut self, index: usize) {
        if index > 0 && index < self.entries.len() {
            self.entries.swap(index - 1, index);
        }
    }

    pub fn move_down(&mut self, index: usize) {
        if index + 1 < self.entries.len() {
            self.entries.swap(index, index + 1);
        }
    }

    /// Whether this plan would actually change anything.
    pub fn is_noop(&self) -> bool {
        self.entries.iter().all(|e| e.step == Step::Pick && e.new_message.is_none())
    }

    /// A reason the plan cannot run, if there is one.
    pub fn problem(&self) -> Option<String> {
        match self.entries.first() {
            // There is nothing above the first commit to fold into.
            Some(first) if matches!(first.step, Step::Squash | Step::Fixup) => Some(
                "The first commit has nothing before it to be folded into.".to_string(),
            ),
            _ if self.entries.iter().all(|e| e.step == Step::Drop) => {
                Some("Dropping every commit would leave nothing to rebase.".to_string())
            }
            _ => None,
        }
    }

    /// The todo file git will follow.
    ///
    /// `reword` is deliberately not used. It makes git open an editor for the
    /// new message, which a graphical tool cannot answer; a `pick` followed by
    /// `exec git commit --amend` sets the same message without one.
    pub fn to_todo(&self) -> String {
        let mut todo = String::new();
        for entry in &self.entries {
            match entry.step {
                Step::Drop => {
                    todo.push_str(&format!("drop {} {}\n", entry.oid.to_hex(), entry.subject));
                }
                Step::Reword => {
                    todo.push_str(&format!("pick {} {}\n", entry.oid.to_hex(), entry.subject));
                    let message = entry.new_message.clone().unwrap_or_else(|| entry.subject.clone());
                    todo.push_str(&format!(
                        "exec git commit --amend --only -m {}\n",
                        shell_quote(&message)
                    ));
                }
                step => {
                    todo.push_str(&format!(
                        "{} {} {}\n",
                        step.keyword(),
                        entry.oid.to_hex(),
                        entry.subject
                    ));
                }
            }
        }
        todo
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Write a todo file inside the git directory and return its path.
///
/// It lives beside git's own rebase state rather than in a temporary directory,
/// so it is on the same filesystem and gets cleaned up with the repository.
pub fn write_todo(repo_git_dir: &std::path::Path, todo: &str) -> std::io::Result<String> {
    let path = repo_git_dir.join("nwgg-rebase-todo");
    std::fs::write(&path, todo)?;
    Ok(path.to_string_lossy().into_owned())
}
