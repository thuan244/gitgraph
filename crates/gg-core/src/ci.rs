//! Watching one GitHub Actions run, through the `gh` command line.
//!
//! This is the only part of nw-git-graph that talks to a network service, and
//! it is deliberately narrow. It does not list workflows, it does not show
//! other people's runs, and it never starts anything: it follows a single run
//! that is already going, says what each step is doing, collects the log of
//! each job as that job finishes, and then stops. The point is to be told when
//! a deploy is over, not to be a second GitHub in a window.
//!
//! There is no third-party code here, and no JSON parser. `gh` has `jq` built
//! in, so it is asked for exactly the fields wanted, joined by a separator that
//! cannot occur in them.
//!
//! # What "live" can and cannot mean
//!
//! GitHub serves no log for a job that is still running — `gh` itself says
//! "job N is still in progress; logs will be available when it is complete".
//! Step *status* does update continuously, and the log of a job that has
//! finished can be read while the rest of the run carries on. So a watcher
//! shows progress as it happens and log text job by job, which is what the API
//! actually offers.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Ask `gh` for the workflows a repository has.
pub const JQ_WORKFLOWS: &str =
    ".[] | [(.id|tostring), .name, .path, .state] | join(\"\\u001f\")";

/// Ask `gh` for a list of runs, newest first.
pub const JQ_RUNS: &str = ".[] | [(.databaseId|tostring), (.number|tostring), \
     (.workflowName // \"\"), (.headBranch // \"\"), .status, (.conclusion // \"\"), \
     (.displayTitle // \"\"), (.createdAt // \"\")] | join(\"\\u001f\")";

/// Ask `gh` for the newest run that has not finished.
///
/// A named constant so it can be run against captured JSON by `jq` in the
/// tests: this is the one part of the module that cannot be reached without an
/// account, and a typo in it would only show up in front of a user.
pub const JQ_ACTIVE_RUN: &str = "[.[] | select(.status != \"completed\")][0] // empty \
     | [(.databaseId|tostring), .status, (.conclusion // \"\"), \
        (.workflowName // \"\"), (.displayTitle // \"\"), \
        (.number|tostring), (.url // \"\")] | join(\"\\u001f\")";

/// Ask `gh` for a run, its jobs, and each job's steps, in that order.
pub const JQ_SNAPSHOT: &str = "([\"RUN\", (.databaseId|tostring), .status, (.conclusion // \"\"), \
     (.workflowName // \"\"), (.displayTitle // \"\"), (.number|tostring), \
     (.url // \"\")] | join(\"\\u001f\")), \
     (.jobs[]? | ([\"JOB\", (.databaseId|tostring), .status, \
       (.conclusion // \"\"), .name, (.startedAt // \"\"), \
       (.completedAt // \"\")] | join(\"\\u001f\")), \
      (.steps[]? | [\"STEP\", (.number|tostring), .status, \
       (.conclusion // \"\"), .name] | join(\"\\u001f\")))";

/// Field separator asked of `jq`. A unit separator cannot appear in a workflow
/// name, a step name or a URL, which a tab or a comma can.
const SEP: char = '\u{1f}';

#[derive(Debug)]
pub enum CiError {
    /// No `gh` on PATH.
    NotInstalled,
    /// `gh` is there but no account is logged in.
    NotAuthenticated,
    Spawn(io::Error),
    Failed { command: String, code: Option<i32>, stderr: String },
}

impl fmt::Display for CiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CiError::NotInstalled => write!(
                f,
                "The GitHub CLI is not installed. Install it with \
                 `sudo dnf install gh`."
            ),
            CiError::NotAuthenticated => write!(
                f,
                "The GitHub CLI is not logged in. Run `gh auth login` in a \
                 terminal, then try again."
            ),
            CiError::Spawn(e) => write!(f, "Could not run gh: {e}"),
            CiError::Failed { command, code, stderr } => {
                let code = code.map_or_else(|| "signal".to_string(), |c| c.to_string());
                write!(f, "`{command}` exited with {code}")?;
                let stderr = stderr.trim();
                if !stderr.is_empty() {
                    write!(f, ": {stderr}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for CiError {}

/// Where a run, job or step has got to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Queued,
    Running,
    Done,
}

impl Phase {
    fn parse(s: &str) -> Phase {
        match s {
            "completed" => Phase::Done,
            "in_progress" => Phase::Running,
            // queued, waiting, pending, requested, and anything new: not
            // started is not finished, and guessing "done" would end the
            // session early.
            _ => Phase::Queued,
        }
    }
}

/// How something that has finished turned out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conclusion {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    Skipped,
    ActionRequired,
    Neutral,
    StartupFailure,
    Other(String),
}

impl Conclusion {
    fn parse(s: &str) -> Option<Conclusion> {
        Some(match s {
            "" => return None,
            "success" => Conclusion::Success,
            "failure" => Conclusion::Failure,
            "cancelled" => Conclusion::Cancelled,
            "timed_out" => Conclusion::TimedOut,
            "skipped" => Conclusion::Skipped,
            "action_required" => Conclusion::ActionRequired,
            "neutral" => Conclusion::Neutral,
            "startup_failure" => Conclusion::StartupFailure,
            other => Conclusion::Other(other.to_string()),
        })
    }

    /// Whether this is a result worth interrupting someone for, and whether the
    /// interruption should be the kind that stays on screen.
    pub fn is_good(&self) -> bool {
        matches!(self, Conclusion::Success | Conclusion::Skipped | Conclusion::Neutral)
    }

    pub fn describe(&self) -> &str {
        match self {
            Conclusion::Success => "succeeded",
            Conclusion::Failure => "failed",
            Conclusion::Cancelled => "was cancelled",
            Conclusion::TimedOut => "timed out",
            Conclusion::Skipped => "was skipped",
            Conclusion::ActionRequired => "needs attention",
            Conclusion::Neutral => "finished",
            Conclusion::StartupFailure => "failed to start",
            Conclusion::Other(s) => s,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    pub number: u32,
    pub name: String,
    pub phase: Phase,
    pub conclusion: Option<Conclusion>,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub phase: Phase,
    pub conclusion: Option<Conclusion>,
    pub started_at: String,
    pub completed_at: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub id: u64,
    pub phase: Phase,
    pub conclusion: Option<Conclusion>,
    pub workflow: String,
    pub title: String,
    pub number: u64,
    pub url: String,
}

/// A run as it appears in a list: enough to name it and say how it went.
///
/// Deliberately not [`Run`]. A `Run` is built from `JQ_SNAPSHOT`, which has no
/// `headBranch` and no `createdAt`; widening `Run` to carry them would mean
/// every snapshot producing a `Run` with two fields permanently empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub id: u64,
    pub number: u64,
    pub workflow: String,
    pub branch: String,
    pub phase: Phase,
    pub conclusion: Option<Conclusion>,
    pub title: String,
    pub created_at: String,
}

impl RunSummary {
    /// How this run turned out, or where it has got to.
    pub fn state(&self) -> &str {
        match (self.phase, &self.conclusion) {
            (Phase::Done, Some(c)) => c.describe(),
            (Phase::Done, None) => "finished",
            (Phase::Running, _) => "running",
            (Phase::Queued, _) => "queued",
        }
    }
}

/// Read the output of [`JQ_RUNS`]. Split out from the call so it can be tested
/// against captured output.
pub fn parse_runs(text: &str) -> Vec<RunSummary> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(SEP).collect();
            if f.len() < 8 {
                return None;
            }
            Some(RunSummary {
                id: f[0].parse().ok()?,
                number: f[1].parse().unwrap_or(0),
                workflow: f[2].to_string(),
                branch: f[3].to_string(),
                phase: Phase::parse(f[4]),
                conclusion: Conclusion::parse(f[5]),
                title: f[6].to_string(),
                created_at: f[7].to_string(),
            })
        })
        .collect()
}

/// One reading of a run: where it is, and where each of its jobs is.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub run: Run,
    pub jobs: Vec<Job>,
}

// ---- talking to gh -------------------------------------------------------

/// `gh`, pointed at one repository.
pub struct Gh {
    repo: PathBuf,
    /// The account this repository was assigned, if any.
    account: Option<String>,
}

impl Gh {
    pub fn new(repo: impl Into<PathBuf>) -> Gh {
        let repo = repo.into();
        // Read once, here, rather than on every call: it is a git config read,
        // which is cheap, but there is no reason to do it four times a poll.
        let account = crate::git::identity::gh_account(&crate::Git::new(&repo));
        Gh { repo, account }
    }

    /// Ignore whatever the repository was assigned. Used by the account lookup
    /// itself, which must not try to authenticate as the account it is looking
    /// up.
    fn unassigned(repo: &Path) -> Gh {
        Gh { repo: repo.to_path_buf(), account: None }
    }

    /// Every account `gh` is logged in to.
    pub fn accounts(&self) -> Vec<String> {
        let out = Gh::unassigned(&self.repo)
            .command(&["auth", "status"])
            .output()
            .ok();
        let Some(out) = out else { return Vec::new() };
        // gh prints its status for humans, and the same text goes to stderr on
        // some paths, so both are read.
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        parse_accounts(&text)
    }

    /// The token for the assigned account, read out of gh's own keyring.
    ///
    /// Not `gh auth switch`: that changes which account every other program on
    /// the machine is using, which is far too much to do on someone's behalf
    /// because they opened a repository. This affects one invocation.
    fn token(&self) -> Option<String> {
        let account = self.account.as_ref()?;
        let out = Gh::unassigned(&self.repo)
            .command(&["auth", "token", "--user", account])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|t| !t.is_empty())
    }

    pub fn path(&self) -> &Path {
        &self.repo
    }

    /// Whether `gh` exists at all. Checked before anything else so the tab can
    /// stay out of the way on a machine that will never use it.
    pub fn installed() -> bool {
        Command::new("gh")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("gh");
        c.current_dir(&self.repo).args(args);
        // gh is chatty and colourful by default, and will happily stop to ask a
        // question. None of that survives being read by a program.
        c.env("NO_COLOR", "1")
            .env("CLICOLOR", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_PAGER", "cat");
        if let Some(token) = self.token() {
            c.env("GH_TOKEN", token);
        }
        c.stdin(Stdio::null());
        c
    }

    fn text(&self, args: &[&str]) -> Result<String, CiError> {
        let out = self.command(args).output().map_err(CiError::Spawn)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            if stderr.contains("gh auth login") || stderr.contains("not logged in") {
                return Err(CiError::NotAuthenticated);
            }
            return Err(CiError::Failed {
                command: format!("gh {}", args.join(" ")),
                code: out.status.code(),
                stderr,
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Whether an account is logged in. Separate from [`Gh::installed`] because
    /// the two failures need different advice.
    pub fn authenticated(&self) -> bool {
        self.command(&["auth", "status"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The newest run on `branch` that has not finished, if there is one.
    ///
    /// Only unfinished runs: the point of a session is to wait for something,
    /// and a run that is already over has nothing left to wait for.
    pub fn active_run(&self, branch: &str) -> Result<Option<Run>, CiError> {
        let text = self.text(&[
            "run",
            "list",
            "--branch",
            branch,
            "--limit",
            "20",
            "--json",
            "databaseId,status,conclusion,workflowName,displayTitle,number,url",
            "--jq",
            JQ_ACTIVE_RUN,
        ])?;
        Ok(parse_run(text.trim()))
    }

    /// The most recent runs, newest first.
    ///
    /// `branch` narrows to one branch; `None` takes the whole repository. Both
    /// are wanted: the run you are waiting for is nearly always on the branch
    /// you are standing on, and the one that just broke may not be.
    pub fn recent_runs(
        &self,
        branch: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RunSummary>, CiError> {
        let limit = limit.to_string();
        let mut args: Vec<&str> = vec!["run", "list", "--limit", &limit];
        if let Some(branch) = branch {
            args.push("--branch");
            args.push(branch);
        }
        args.extend([
            "--json",
            "databaseId,number,workflowName,headBranch,status,conclusion,displayTitle,createdAt",
            "--jq",
            JQ_RUNS,
        ]);
        Ok(parse_runs(&self.text(&args)?))
    }

    /// Where the run is now, and where each job and step is.
    pub fn snapshot(&self, run_id: u64) -> Result<Snapshot, CiError> {
        let id = run_id.to_string();
        let text = self.text(&[
            "run",
            "view",
            &id,
            "--json",
            "databaseId,status,conclusion,workflowName,displayTitle,number,url,jobs",
            "--jq",
            JQ_SNAPSHOT,
        ])?;
        parse_snapshot(&text).ok_or_else(|| CiError::Failed {
            command: format!("gh run view {id}"),
            code: None,
            stderr: "gh returned no run".to_string(),
        })
    }

    /// The log of one job. Only call this once the job has finished; GitHub
    /// serves nothing for a job still running.
    pub fn job_log(&self, job_id: u64) -> Result<String, CiError> {
        let id = job_id.to_string();
        self.text(&["run", "view", "--job", &id, "--log"])
    }
}

/// Pull the account names out of `gh auth status`.
///
/// gh has no machine-readable form of this, so its human output is read. Only
/// the shape it has committed to in its own help text is relied on — the line
/// naming an account — and anything else is ignored.
pub fn parse_accounts(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.split(" account ").nth(1) else { continue };
        let Some(name) = rest.split_whitespace().next() else { continue };
        let name = name.to_string();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

// ---- parsing -------------------------------------------------------------

fn parse_run(line: &str) -> Option<Run> {
    let f: Vec<&str> = line.split(SEP).collect();
    if f.len() < 7 || f[0].is_empty() {
        return None;
    }
    Some(Run {
        id: f[0].parse().ok()?,
        phase: Phase::parse(f[1]),
        conclusion: Conclusion::parse(f[2]),
        workflow: f[3].to_string(),
        title: f[4].to_string(),
        number: f[5].parse().unwrap_or(0),
        url: f[6].to_string(),
    })
}

/// Turn the `jq` output into a snapshot. Split out from the call so it can be
/// tested against captured output without a network or an account.
pub fn parse_snapshot(text: &str) -> Option<Snapshot> {
    let mut run = None;
    let mut jobs: Vec<Job> = Vec::new();

    for line in text.lines() {
        let f: Vec<&str> = line.split(SEP).collect();
        match f.first().copied() {
            Some("RUN") if f.len() >= 8 => {
                run = Some(Run {
                    id: f[1].parse().ok()?,
                    phase: Phase::parse(f[2]),
                    conclusion: Conclusion::parse(f[3]),
                    workflow: f[4].to_string(),
                    title: f[5].to_string(),
                    number: f[6].parse().unwrap_or(0),
                    url: f[7].to_string(),
                });
            }
            Some("JOB") if f.len() >= 7 => jobs.push(Job {
                id: f[1].parse().unwrap_or(0),
                phase: Phase::parse(f[2]),
                conclusion: Conclusion::parse(f[3]),
                name: f[4].to_string(),
                started_at: f[5].to_string(),
                completed_at: f[6].to_string(),
                steps: Vec::new(),
            }),
            // A step belongs to the job above it, which is the order jq emits.
            Some("STEP") if f.len() >= 5 => {
                if let Some(job) = jobs.last_mut() {
                    job.steps.push(Step {
                        number: f[1].parse().unwrap_or(0),
                        phase: Phase::parse(f[2]),
                        conclusion: Conclusion::parse(f[3]),
                        name: f[4].to_string(),
                    });
                }
            }
            _ => {}
        }
    }

    run.map(|run| Snapshot { run, jobs })
}

// ---- the session ---------------------------------------------------------

/// What a poll turned up.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Set once the run itself is over, whatever the outcome. Only ever on the
    /// poll that saw it end: a run already over when opened says nothing.
    pub finished: Option<Conclusion>,
}

/// One watch of one run, from the moment the user asks for it until the run
/// ends.
///
/// Deliberately a plain state machine over snapshots handed to it: everything
/// that decides when to stop, and when a log became readable, is testable
/// without gh, a network, or an account.
pub struct Session {
    run: Run,
    jobs: Vec<Job>,
    logs: HashMap<u64, String>,
    /// Jobs whose log has been asked for, so a slow fetch is not started twice.
    requested: Vec<u64>,
    finished: Option<Conclusion>,
}

impl Session {
    /// Follow a run.
    ///
    /// A run that is *already* over when it is opened counts as finished from
    /// the start and is never announced. Reading yesterday's failed deploy must
    /// not put "deploy failed" on the desktop as though it had just happened.
    pub fn new(run: Run) -> Session {
        let finished = (run.phase == Phase::Done)
            .then(|| run.conclusion.clone().unwrap_or(Conclusion::Neutral));
        Session { run, jobs: Vec::new(), logs: HashMap::new(), requested: Vec::new(), finished }
    }

    /// Whether this run was over before it was opened, so nothing about it is
    /// worth interrupting anyone for.
    pub fn was_over_when_opened(&self) -> bool {
        self.jobs.is_empty() && self.finished.is_some()
    }

    pub fn run(&self) -> &Run {
        &self.run
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn log(&self, job_id: u64) -> Option<&str> {
        self.logs.get(&job_id).map(String::as_str)
    }

    pub fn finished(&self) -> Option<&Conclusion> {
        self.finished.as_ref()
    }

    /// Take a fresh reading.
    ///
    /// Returns the jobs whose logs have become readable since the last one, and
    /// the outcome if the run is over. A run counts as over on *any* terminal
    /// conclusion, not only success: a failed deploy is the case where being
    /// told matters most, and waiting for a success that will never come would
    /// poll until the window closed.
    pub fn apply(&mut self, snapshot: Snapshot) -> Progress {
        let mut progress = Progress::default();
        self.run = snapshot.run;
        self.jobs = snapshot.jobs;

        if self.run.phase == Phase::Done && self.finished.is_none() {
            // A completed run with no conclusion should not happen, but calling
            // it neutral ends the session rather than polling for ever.
            let outcome = self.run.conclusion.clone().unwrap_or(Conclusion::Neutral);
            self.finished = Some(outcome.clone());
            progress.finished = Some(outcome);
        }

        progress
    }

    /// Claim the job's log for fetching, once.
    ///
    /// Logs are read when someone looks at them rather than downloaded wholesale
    /// as jobs finish: a run with ten jobs is several megabytes, and a person
    /// reading why a deploy broke wants one of them.
    pub fn request_log(&mut self, job_id: u64) -> bool {
        let job_is_over =
            self.jobs.iter().any(|j| j.id == job_id && j.phase == Phase::Done);
        if !job_is_over || self.logs.contains_key(&job_id) || self.requested.contains(&job_id) {
            return false;
        }
        self.requested.push(job_id);
        true
    }

    pub fn store_log(&mut self, job_id: u64, text: String) {
        self.logs.insert(job_id, text);
    }

    /// Total log text held, for reporting what the session costs.
    pub fn log_bytes(&self) -> usize {
        self.logs.values().map(String::len).sum()
    }
}

// ---- triggering a workflow ----------------------------------------------
//
// The one thing in this module that writes. A dispatch starts a deploy, so
// everything here is explicit: the workflow is named, the ref is named, and
// each input the workflow declares is asked for by its own description rather
// than typed into a free-form box.

/// A workflow as `gh workflow list` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub active: bool,
}

/// One `workflow_dispatch` input, as the workflow file declares it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Input {
    pub name: String,
    pub description: String,
    pub default: String,
    pub required: bool,
    /// Present for `type: choice`, in the order the file lists them.
    pub options: Vec<String>,
    pub boolean: bool,
}

/// What a workflow file says about being run by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatch {
    /// The file has no `workflow_dispatch` trigger; it cannot be run by hand.
    Unsupported,
    /// It can be run, and these are the inputs it declares.
    Inputs(Vec<Input>),
    /// It can be run and declares inputs, but they are written in a shape this
    /// reader does not understand. Better to say so than to dispatch a deploy
    /// with fields silently missing.
    Unreadable,
}

/// Read the `workflow_dispatch` trigger out of a workflow file.
///
/// A targeted reader, not a YAML parser: it follows indentation from `on:` to
/// `workflow_dispatch:` to `inputs:` and no further. Anything it does not
/// recognise becomes [`Dispatch::Unreadable`], which the caller is expected to
/// report rather than paper over.
pub fn parse_dispatch(yaml: &str) -> Dispatch {
    let lines: Vec<&str> = yaml.lines().collect();

    // `on: workflow_dispatch` or `on: [push, workflow_dispatch]`, which cannot
    // carry inputs.
    for line in lines.iter().filter(|l| indent_of(l) == 0) {
        let t = strip_comment(line);
        let key = t.trim_start();
        if let Some(rest) = key.strip_prefix("on:").or_else(|| key.strip_prefix("\"on\":")) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return if rest.contains("workflow_dispatch") {
                    Dispatch::Inputs(Vec::new())
                } else {
                    Dispatch::Unsupported
                };
            }
        }
    }

    let Some(dispatch_at) = lines.iter().position(|l| {
        let t = strip_comment(l);
        t.trim() == "workflow_dispatch:" || t.trim() == "workflow_dispatch:{}"
    }) else {
        return Dispatch::Unsupported;
    };
    let dispatch_indent = indent_of(lines[dispatch_at]);

    // The body of workflow_dispatch, if any.
    let body: Vec<(usize, &str)> = lines[dispatch_at + 1..]
        .iter()
        .take_while(|l| blank(l) || indent_of(l) > dispatch_indent)
        .enumerate()
        .map(|(i, l)| (dispatch_at + 1 + i, *l))
        .collect();

    let mut inputs_at = None;
    for (at, line) in &body {
        let trimmed = strip_comment(line).trim();
        let Some(rest) = trimmed.strip_prefix("inputs:") else { continue };
        // `inputs: { tag: ... }` on one line. Reading that properly needs a
        // real YAML parser; guessing would mean dispatching a deploy with
        // fields silently missing.
        if !rest.trim().is_empty() {
            return Dispatch::Unreadable;
        }
        inputs_at = Some(*at);
        break;
    }
    let Some(inputs_at) = inputs_at else {
        // Dispatchable with nothing to fill in.
        return Dispatch::Inputs(Vec::new());
    };
    let inputs_indent = indent_of(lines[inputs_at]);

    let mut inputs: Vec<Input> = Vec::new();
    let mut i = inputs_at + 1;
    let mut name_indent = None;
    while i < lines.len() {
        let line = lines[i];
        if blank(line) {
            i += 1;
            continue;
        }
        let ind = indent_of(line);
        if ind <= inputs_indent {
            break;
        }
        let text = strip_comment(line);
        let trimmed = text.trim();

        // A new input name, at the first depth seen inside `inputs:`.
        if *name_indent.get_or_insert(ind) == ind {
            let Some(name) = trimmed.strip_suffix(':') else {
                return Dispatch::Unreadable;
            };
            if name.is_empty() || name.contains(' ') {
                return Dispatch::Unreadable;
            }
            inputs.push(Input { name: unquote(name), ..Input::default() });
            i += 1;
            continue;
        }

        let Some(input) = inputs.last_mut() else { return Dispatch::Unreadable };
        // A `- item` under `options:`.
        if let Some(item) = trimmed.strip_prefix("- ") {
            input.options.push(unquote(item.trim()));
            i += 1;
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            return Dispatch::Unreadable;
        };
        let value = unquote(value.trim());
        match key.trim() {
            "description" => input.description = value,
            "default" => input.default = value,
            "required" => input.required = value == "true",
            "type" => input.boolean = value == "boolean",
            "options" => {}
            _ => {}
        }
        i += 1;
    }

    Dispatch::Inputs(inputs)
}

fn blank(line: &str) -> bool {
    strip_comment(line).trim().is_empty()
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Drop a trailing `# comment`, but not a `#` inside quotes.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let (mut single, mut double) = (false, false);
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            // Only a comment when it starts a word.
            b'#' if !single && !double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                return &line[..i];
            }
            _ => {}
        }
    }
    line
}

fn unquote(text: &str) -> String {
    let t = text.trim();
    for q in ['"', '\''] {
        if t.len() >= 2 && t.starts_with(q) && t.ends_with(q) {
            return t[1..t.len() - 1].to_string();
        }
    }
    t.to_string()
}

impl Gh {
    /// Every workflow the repository has.
    pub fn workflows(&self) -> Result<Vec<Workflow>, CiError> {
        let text = self.text(&[
            "workflow",
            "list",
            "--all",
            "--json",
            "id,name,path,state",
            "--jq",
            JQ_WORKFLOWS,
        ])?;
        Ok(text
            .lines()
            .filter_map(|line| {
                let f: Vec<&str> = line.split(SEP).collect();
                if f.len() < 4 {
                    return None;
                }
                Some(Workflow {
                    id: f[0].parse().ok()?,
                    name: f[1].to_string(),
                    path: f[2].to_string(),
                    active: f[3] == "active",
                })
            })
            .collect())
    }

    /// The workflow file itself, so its inputs can be read.
    pub fn workflow_dispatch(&self, workflow_id: u64) -> Result<Dispatch, CiError> {
        let id = workflow_id.to_string();
        Ok(parse_dispatch(&self.text(&["workflow", "view", &id, "--yaml"])?))
    }

    /// The newest run of one workflow, whatever its state.
    ///
    /// Used to tell a run that has just been asked for from the ones that were
    /// already there: GitHub does not say which run a dispatch created.
    pub fn latest_run_id(&self, workflow_id: u64) -> Result<Option<u64>, CiError> {
        let id = workflow_id.to_string();
        let text = self.text(&[
            "run",
            "list",
            "--workflow",
            &id,
            "--limit",
            "1",
            "--json",
            "databaseId",
            "--jq",
            ".[0].databaseId // empty",
        ])?;
        Ok(text.trim().parse().ok())
    }

    /// Ask GitHub to run a workflow.
    ///
    /// `git_ref` is the branch or tag holding the workflow file; the inputs are
    /// whatever that file declares.
    pub fn dispatch(
        &self,
        workflow_id: u64,
        git_ref: &str,
        inputs: &[(String, String)],
    ) -> Result<(), CiError> {
        let id = workflow_id.to_string();
        let mut args: Vec<String> =
            vec!["workflow".into(), "run".into(), id, "--ref".into(), git_ref.into()];
        for (key, value) in inputs {
            args.push("-f".into());
            args.push(format!("{key}={value}"));
        }
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        self.text(&borrowed).map(|_| ())
    }
}
