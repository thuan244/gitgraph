//! Which account a repository belongs to.
//!
//! One machine, two GitHub accounts, and three separate things that decide
//! which one you are acting as:
//!
//! - `user.name` / `user.email` decide whose name is on the commit;
//! - the SSH key decides which account is allowed to push;
//! - the `gh` account decides whose eyes the Actions tab sees through.
//!
//! Getting one right and another wrong is the failure this exists to prevent:
//! a commit authored by the work account, pushed with the personal key.
//!
//! Everything is written to the repository's own `.git/config`, not to this
//! program's settings, so a commit made from a terminal is the same commit as
//! one made from here. That is the whole point; a setting only this window
//! honoured would be a second place to get it wrong.

use std::path::{Path, PathBuf};

use super::runner::{Git, GitError};

/// The key `core.sshCommand` is built from, and read back out of.
const SSH_TEMPLATE_HEAD: &str = "ssh -i ";
const SSH_TEMPLATE_TAIL: &str = " -o IdentitiesOnly=yes";
/// Where the chosen gh account is remembered. A custom section, because git
/// config is the right place for something the repository owns.
const GH_ACCOUNT_KEY: &str = "nwgg.ghAccount";

/// Where a setting's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Set on this repository.
    Local,
    /// Coming from the user's global config, or anywhere else git looks.
    Inherited,
    /// Not set at all.
    Unset,
}

/// What a repository is currently acting as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: Option<String>,
    pub email: Option<String>,
    /// The private key `core.sshCommand` names, when this program wrote it.
    pub ssh_key: Option<PathBuf>,
    pub gh_account: Option<String>,
}

/// An identity plus where each part of it came from.
///
/// The provenance is not decoration. A repository quietly inheriting the work
/// email from `~/.gitconfig` looks exactly like one deliberately set to it, and
/// that is the case people get wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub identity: Identity,
    pub name_origin: Origin,
    pub email_origin: Origin,
}

fn optional(git: &Git, args: &[&str]) -> Option<String> {
    // `git config --get` exits 1 for a key that is not set, which is not an
    // error worth propagating.
    git.text(args).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn origin(local: &Option<String>, effective: &Option<String>) -> Origin {
    match (local, effective) {
        (Some(_), _) => Origin::Local,
        (None, Some(_)) => Origin::Inherited,
        (None, None) => Origin::Unset,
    }
}

/// Read what this repository is acting as right now.
pub fn read(git: &Git) -> Effective {
    let local_name = optional(git, &["config", "--local", "--get", "user.name"]);
    let local_email = optional(git, &["config", "--local", "--get", "user.email"]);
    let name = optional(git, &["config", "--get", "user.name"]);
    let email = optional(git, &["config", "--get", "user.email"]);

    Effective {
        name_origin: origin(&local_name, &name),
        email_origin: origin(&local_email, &email),
        identity: Identity {
            name,
            email,
            ssh_key: optional(git, &["config", "--local", "--get", "core.sshCommand"])
                .as_deref()
                .and_then(key_from_ssh_command)
                .map(PathBuf::from),
            gh_account: optional(git, &["config", "--local", "--get", GH_ACCOUNT_KEY]),
        },
    }
}

/// Just the gh account, which is read on every gh invocation and so should not
/// drag three other git calls along with it.
pub fn gh_account(git: &Git) -> Option<String> {
    optional(git, &["config", "--local", "--get", GH_ACCOUNT_KEY])
}

/// Write an identity onto a repository.
///
/// A field left empty is *unset* rather than written blank, so the repository
/// goes back to inheriting whatever the user's global config says. That is a
/// real choice — most repositories should inherit — and blanking `user.email`
/// instead would leave git refusing to commit at all.
pub fn apply(git: &Git, wanted: &Identity) -> Result<(), GitError> {
    set(git, "user.name", wanted.name.as_deref())?;
    set(git, "user.email", wanted.email.as_deref())?;
    set(git, GH_ACCOUNT_KEY, wanted.gh_account.as_deref())?;
    set(git, "core.sshCommand", wanted.ssh_key.as_deref().map(ssh_command).as_deref())
}

fn set(git: &Git, key: &str, value: Option<&str>) -> Result<(), GitError> {
    match value {
        Some(value) => git.text(&["config", "--local", key, value]).map(|_| ()),
        None => match git.text(&["config", "--local", "--unset", key]) {
            Ok(_) => Ok(()),
            // Exit 5 is "that key was not there anyway", which is the state we
            // were asking for.
            Err(GitError::Failed { code: Some(5), .. }) => Ok(()),
            Err(e) => Err(e),
        },
    }
}

/// The `core.sshCommand` for a key.
///
/// `IdentitiesOnly=yes` is the part that matters: without it ssh offers every
/// key the agent holds and the server picks the first that works, which on a
/// machine with two GitHub accounts is a coin toss.
pub fn ssh_command(key: &Path) -> String {
    format!("{SSH_TEMPLATE_HEAD}'{}'{SSH_TEMPLATE_TAIL}", key.display())
}

/// Recover the key from a `core.sshCommand` this program wrote.
///
/// Returns `None` for anything else, so a hand-written sshCommand is reported
/// as "not ours" and left alone rather than being half-understood.
pub fn key_from_ssh_command(command: &str) -> Option<String> {
    let rest = command.strip_prefix(SSH_TEMPLATE_HEAD)?;
    let rest = rest.strip_suffix(SSH_TEMPLATE_TAIL)?;
    let unquoted = rest
        .strip_prefix('\'')
        .and_then(|r| r.strip_suffix('\''))
        .or_else(|| rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')))
        .unwrap_or(rest);
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

/// An SSH key found on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKey {
    /// The private key, which is what `ssh -i` wants.
    pub path: PathBuf,
    /// Whatever the key was labelled with when it was made. On this machine
    /// that is an email address, which makes it a good guess at the identity.
    pub comment: String,
}

impl SshKey {
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// The comment when it looks like an email address, for prefilling.
    pub fn email(&self) -> Option<&str> {
        let at = self.comment.find('@')?;
        (at > 0 && self.comment[at + 1..].contains('.')).then_some(self.comment.as_str())
    }
}

/// Every usable key pair in `~/.ssh`, sorted by name.
pub fn ssh_keys() -> Vec<SshKey> {
    let Some(home) = std::env::var_os("HOME") else { return Vec::new() };
    let dir = PathBuf::from(home).join(".ssh");
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };

    let mut keys: Vec<SshKey> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "pub"))
        .filter_map(|entry| {
            let public = entry.path();
            let private = public.with_extension("");
            // A public key with no private key beside it cannot sign anything.
            if !private.is_file() {
                return None;
            }
            let text = std::fs::read_to_string(&public).ok()?;
            Some(SshKey { path: private, comment: comment_of(&text) })
        })
        .collect();
    keys.sort_by(|a, b| a.path.cmp(&b.path));
    keys
}

/// The trailing comment of a public key line: `<type> <base64> <comment>`.
pub fn comment_of(public_key: &str) -> String {
    public_key
        .lines()
        .next()
        .unwrap_or_default()
        .splitn(3, ' ')
        .nth(2)
        .unwrap_or_default()
        .trim()
        .to_string()
}
