//! Answering git when it asks for a password.
//!
//! No account, no keyring of our own: ssh-agent and the user's configured
//! credential helper do the work. This is the fallback for when neither can
//! answer — an HTTPS remote on a machine with no helper set up — and without it
//! git would simply fail, because `GIT_TERMINAL_PROMPT=0` leaves it nowhere to
//! ask.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

/// One question from git, and the way back to it.
pub struct Request {
    pub prompt: String,
    /// `None` means the user cancelled.
    pub reply: async_channel::Sender<Option<String>>,
}

pub struct Askpass {
    socket: PathBuf,
    helper: PathBuf,
}

impl Askpass {
    /// The environment that makes git and ssh use this helper.
    pub fn env(&self) -> Vec<(String, String)> {
        let helper = self.helper.to_string_lossy().into_owned();
        vec![
            ("GIT_ASKPASS".into(), helper.clone()),
            ("SSH_ASKPASS".into(), helper),
            // Without `force`, ssh only uses SSH_ASKPASS when it has no
            // terminal, and git may well have inherited one.
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            ("NWGG_ASKPASS_SOCKET".into(), self.socket.to_string_lossy().into_owned()),
            // The helper is the answer now, so git must not fall back to a tty.
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ]
    }
}

impl Drop for Askpass {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Start listening. Returns `None` when the helper cannot be found, in which
/// case git is left to fail with its own message rather than hang.
pub fn start() -> Option<(Askpass, async_channel::Receiver<Request>)> {
    let helper = find_helper()?;
    let socket = socket_path()?;
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).ok()?;

    let (tx, rx) = async_channel::unbounded::<Request>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            if serve(stream, &tx).is_err() {
                // A helper that went away is not worth reporting; git will
                // report the authentication failure itself.
                continue;
            }
        }
    });

    Some((Askpass { socket, helper }, rx))
}

fn serve(stream: UnixStream, tx: &async_channel::Sender<Request>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut prompt = String::new();
    reader.read_line(&mut prompt)?;
    let prompt = prompt.trim_end().to_string();

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    if tx.send_blocking(Request { prompt, reply: reply_tx }).is_err() {
        return Ok(());
    }
    // Blocks this connection's thread until the dialog is answered, which is
    // exactly the behaviour git expects from an askpass helper.
    let answer = reply_rx.recv_blocking().unwrap_or(None);

    let mut stream = stream;
    writeln!(stream, "{}", answer.unwrap_or_default())?;
    stream.flush()
}

/// The helper next to this binary first, then where the package puts it.
fn find_helper() -> Option<PathBuf> {
    const NAME: &str = "nw-git-graph-askpass";
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(NAME);
        if beside.is_file() {
            return Some(beside);
        }
    }
    for prefix in ["/usr/libexec", "/usr/bin", "/usr/local/bin"] {
        let candidate = PathBuf::from(prefix).join(NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// A socket in the runtime directory, which is already private to this user and
/// cleared on logout.
fn socket_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    Some(dir.join(format!("nw-git-graph-askpass-{}.sock", std::process::id())))
}
