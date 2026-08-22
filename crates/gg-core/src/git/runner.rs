//! Spawning git and reading its output.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

#[derive(Debug)]
pub enum GitError {
    /// The `git` binary could not be started at all.
    Spawn { command: String, source: io::Error },
    /// git ran and reported failure. `stderr` is kept verbatim so the UI can
    /// show the user exactly what git said, rather than our paraphrase of it.
    Failed { command: String, code: Option<i32>, stderr: String },
    Io(io::Error),
    /// git succeeded but produced something we could not make sense of.
    Parse { what: &'static str, detail: String },
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::Spawn { command, source } => write!(f, "could not run `{command}`: {source}"),
            GitError::Failed { command, code, stderr } => {
                let code = code.map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
                write!(f, "`{command}` exited with {code}")?;
                if !stderr.trim().is_empty() {
                    write!(f, ":\n{}", stderr.trim_end())?;
                }
                Ok(())
            }
            GitError::Io(e) => write!(f, "i/o error: {e}"),
            GitError::Parse { what, detail } => write!(f, "could not parse {what}: {detail}"),
        }
    }
}

impl std::error::Error for GitError {}

impl From<io::Error> for GitError {
    fn from(e: io::Error) -> Self {
        GitError::Io(e)
    }
}

/// A git invoker bound to one repository.
#[derive(Clone, Debug)]
pub struct Git {
    repo: PathBuf,
    /// Extra environment for every invocation. Used to point git at the askpass
    /// helper, which has to apply to all of them rather than to one action.
    extra_env: Vec<(String, String)>,
}

impl Git {
    pub fn new(repo: impl Into<PathBuf>) -> Git {
        Git { repo: repo.into(), extra_env: Vec::new() }
    }

    /// Set environment applied to every git command from here on.
    pub fn set_env(&mut self, vars: Vec<(String, String)>) {
        self.extra_env = vars;
    }

    pub fn path(&self) -> &Path {
        &self.repo
    }

    /// A `git` command pre-configured for predictable, parseable output.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.arg("--no-pager")
            // Deterministic output regardless of the user's config.
            .args(["-c", "color.ui=false"])
            // Without this, non-ASCII paths come back C-quoted.
            .args(["-c", "core.quotepath=false"])
            .arg("-C")
            .arg(&self.repo)
            .args(args);
        c.env("LC_ALL", "C")
            // Never take the index lock just to read; the user may have another
            // git running in the same repository.
            .env("GIT_OPTIONAL_LOCKS", "0")
            // Never block waiting for a password on a terminal we do not have.
            .env("GIT_TERMINAL_PROMPT", "0")
            // Inherited values here would silently retarget us at another repo.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        for (key, value) in &self.extra_env {
            c.env(key, value);
        }
        c.stdin(Stdio::null());
        c
    }

    /// Run to completion and return stdout.
    pub fn output(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let mut cmd = self.command(args);
        let out = cmd
            .output()
            .map_err(|source| GitError::Spawn { command: describe(args), source })?;
        if !out.status.success() {
            return Err(GitError::Failed {
                command: describe(args),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(out.stdout)
    }

    /// Run to completion and return stdout as text, with the trailing newline
    /// removed. Invalid UTF-8 is replaced rather than rejected: git happily
    /// stores paths and messages in any encoding.
    pub fn text(&self, args: &[&str]) -> Result<String, GitError> {
        let out = self.output(args)?;
        let mut s = String::from_utf8_lossy(&out).into_owned();
        while s.ends_with('\n') || s.ends_with('\r') {
            s.pop();
        }
        Ok(s)
    }

    /// Run git with `input` on its standard input.
    ///
    /// Needed by `git apply`, which is how a partial change is moved into the
    /// index: the patch has to be handed to git, not named on the command line.
    pub fn output_with_stdin(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, GitError> {
        let mut cmd = self.command(args);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|source| GitError::Spawn { command: describe(args), source })?;
        {
            let mut stdin = child.stdin.take().expect("stdin was piped");
            stdin.write_all(input)?;
            // Dropping it closes the pipe, which is what tells git the patch has
            // ended; without this the child waits for more and neither side moves.
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(GitError::Failed {
                command: describe(args),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(out.stdout)
    }

    /// Start git and hand back its stdout for incremental reading.
    ///
    /// Used for `git log`, where waiting for the whole history before drawing
    /// anything would defeat the point.
    pub fn stream(&self, args: &[&str]) -> Result<GitStream, GitError> {
        let mut cmd = self.command(args);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|source| GitError::Spawn { command: describe(args), source })?;
        let stdout = child.stdout.take().expect("stdout was piped");
        Ok(GitStream { child, stdout: Some(stdout), command: describe(args) })
    }
}

fn describe(args: &[&str]) -> String {
    let mut s = String::from("git");
    for a in args {
        s.push(' ');
        s.push_str(a);
    }
    s
}

/// A running git process whose stdout is being consumed incrementally.
pub struct GitStream {
    child: Child,
    stdout: Option<ChildStdout>,
    command: String,
}

impl GitStream {
    pub fn stdout(&mut self) -> &mut ChildStdout {
        self.stdout.as_mut().expect("stdout not yet taken")
    }

    /// Read every newline-terminated line from stdout, calling `f` for each.
    ///
    /// For commands whose output is one item per line and long enough that
    /// holding all of it would be wasteful.
    pub fn for_each_line(&mut self, mut f: impl FnMut(&[u8])) -> io::Result<()> {
        let mut stdout = self.stdout.take().expect("stdout not yet taken");
        read_delimited(&mut stdout, b'\n', &mut f)
    }

    /// Read every NUL-terminated field from stdout, calling `f` for each.
    ///
    /// A trailing field without a terminator is still delivered, so callers do
    /// not have to special-case git's last record.
    pub fn for_each_nul_field(&mut self, mut f: impl FnMut(&[u8])) -> io::Result<()> {
        let mut stdout = self.stdout.take().expect("stdout not yet taken");
        read_delimited(&mut stdout, 0, &mut f)
    }

    /// Wait for git to exit, turning a non-zero status into an error.
    ///
    /// Call this after consuming stdout; calling it first would deadlock on a
    /// large history once the pipe buffer fills.
    pub fn finish(mut self) -> Result<(), GitError> {
        drop(self.stdout.take());
        let mut stderr = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            stderr = String::from_utf8_lossy(&buf).into_owned();
        }
        let status = self.child.wait()?;
        if !status.success() {
            return Err(GitError::Failed { command: self.command, code: status.code(), stderr });
        }
        Ok(())
    }

    /// Terminate the process, e.g. because the user switched repository.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Split a reader on NUL bytes, delivering each field without copying it twice.
pub fn read_nul_fields<R: Read>(r: &mut R, f: &mut impl FnMut(&[u8])) -> io::Result<()> {
    read_delimited(r, 0, f)
}

/// Split a reader on `delimiter`, delivering each piece without buffering the
/// whole stream.
pub fn read_delimited<R: Read>(
    r: &mut R,
    delimiter: u8,
    f: &mut impl FnMut(&[u8]),
) -> io::Result<()> {
    const CHUNK: usize = 64 * 1024;
    let mut buf = Vec::with_capacity(CHUNK);
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let n = r.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        let mut rest = &chunk[..n];
        while let Some(pos) = rest.iter().position(|&b| b == delimiter) {
            if buf.is_empty() {
                f(&rest[..pos]);
            } else {
                buf.extend_from_slice(&rest[..pos]);
                f(&buf);
                buf.clear();
            }
            rest = &rest[pos + 1..];
        }
        buf.extend_from_slice(rest);
    }
    if !buf.is_empty() {
        f(&buf);
    }
    Ok(())
}

/// Same splitting rule as [`read_nul_fields`], for output already in memory.
///
/// The terminator after the final field is not treated as introducing an extra
/// empty one, but genuinely empty fields in the middle are preserved.
pub fn split_nul(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let trimmed = data.strip_suffix(&[0u8]).unwrap_or(data);
    let empty = trimmed.is_empty();
    trimmed.split(move |&b| b == 0).take(if empty { 0 } else { usize::MAX })
}
