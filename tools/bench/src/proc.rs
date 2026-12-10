//! Hidden child processes with a time limit, and the `git` calls the benchmark makes.

use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use ccx_proc::{resolve_program, spawn_hidden, SpawnSpec};

pub struct Output {
    pub ok: bool,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// Run to completion, feeding `input`, killing the whole tree after `limit`.
pub fn run(spec: &SpawnSpec, input: &str, limit: Duration) -> Result<Output, String> {
    let mut child = spawn_hidden(spec).map_err(|e| format!("{}: {e}", spec.program.display()))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let input = input.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = r.read_to_end(&mut all);
            all
        })
    };
    let out = drain(Box::new(child.stdout.take().ok_or("no stdout")?));
    let err = drain(Box::new(child.stderr.take().ok_or("no stderr")?));
    let start = Instant::now();
    let (mut ok, mut timed_out) = (false, false);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            ok = status.success();
            break;
        }
        if start.elapsed() > limit {
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    // Also ends anything the child left running, which would otherwise hold the pipes open.
    child.kill_tree();
    let _ = writer.join();
    Ok(Output { ok, timed_out, stdout: out.join().unwrap_or_default(), stderr: String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned() })
}

pub fn program(name: &str) -> Result<std::path::PathBuf, String> {
    resolve_program(name).ok_or_else(|| format!("{name} is not on PATH"))
}

/// `git` in `dir`, returning stdout as bytes, or git's error.
pub fn git_bytes(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<Vec<u8>, String> {
    let mut spec = SpawnSpec::new(program("git")?).cwd(dir).args(["-c", "core.quotepath=false"]).args(args);
    for (k, v) in env {
        spec = spec.env(*k, v.as_os_str());
    }
    let o = run(&spec, "", Duration::from_secs(600))?;
    if o.ok {
        Ok(o.stdout)
    } else {
        Err(format!("git {}: {}", args.join(" "), o.stderr.trim()))
    }
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_bytes(dir, args, &[]).map(|b| String::from_utf8_lossy(&b).into_owned())
}
