//! The Actions watcher, tested without a network, an account, or gh.
//!
//! Everything here works on snapshots handed to the session by hand, which is
//! the point of keeping the decisions out of the code that talks to gh.

use gg_core::ci::{Conclusion, Phase, Session, Snapshot, parse_runs, parse_snapshot};

const US: char = '\u{1f}';

/// Build the line shape `gh --jq` produces, so the tests exercise the real
/// parser rather than a convenient stand-in.
fn line(fields: &[&str]) -> String {
    fields.join(&US.to_string())
}

fn snapshot(run_status: &str, run_conclusion: &str, jobs: &[(&str, &str, &str)]) -> Snapshot {
    let mut out = vec![line(&[
        "RUN",
        "42",
        run_status,
        run_conclusion,
        "Deploy",
        "fix(deploy): env_get",
        "77",
        "https://github.com/o/r/actions/runs/42",
    ])];
    for (i, (name, status, conclusion)) in jobs.iter().enumerate() {
        out.push(line(&[
            "JOB",
            &(100 + i).to_string(),
            status,
            conclusion,
            name,
            "2026-08-22T10:00:00Z",
            "",
        ]));
        out.push(line(&["STEP", "1", status, conclusion, "Set up job"]));
    }
    parse_snapshot(&out.join("\n")).expect("snapshot parses")
}

#[test]
fn parses_a_run_with_its_jobs_and_steps() {
    let snap = snapshot(
        "in_progress",
        "",
        &[("build", "completed", "success"), ("deploy", "in_progress", "")],
    );

    assert_eq!(snap.run.id, 42);
    assert_eq!(snap.run.phase, Phase::Running);
    assert_eq!(snap.run.conclusion, None);
    assert_eq!(snap.run.workflow, "Deploy");
    assert_eq!(snap.run.number, 77);

    assert_eq!(snap.jobs.len(), 2);
    assert_eq!(snap.jobs[0].name, "build");
    assert_eq!(snap.jobs[0].phase, Phase::Done);
    assert_eq!(snap.jobs[0].conclusion, Some(Conclusion::Success));
    assert_eq!(snap.jobs[1].name, "deploy");
    assert_eq!(snap.jobs[1].phase, Phase::Running);

    // Steps belong to the job they follow, not to the first or the last.
    assert_eq!(snap.jobs[0].steps.len(), 1);
    assert_eq!(snap.jobs[1].steps.len(), 1);
    assert_eq!(snap.jobs[1].steps[0].phase, Phase::Running);
}

#[test]
fn a_name_containing_a_tab_or_a_comma_survives() {
    // Why the separator is a unit separator and not something typeable.
    let text = line(&[
        "RUN",
        "1",
        "completed",
        "success",
        "Build, test\tand ship",
        "a\tb, c",
        "3",
        "https://x/y",
    ]);
    let snap = parse_snapshot(&text).expect("parses");
    assert_eq!(snap.run.workflow, "Build, test\tand ship");
    assert_eq!(snap.run.title, "a\tb, c");
}

#[test]
fn a_log_is_claimed_once_and_only_for_a_job_that_has_finished() {
    let mut session = Session::new(snapshot("in_progress", "", &[]).run);
    session.apply(snapshot(
        "in_progress",
        "",
        &[("build", "in_progress", ""), ("deploy", "queued", "")],
    ));

    // Nothing has finished, so there is no log to fetch for either of them.
    assert!(!session.request_log(100), "a running job has no log yet");
    assert!(!session.request_log(101), "nor does a queued one");
    assert!(!session.request_log(999), "nor does a job that does not exist");

    session.apply(snapshot(
        "in_progress",
        "",
        &[("build", "completed", "success"), ("deploy", "in_progress", "")],
    ));
    assert!(session.request_log(100), "build has finished, so its log can be read");
    // Claiming twice would start a second download of the same thing.
    assert!(!session.request_log(100));

    session.store_log(100, "output".to_string());
    assert_eq!(session.log(100), Some("output"));
    assert!(!session.request_log(100), "already held");
}

#[test]
fn the_session_ends_on_failure_not_only_on_success() {
    // The case that matters most: waiting only for "success" would poll for
    // ever and never tell anyone the deploy broke.
    for (conclusion, expected) in [
        ("success", Conclusion::Success),
        ("failure", Conclusion::Failure),
        ("cancelled", Conclusion::Cancelled),
        ("timed_out", Conclusion::TimedOut),
        ("startup_failure", Conclusion::StartupFailure),
        ("action_required", Conclusion::ActionRequired),
    ] {
        let mut session = Session::new(snapshot("in_progress", "", &[]).run);
        session.apply(snapshot("in_progress", "", &[("deploy", "in_progress", "")]));

        let p = session.apply(snapshot(
            "completed",
            conclusion,
            &[("deploy", "completed", conclusion)],
        ));
        assert_eq!(
            p.finished,
            Some(expected.clone()),
            "a run concluding {conclusion} must end the session"
        );
        assert_eq!(session.finished(), Some(&expected));
    }
}

#[test]
fn only_success_like_outcomes_are_reported_as_good() {
    assert!(Conclusion::Success.is_good());
    assert!(Conclusion::Skipped.is_good());
    assert!(!Conclusion::Failure.is_good());
    assert!(!Conclusion::Cancelled.is_good());
    assert!(!Conclusion::TimedOut.is_good());
    assert!(!Conclusion::StartupFailure.is_good());
    assert!(!Conclusion::ActionRequired.is_good());
}

#[test]
fn a_completed_run_with_no_conclusion_still_ends_the_session() {
    let mut session = Session::new(snapshot("in_progress", "", &[]).run);
    let p = session.apply(snapshot("completed", "", &[]));
    assert_eq!(p.finished, Some(Conclusion::Neutral));
}

#[test]
fn the_session_reports_only_one_ending() {
    let mut session = Session::new(snapshot("in_progress", "", &[]).run);
    let first = session.apply(snapshot("completed", "success", &[]));
    assert_eq!(first.finished, Some(Conclusion::Success));

    // A late poll landing after the run ended must not notify a second time.
    let second = session.apply(snapshot("completed", "success", &[]));
    assert_eq!(second.finished, None);
}

#[test]
fn an_unknown_status_counts_as_not_finished() {
    // GitHub adds statuses; treating one we do not know as "done" would end a
    // session early and send the wrong notification.
    let snap = snapshot("waiting", "", &[("deploy", "requested", "")]);
    assert_eq!(snap.run.phase, Phase::Queued);
    assert_eq!(snap.jobs[0].phase, Phase::Queued);

    let mut session = Session::new(snap.run.clone());
    assert_eq!(session.apply(snap).finished, None);
}

#[test]
fn logs_are_held_per_job_and_counted() {
    let mut session = Session::new(snapshot("in_progress", "", &[]).run);
    session.apply(snapshot("in_progress", "", &[("build", "completed", "success")]));
    session.store_log(100, "hello".to_string());

    assert_eq!(session.log(100), Some("hello"));
    assert_eq!(session.log(999), None);
    assert_eq!(session.log_bytes(), 5);
}

#[test]
fn garbage_is_rejected_rather_than_half_parsed() {
    assert!(parse_snapshot("").is_none());
    assert!(parse_snapshot("not a run at all").is_none());
    // Jobs with no run line have nothing to belong to.
    assert!(parse_snapshot(&line(&["JOB", "1", "completed", "success", "x", "", ""])).is_none());
}

// ---- the jq programs -----------------------------------------------------
//
// These run inside gh, against a service no test can reach. Running them here
// with jq over captured responses is the only way a typo in them gets caught
// before a user sees it. Skipped, loudly, where jq is not installed.

fn jq(filter: &str, fixture: &str) -> Option<String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    let out = std::process::Command::new("jq")
        .args(["-r", filter, &format!("{path}{fixture}")])
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "jq rejected the filter: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn the_active_run_filter_picks_the_unfinished_run() {
    let Some(text) = jq(gg_core::ci::JQ_ACTIVE_RUN, "gh_run_list.json") else {
        eprintln!("skipped: jq is not installed");
        return;
    };

    // One line, and it is the run still going — not the newer finished one.
    assert_eq!(text.lines().count(), 1, "got: {text:?}");
    let fields: Vec<&str> = text.trim().split(US).collect();
    assert_eq!(fields[0], "32582721400");
    assert_eq!(fields[1], "in_progress");
    assert_eq!(fields[2], "", "a null conclusion must come through as empty");
    assert_eq!(fields[3], "Deploy");
    assert_eq!(fields[5], "77");
}

#[test]
fn the_snapshot_filter_feeds_the_parser() {
    let Some(text) = jq(gg_core::ci::JQ_SNAPSHOT, "gh_run_view.json") else {
        eprintln!("skipped: jq is not installed");
        return;
    };

    // The real end-to-end check: what jq emits is what the parser reads.
    let snap = parse_snapshot(&text).expect("jq output parses");
    assert_eq!(snap.run.id, 42);
    assert_eq!(snap.run.phase, Phase::Running);
    assert_eq!(snap.run.workflow, "Deploy");
    assert_eq!(snap.run.number, 77);

    assert_eq!(snap.jobs.len(), 2);
    assert_eq!(snap.jobs[0].name, "build");
    assert_eq!(snap.jobs[0].conclusion, Some(Conclusion::Success));
    assert_eq!(snap.jobs[0].completed_at, "2026-08-22T10:01:18Z");
    assert_eq!(snap.jobs[0].steps.len(), 2);
    assert_eq!(snap.jobs[0].steps[1].name, "docker build");

    assert_eq!(snap.jobs[1].name, "deploy prod");
    assert_eq!(snap.jobs[1].phase, Phase::Running);
    // completedAt is null while it runs, and must not become the string "null".
    assert_eq!(snap.jobs[1].completed_at, "");
    assert_eq!(snap.jobs[1].steps.len(), 1);
}

// ---- reading a workflow's dispatch inputs --------------------------------

use gg_core::ci::{Dispatch, Input, parse_dispatch};

#[test]
fn reads_the_inputs_of_a_real_workflow() {
    // The actual deploy workflow this was built for, captured with
    // `gh workflow view --yaml`.
    let yaml = include_str!("fixtures/deploy_prod.yml");
    let Dispatch::Inputs(inputs) = parse_dispatch(yaml) else {
        panic!("deploy-prod.yml can be run by hand");
    };

    assert_eq!(inputs.len(), 1, "got {inputs:?}");
    assert_eq!(inputs[0].name, "image_tag");
    assert_eq!(
        inputs[0].description,
        "Tag có sẵn để deploy lại (bỏ trống = build từ commit hiện tại)",
        "the description survives its accents, its brackets and its equals sign"
    );
    assert!(!inputs[0].required);
    assert!(inputs[0].default.is_empty());
}

#[test]
fn a_workflow_with_no_dispatch_trigger_cannot_be_run_by_hand() {
    let yaml = "name: CI\non:\n  push:\n    branches: [main]\njobs:\n  a:\n    runs-on: x\n";
    assert_eq!(parse_dispatch(yaml), Dispatch::Unsupported);
}

#[test]
fn the_short_forms_of_on_are_understood() {
    assert_eq!(parse_dispatch("on: workflow_dispatch\njobs: {}\n"), Dispatch::Inputs(vec![]));
    assert_eq!(
        parse_dispatch("on: [push, workflow_dispatch]\njobs: {}\n"),
        Dispatch::Inputs(vec![])
    );
    assert_eq!(parse_dispatch("on: [push]\njobs: {}\n"), Dispatch::Unsupported);
    // GitHub's own docs quote it, because YAML reads a bare `on` as true.
    assert_eq!(parse_dispatch("\"on\": workflow_dispatch\n"), Dispatch::Inputs(vec![]));
}

#[test]
fn dispatch_with_nothing_to_fill_in() {
    let yaml = "on:\n  workflow_dispatch:\njobs:\n  a:\n    runs-on: x\n";
    assert_eq!(parse_dispatch(yaml), Dispatch::Inputs(vec![]));
}

#[test]
fn reads_every_kind_of_input() {
    let yaml = "\
on:
  workflow_dispatch:
    inputs:
      tag:
        description: 'Which build'
        required: true
        default: latest
      env:
        description: Where to put it
        type: choice
        options:
          - staging
          - production
      dry_run:
        description: \"Pretend only\"
        type: boolean
        default: false
jobs:
  a:
    runs-on: x
";
    let Dispatch::Inputs(inputs) = parse_dispatch(yaml) else { panic!("dispatchable") };
    assert_eq!(inputs.len(), 3);

    assert_eq!(
        inputs[0],
        Input {
            name: "tag".into(),
            description: "Which build".into(),
            default: "latest".into(),
            required: true,
            ..Input::default()
        }
    );
    assert_eq!(inputs[1].name, "env");
    assert_eq!(inputs[1].options, vec!["staging", "production"]);
    assert!(inputs[2].boolean);
    assert_eq!(inputs[2].default, "false");
}

#[test]
fn a_hash_inside_a_description_is_not_a_comment() {
    let yaml = "\
on:
  workflow_dispatch:
    inputs:
      ref:
        description: \"Commit #sha to deploy\"  # which one
        required: false
";
    let Dispatch::Inputs(inputs) = parse_dispatch(yaml) else { panic!("dispatchable") };
    assert_eq!(inputs[0].description, "Commit #sha to deploy");
}

#[test]
fn a_colon_inside_a_description_survives() {
    let yaml = "\
on:
  workflow_dispatch:
    inputs:
      note:
        description: \"Deploy: production only\"
";
    let Dispatch::Inputs(inputs) = parse_dispatch(yaml) else { panic!("dispatchable") };
    assert_eq!(inputs[0].description, "Deploy: production only");
}

#[test]
fn inputs_written_in_a_shape_this_reader_does_not_know_are_reported_as_such() {
    // Flow style. Rather than dispatch a deploy with fields quietly missing,
    // the caller is told the file could not be read.
    let yaml = "\
on:
  workflow_dispatch:
    inputs: { tag: { description: x } }
";
    assert_eq!(parse_dispatch(yaml), Dispatch::Unreadable);
}


// ---- opening a run that is already over ---------------------------------

#[test]
fn a_run_already_over_when_opened_is_never_announced() {
    // The case this guards: reading yesterday's failed deploy out of the recent
    // list must not put "deploy failed" on the desktop as though it had just
    // happened. That is a false alarm from the one feature whose whole job is
    // to be trusted when it interrupts you.
    let finished = snapshot("completed", "failure", &[("deploy", "completed", "failure")]);
    let mut session = Session::new(finished.run.clone());

    assert_eq!(session.finished(), Some(&Conclusion::Failure), "it knows how it went");
    assert!(session.was_over_when_opened());

    let progress = session.apply(finished);
    assert_eq!(progress.finished, None, "but there is nothing to announce");
    assert_eq!(session.finished(), Some(&Conclusion::Failure));
}

#[test]
fn a_run_that_ends_while_being_watched_is_announced_once() {
    let mut session = Session::new(snapshot("in_progress", "", &[]).run);
    assert!(!session.was_over_when_opened());

    let still = session.apply(snapshot("in_progress", "", &[("deploy", "in_progress", "")]));
    assert_eq!(still.finished, None);

    let ended = session.apply(snapshot(
        "completed",
        "failure",
        &[("deploy", "completed", "failure")],
    ));
    assert_eq!(ended.finished, Some(Conclusion::Failure), "the transition is the news");

    let again = session.apply(snapshot(
        "completed",
        "failure",
        &[("deploy", "completed", "failure")],
    ));
    assert_eq!(again.finished, None, "a late poll must not announce it twice");
}

// ---- the recent-runs list ------------------------------------------------

#[test]
fn reads_a_list_of_runs() {
    let text = [
        line(&["1", "3079", "CI", "develop", "completed", "failure", "fix: x", "2026-08-25T05:48:27Z"]),
        line(&["2", "460", "Build & Deploy PROD", "main", "in_progress", "", "deploy", "2026-08-25T04:56:40Z"]),
    ]
    .join("\n");

    let runs = parse_runs(&text);
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].id, 1);
    assert_eq!(runs[0].number, 3079);
    assert_eq!(runs[0].branch, "develop");
    assert_eq!(runs[0].conclusion, Some(Conclusion::Failure));
    assert_eq!(runs[0].state(), "failed");
    assert_eq!(runs[1].workflow, "Build & Deploy PROD", "an ampersand is not a separator");
    assert_eq!(runs[1].phase, Phase::Running);
    assert_eq!(runs[1].state(), "running");
}

#[test]
fn a_malformed_run_line_is_dropped_rather_than_half_read() {
    assert!(parse_runs("").is_empty());
    assert!(parse_runs("nonsense").is_empty());
    assert!(parse_runs(&line(&["1", "2", "CI"])).is_empty(), "too few fields");
}

#[test]
fn the_run_list_filter_feeds_the_parser() {
    // Same end-to-end check as the snapshot filter: jq's real output, read by
    // the real parser, over a response captured from GitHub.
    let Some(text) = jq(gg_core::ci::JQ_RUNS, "gh_runs.json") else {
        eprintln!("skipped: jq is not installed");
        return;
    };

    let runs = parse_runs(&text);
    assert_eq!(runs.len(), 4, "got {runs:?}");
    assert_eq!(runs[0].number, 3079);
    assert_eq!(runs[0].workflow, "CI");
    assert_eq!(runs[0].branch, "develop");
    assert_eq!(runs[0].phase, Phase::Done);
    assert_eq!(runs[0].conclusion, Some(Conclusion::Failure));
    assert!(runs[0].created_at.starts_with("2026-"));
    // The workflow name with an ampersand in it survives the round trip.
    assert!(runs.iter().any(|r| r.workflow == "Build & Deploy PROD"));
}

// ---- gh accounts ---------------------------------------------------------

use gg_core::ci::parse_accounts;

#[test]
fn reads_the_accounts_out_of_gh_auth_status() {
    // Captured verbatim from `gh auth status` on the machine this was built for.
    let one = "github.com\n  \u{2713} Logged in to github.com account newwayrealty (keyring)\n  \
               - Active account: true\n  - Git operations protocol: ssh\n  \
               - Token: gho_************************************\n  \
               - Token scopes: 'gist', 'read:org', 'repo'\n";
    assert_eq!(parse_accounts(one), vec!["newwayrealty"]);

    // Two accounts on one host, which is the case this feature exists for.
    let two = "github.com\n  \u{2713} Logged in to github.com account newwayrealty (keyring)\n  \
               - Active account: true\n  \u{2713} Logged in to github.com account thuan244 (keyring)\n  \
               - Active account: false\n";
    assert_eq!(parse_accounts(two), vec!["newwayrealty", "thuan244"]);
}

#[test]
fn says_nothing_rather_than_guessing_when_gh_is_not_logged_in() {
    let none = "You are not logged into any GitHub hosts. To log in, run: gh auth login\n";
    assert!(parse_accounts(none).is_empty());
    assert!(parse_accounts("").is_empty());
    // A duplicate line must not produce the account twice in the picker.
    let repeated = "  \u{2713} Logged in to github.com account bob (keyring)\n                      \u{2713} Logged in to github.com account bob (oauth_token)\n";
    assert_eq!(parse_accounts(repeated), vec!["bob"]);

    // The name has to be preceded by the word "account" with a space before it,
    // as gh writes it; a line that merely contains the word does not count.
    assert!(parse_accounts("account bob\n").is_empty());
}

#[test]
fn finds_the_account_actually_logged_in_here() {
    // Not a fixture: whatever gh really reports on this machine. Skipped where
    // gh is absent so the suite still runs.
    if !gg_core::ci::Gh::installed() {
        eprintln!("skipped: gh is not installed");
        return;
    }
    let gh = gg_core::ci::Gh::new(env!("CARGO_MANIFEST_DIR"));
    if !gh.authenticated() {
        eprintln!("skipped: gh is not logged in");
        return;
    }
    assert!(!gh.accounts().is_empty(), "logged in, so at least one account must be listed");
}
