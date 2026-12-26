//! Run a program hidden with a time limit, both streams into one text, killing its whole tree when time runs out.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ccx_proc::{spawn_hidden, SpawnSpec};

/// After the program exits, how long its pipes may stay open (a build server it started can hold them).
const DRAIN: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(30);

/// What a run left behind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ran {
    /// The exit code, or `None` when the deadline ended it.
    pub code: Option<i32>,
    pub output: String,
}

impl Ran {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// Run `program args` in `cwd` with `env` added, until `deadline`.
pub fn run(program: &str, args: &[String], cwd: &Path, env: &[(String, String)], deadline: Instant) -> Result<Ran, String> {
    let path = ccx_proc::resolve_program(program).unwrap_or_else(|| program.into());
    let mut spec = SpawnSpec::new(path).cwd(cwd).args(args.iter().cloned());
    for (k, v) in env {
        spec = spec.env(k, v);
    }
    let mut child = spawn_hidden(&spec).map_err(|e| format!("could not run {program}: {e}"))?;
    drop(child.stdin.take());
    let text = Arc::new(Mutex::new(Vec::<u8>::new()));
    let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
        .map(|stream| {
            let text = text.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    text.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&line);
                    line.clear();
                }
            })
        })
        .collect();
    let code = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.code();
        }
        if Instant::now() >= deadline {
            child.kill_tree();
            break None;
        }
        std::thread::sleep(POLL);
    };
    let drained = Instant::now() + DRAIN;
    while readers.iter().any(|r| !r.is_finished()) && Instant::now() < drained {
        std::thread::sleep(POLL);
    }
    let output = String::from_utf8_lossy(&text.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    Ok(Ran { code, output })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(script: &str, limit: Duration) -> Ran {
        run("cmd", &["/c".into(), script.into()], &std::env::temp_dir(), &[("CCX_PROBE".into(), "set".into())], Instant::now() + limit).unwrap()
    }

    #[test]
    fn keeps_both_streams_and_the_exit_code() {
        let r = cmd("echo out %CCX_PROBE%& echo err 1>&2& exit /b 3", Duration::from_secs(30));
        assert_eq!(r.code, Some(3));
        assert!(r.output.contains("out set") && r.output.contains("err"), "{}", r.output);
    }

    #[test]
    fn a_run_past_its_time_is_fast_to_end() {
        let t = Instant::now();
        let r = cmd("ping -n 30 127.0.0.1 >nul", Duration::from_millis(300));
        assert_eq!(r.code, None);
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    }
}
