//! Exercise the real gh path against a real repository.
//! Run: cargo run --release -p gg-app --example ci_probe -- <repo> [branch]

use gg_core::ci::{Gh, Phase, Session};

fn main() {
    let mut args = std::env::args().skip(1);
    let repo = args.next().expect("usage: ci_probe <repo> [branch]");
    let branch = args.next().unwrap_or_else(|| "develop".to_string());

    let gh = Gh::new(&repo);
    println!("installed      = {}", Gh::installed());
    println!("authenticated  = {}", gh.authenticated());

    match gh.active_run(&branch) {
        Err(e) => println!("active_run     = ERROR {e}"),
        Ok(None) => println!("active_run     = nothing running on {branch}"),
        Ok(Some(run)) => {
            println!("active_run     = #{} {} [{:?}] {}", run.number, run.workflow, run.phase, run.url);
            follow(&gh, run);
            return;
        }
    }

    // Nothing running: prove the snapshot and log paths on the newest run there
    // is, which is the same code the session uses.
    let id = std::process::Command::new("gh")
        .current_dir(&repo)
        .args(["run", "list", "--branch", &branch, "--limit", "1", "--json", "databaseId",
               "--jq", ".[0].databaseId"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok());
    let Some(id) = id else {
        println!("no runs at all on {branch}");
        return;
    };
    println!("\nfalling back to the newest finished run {id}");
    match gh.snapshot(id) {
        Err(e) => println!("snapshot       = ERROR {e}"),
        Ok(snap) => {
            let mut session = Session::new(snap.run.clone());
            let progress = session.apply(snap);
            report(&session);
            println!("logs_ready     = {:?}", progress.logs_ready);
            println!("finished       = {:?}", progress.finished);
            if let Some(&job) = progress.logs_ready.first() {
                match gh.job_log(job) {
                    Err(e) => println!("job_log({job})  = ERROR {e}"),
                    Ok(text) => {
                        println!("job_log({job})  = {} bytes, last 3 lines:", text.len());
                        for l in text.lines().rev().take(3).collect::<Vec<_>>().iter().rev() {
                            println!("    {}", &l[..l.len().min(140)]);
                        }
                    }
                }
            }
        }
    }
}

fn follow(gh: &Gh, run: gg_core::ci::Run) {
    let id = run.id;
    let watch = std::env::var("WATCH").is_ok();
    let mut session = Session::new(run);

    for round in 0..if watch { 240 } else { 1 } {
        let snap = match gh.snapshot(id) {
            Ok(s) => s,
            Err(e) => {
                println!("[{round}] snapshot ERROR {e}");
                break;
            }
        };
        let progress = session.apply(snap);
        if round == 0 || !progress.logs_ready.is_empty() || progress.finished.is_some() {
            println!("--- poll {round} ---");
            report(&session);
        }
        for job in &progress.logs_ready {
            match gh.job_log(*job) {
                Ok(text) => println!("  log ready: job {job}, {} bytes", text.len()),
                Err(e) => println!("  log ready: job {job}, ERROR {e}"),
            }
        }
        if let Some(outcome) = progress.finished {
            println!("FINISHED: {:?} (is_good={})", outcome, outcome.is_good());
            println!("this is where the app sends the notification");
            return;
        }
        if !watch {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(15));
    }
    println!("gave up waiting");
}

fn report(session: &Session) {
    for job in session.jobs() {
        let mark = match (job.phase, job.conclusion.as_ref()) {
            (Phase::Done, Some(c)) if c.is_good() => "ok  ",
            (Phase::Done, Some(_)) => "FAIL",
            (Phase::Running, _) => ">>  ",
            _ => "..  ",
        };
        println!("  {mark} {:<28} {} steps", job.name, job.steps.len());
        for step in job.steps.iter().take(3) {
            println!("        {:?} {}", step.phase, step.name);
        }
    }
}
