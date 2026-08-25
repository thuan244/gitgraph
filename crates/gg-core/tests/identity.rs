//! Assigning an account to a repository, against real git config.

use std::path::{Path, PathBuf};

use gg_core::Git;
use gg_core::git::identity::{self, Identity, Origin, SshKey};

struct Sandbox {
    dir: PathBuf,
    git: Git,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("nwgg-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create sandbox");
        let git = Git::new(&dir);
        git.text(&["init", "-q", "-b", "main"]).expect("git init");
        Sandbox { dir, git }
    }

    fn raw(&self, args: &[&str]) -> Option<String> {
        self.git.text(args).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn writes_every_part_of_an_identity_into_the_repository() {
    let s = Sandbox::new("identity-write");
    let key = PathBuf::from("/home/someone/.ssh/id_ed25519_personal");

    identity::apply(
        &s.git,
        &Identity {
            name: Some("Thuan Hoang".into()),
            email: Some("hoangthuan.1@gmail.com".into()),
            ssh_key: Some(key.clone()),
            gh_account: Some("thuan244".into()),
        },
    )
    .expect("apply");

    // Read back with plain git, not with our own reader: the point is that any
    // other tool sees the same thing.
    assert_eq!(s.raw(&["config", "--local", "--get", "user.name"]).as_deref(), Some("Thuan Hoang"));
    assert_eq!(
        s.raw(&["config", "--local", "--get", "user.email"]).as_deref(),
        Some("hoangthuan.1@gmail.com")
    );
    assert_eq!(
        s.raw(&["config", "--local", "--get", "nwgg.ghAccount"]).as_deref(),
        Some("thuan244")
    );
    assert_eq!(
        s.raw(&["config", "--local", "--get", "core.sshCommand"]).as_deref(),
        Some("ssh -i '/home/someone/.ssh/id_ed25519_personal' -o IdentitiesOnly=yes")
    );

    let back = identity::read(&s.git);
    assert_eq!(back.identity.ssh_key, Some(key));
    assert_eq!(back.identity.gh_account.as_deref(), Some("thuan244"));
    assert_eq!(back.name_origin, Origin::Local);
    assert_eq!(back.email_origin, Origin::Local);
}

#[test]
fn clearing_a_field_goes_back_to_inheriting_it() {
    // Most repositories should inherit. Blanking user.email instead of
    // unsetting it would leave git refusing to commit at all.
    let s = Sandbox::new("identity-clear");
    identity::apply(
        &s.git,
        &Identity {
            name: Some("Someone".into()),
            email: Some("someone@example.invalid".into()),
            ssh_key: Some(PathBuf::from("/k")),
            gh_account: Some("acct".into()),
        },
    )
    .expect("apply");

    identity::apply(&s.git, &Identity::default()).expect("clear");

    for key in ["user.name", "user.email", "core.sshCommand", "nwgg.ghAccount"] {
        assert_eq!(s.raw(&["config", "--local", "--get", key]), None, "{key} should be gone");
    }
    // And clearing twice is not an error: --unset on a missing key exits 5.
    identity::apply(&s.git, &Identity::default()).expect("clearing again is harmless");
}

#[test]
fn tells_a_set_value_from_an_inherited_one() {
    // The case people get wrong: a repository quietly committing as the work
    // account because nothing local overrides the global config.
    let s = Sandbox::new("identity-origin");
    let before = identity::read(&s.git);
    assert_ne!(before.name_origin, Origin::Local, "nothing was set on this repository");

    identity::apply(
        &s.git,
        &Identity { email: Some("me@example.invalid".into()), ..Identity::default() },
    )
    .expect("apply");

    let after = identity::read(&s.git);
    assert_eq!(after.email_origin, Origin::Local);
    assert_eq!(after.identity.email.as_deref(), Some("me@example.invalid"));
}

#[test]
fn an_ssh_command_round_trips_and_a_hand_written_one_is_left_alone() {
    let key = Path::new("/home/me/.ssh/id_ed25519");
    let command = identity::ssh_command(key);
    assert_eq!(command, "ssh -i '/home/me/.ssh/id_ed25519' -o IdentitiesOnly=yes");
    assert_eq!(identity::key_from_ssh_command(&command).as_deref(), Some("/home/me/.ssh/id_ed25519"));

    // A path with a space survives, which is why it is quoted.
    let spaced = identity::ssh_command(Path::new("/home/me/my keys/id"));
    assert_eq!(identity::key_from_ssh_command(&spaced).as_deref(), Some("/home/me/my keys/id"));

    // Anything this program did not write is reported as unrecognised rather
    // than half-parsed, so it is shown as-is instead of being overwritten.
    assert_eq!(identity::key_from_ssh_command("ssh -F /etc/ssh_config"), None);
    assert_eq!(identity::key_from_ssh_command("ssh -i /k"), None, "missing IdentitiesOnly");
    assert_eq!(identity::key_from_ssh_command(""), None);
}

#[test]
fn reads_the_comment_off_a_public_key() {
    assert_eq!(
        identity::comment_of("ssh-ed25519 AAAAC3NzaC1lZDI1 it@newwayrealty.vn\n"),
        "it@newwayrealty.vn"
    );
    // A comment may itself contain spaces.
    assert_eq!(identity::comment_of("ssh-rsa AAAA some person's laptop"), "some person's laptop");
    assert_eq!(identity::comment_of("ssh-ed25519 AAAA"), "");
    assert_eq!(identity::comment_of(""), "");
}

#[test]
fn a_key_comment_is_only_offered_as_an_email_when_it_looks_like_one() {
    let email = SshKey { path: PathBuf::from("/k"), comment: "it@newwayrealty.vn".into() };
    assert_eq!(email.email(), Some("it@newwayrealty.vn"));

    for not_an_email in ["laptop", "", "@nodomain", "no-at-sign.com", "a@b"] {
        let key = SshKey { path: PathBuf::from("/k"), comment: not_an_email.into() };
        assert_eq!(key.email(), None, "{not_an_email:?} is not an email");
    }
}

#[test]
fn finds_the_keys_on_this_machine() {
    // Not a fixture: whatever is really in ~/.ssh. Every key it reports must
    // have a private half, because `ssh -i` on a lone .pub file fails.
    for key in identity::ssh_keys() {
        assert!(key.path.is_file(), "{} has no private key", key.path.display());
        assert!(!key.file_name().ends_with(".pub"));
    }
}
