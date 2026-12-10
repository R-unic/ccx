//! M10.0 outcome benchmark: past commits redone by `claude` and scored by their own tests, one setup against another.
//!
//! ```text
//! cargo run -p ccx-bench -- discover [--want 20]                find tasks and prove them (builds, no tokens)
//! cargo run -p ccx-bench -- add <sha,sha,..> [--constraint "..." --forbid a,b]
//! cargo run -p ccx-bench -- run --arms tools/bench/arms/handoff.json --out <dir> [--runs 1] [--tasks id,id]
//!                               [--limit N] [--judge <model>] [--minutes 45] [--claude <path>] [--account N] [--yes]
//! cargo run -p ccx-bench -- report <dir>
//! ```
//!
//! `run` spends real turns, so without `--yes` it only prints what it would do. It skips runs already in `<dir>`, so
//! after a usage limit the same command carries on.

mod proc;
mod report;
mod run;
mod sandbox;
mod score;
mod session;
mod tasks;
mod tests_run;

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Args {
    words: Vec<String>,
    options: HashMap<String, String>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut a = Args { words: Vec::new(), options: HashMap::new() };
        let mut raw = raw.peekable();
        while let Some(w) = raw.next() {
            match w.strip_prefix("--") {
                Some("yes") => {
                    a.options.insert("yes".into(), String::new());
                }
                Some(name) if ["repo", "work", "tasks-file", "want", "constraint", "forbid", "arms", "out", "runs", "tasks", "limit", "judge", "minutes", "claude", "account"].contains(&name) => {
                    let value = raw.next().ok_or_else(|| format!("--{name} needs a value"))?;
                    a.options.insert(name.into(), value);
                }
                Some(name) => return Err(format!("unknown option --{name}")),
                None => a.words.push(w),
            }
        }
        Ok(a)
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }
    fn number(&self, name: &str, default: u64) -> Result<u64, String> {
        self.get(name).map_or(Ok(default), |v| v.parse().map_err(|_| format!("--{name} is not a number")))
    }
}

fn read_records(dir: &Path) -> Vec<run::Record> {
    let text = std::fs::read_to_string(dir.join("results.jsonl")).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn real_main() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = args.get("repo").map_or_else(|| here.join("..").join(".."), PathBuf::from);
    let repo = ccx_proc::canonical_path(&repo).map_err(|e| format!("{}: {e}", repo.display()))?;
    let work = PathBuf::from(args.get("work").unwrap_or("D:/ccx-bench"));
    let tasks_file = args.get("tasks-file").map_or_else(|| here.join("tasks.json"), PathBuf::from);
    let command = args.words.first().map(String::as_str).unwrap_or_default();
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;

    match command {
        "discover" => {
            let want = args.number("want", 20)? as usize;
            let mut found = tasks::load(&tasks_file)?;
            let candidates = tasks::candidates(&repo)?;
            println!("{} candidate commits", candidates.len());
            let mut tried = 0;
            for c in candidates {
                if found.iter().filter(|t| t.steps.len() == 1).count() >= want {
                    break;
                }
                if found.iter().any(|t| t.steps.iter().any(|s| s.commit.starts_with(&c))) {
                    continue;
                }
                tried += 1;
                match tasks::validate(&repo, &work, std::slice::from_ref(&c)) {
                    Ok(t) => {
                        println!("{c} ok: {} target tests", t.targets.len());
                        found.push(t);
                        tasks::save(&tasks_file, &found)?;
                    }
                    Err(why) => println!("{c} no: {why}"),
                }
            }
            println!("{} tasks in {} ({tried} commits tried)", found.len(), tasks_file.display());
        }
        "add" => {
            let commits: Vec<String> = args.words.get(1).ok_or("add needs commits")?.split(',').map(str::to_owned).collect();
            let mut task = tasks::validate(&repo, &work, &commits)?;
            if let Some(text) = args.get("constraint") {
                let forbid = args.get("forbid").ok_or("--constraint needs --forbid")?.split(',').map(str::to_owned).collect();
                task.constraint = Some(tasks::Constraint { text: text.into(), forbid });
            }
            let mut all = tasks::load(&tasks_file)?;
            all.retain(|t| t.id != task.id);
            println!("{}: {} target tests", task.id, task.targets.len());
            all.push(task);
            tasks::save(&tasks_file, &all)?;
        }
        "run" => {
            let arms_file = args.get("arms").ok_or("run needs --arms <file.json>")?;
            let arms: Vec<run::Arm> = serde_json::from_str(&std::fs::read_to_string(arms_file).map_err(|e| format!("{arms_file}: {e}"))?).map_err(|e| format!("{arms_file}: {e}"))?;
            let out = PathBuf::from(args.get("out").ok_or("run needs --out <dir>")?);
            let mut all = tasks::load(&tasks_file)?;
            if let Some(ids) = args.get("tasks") {
                let ids: Vec<&str> = ids.split(',').collect();
                all.retain(|t| ids.contains(&t.id.as_str()));
            }
            all.truncate(args.number("limit", u64::MAX)? as usize);
            if all.is_empty() || arms.is_empty() {
                return Err("no tasks or no arms".into());
            }
            let runs = args.number("runs", 1)? as u32;
            let done = read_records(&out);
            let mut plan = Vec::new();
            for n in 0..runs {
                for (i, t) in all.iter().enumerate() {
                    // Arms swap places from task to task, so neither always runs on the warmer cache.
                    for k in 0..arms.len() {
                        let a = &arms[(k + i + n as usize) % arms.len()];
                        if !done.iter().any(|r| r.task == t.id && r.arm == a.name && r.run == n) {
                            plan.push((n, t, a));
                        }
                    }
                }
            }
            let messages: usize = plan.iter().map(|(_, t, a)| t.steps.len() + if a.between == run::Between::Continue { 0 } else { t.steps.len() - 1 }).sum();
            let judged = if args.get("judge").is_some() { plan.len() } else { 0 };
            let account = args.get("account").map(|n| n.parse::<u32>().map_err(|_| "--account is a cswap account number")).transpose()?;
            let whose = account.map_or("the account `claude` is signed in to".to_owned(), |n| format!("stored account {n} through `cswap run`"));
            println!("{} runs to do ({} already done): {} tasks x {} arms x {runs}; {messages} messages to claude and {judged} judge calls, on {whose}.", plan.len(), done.len(), all.len(), arms.len());
            if args.get("yes").is_none() {
                println!("Nothing was run. Add --yes to spend them.");
                return Ok(());
            }
            let env = run::Env {
                repo: &repo,
                work: &work,
                launch: session::Launch {
                    claude: match args.get("claude") {
                        Some(p) => PathBuf::from(p),
                        None => proc::program("claude")?,
                    },
                    pin: account.map(|n| proc::program("cswap").map(|c| (c, n))).transpose()?,
                },
                judge: args.get("judge").map(str::to_owned),
                step_limit: Duration::from_secs(60 * args.number("minutes", 45)?),
            };
            std::fs::create_dir_all(out.join("diffs")).map_err(|e| e.to_string())?;
            let mut results = std::fs::OpenOptions::new().create(true).append(true).open(out.join("results.jsonl")).map_err(|e| e.to_string())?;
            for (i, (n, t, a)) in plan.iter().enumerate() {
                println!("[{}/{}] {} {} run {n}", i + 1, plan.len(), t.id, a.name);
                let (record, diff) = run::one(&env, t, a, *n)?;
                println!("      {} ({}/{} targets, {:.0} s, ${:.2})", if record.passed { "passed" } else { "failed" }, record.targets_passed, record.targets, record.seconds, record.cost_usd);
                std::fs::write(out.join("diffs").join(format!("{}-{}-{n}.diff", t.id, a.name)), diff).map_err(|e| e.to_string())?;
                let line = serde_json::to_string(&record).map_err(|e| e.to_string())?;
                writeln!(results, "{line}").map_err(|e| e.to_string())?;
            }
            println!("\n{}", report::render(&read_records(&out)));
        }
        "report" => {
            let dir = PathBuf::from(args.words.get(1).ok_or("report needs the run folder")?);
            let records = read_records(&dir);
            if records.is_empty() {
                return Err(format!("no results in {}", dir.display()));
            }
            println!("{}", report::render(&records));
        }
        _ => return Err("commands: discover, add, run, report (see tools/bench/src/main.rs)".into()),
    }
    Ok(())
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
