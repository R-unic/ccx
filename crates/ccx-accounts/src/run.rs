//! Running `cswap` as a hidden child and capturing its output.

use crate::model::{parse_list, parse_status, Account, AccountList};
use ccx_proc::{spawn_hidden, SpawnSpec};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// An account to switch to. `Number` is what the UI uses; emails never reach a command line from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Number(u32),
}

#[derive(Debug, Clone)]
pub struct Cswap {
    pub program: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub timeout: Duration,
}

impl Cswap {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), env: vec![], timeout: Duration::from_secs(60) }
    }

    /// `cswap` through PATH / `~/.local/bin`.
    pub fn discover() -> Option<Self> {
        ccx_proc::resolve_program("cswap").map(Self::new)
    }

    pub fn spec(&self, args: &[&str]) -> SpawnSpec {
        let mut s = SpawnSpec::new(&self.program).args(args.iter().map(OsString::from));
        s.env = self.env.clone();
        s
    }

    /// Run to completion (stdin closed). Killed with its tree after `timeout`.
    pub fn run(&self, args: &[&str]) -> io::Result<Output> {
        let started = Instant::now();
        ccx_log::debug!("cswap {} start", args.join(" "));
        let mut child = spawn_hidden(&self.spec(args))?;
        drop(child.stdin.take());
        let (mut so, mut se) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let t_out = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = so.read_to_end(&mut b);
            b
        });
        let t_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = se.read_to_end(&mut b);
            b
        });
        let code = loop {
            if let Some(st) = child.try_wait()? {
                break st.code();
            }
            if started.elapsed() > self.timeout {
                ccx_log::warn!("cswap {} timed out after {:?}; killing", args.join(" "), self.timeout);
                child.kill_tree();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("cswap {} timed out", args.first().copied().unwrap_or(""))));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let out = Output { code, stdout: String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned(), stderr: String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned() };
        ccx_log::debug!("cswap {} done code={code:?} in {:?} stdout={}B stderr={}", args.join(" "), started.elapsed(), out.stdout.len(), ccx_log::clip(out.stderr.trim(), 200));
        Ok(out)
    }

    /// `cswap list --json`. Read-only.
    pub fn list(&self) -> Result<AccountList, String> {
        let o = self.run(&["list", "--json"]).map_err(|e| format!("cswap list: {e}"))?;
        if o.code != Some(0) {
            return Err(format!("cswap list exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 200)));
        }
        parse_list(&o.stdout)
    }

    /// `cswap status --json`. Read-only.
    pub fn status(&self) -> Result<Option<Account>, String> {
        let o = self.run(&["status", "--json"]).map_err(|e| format!("cswap status: {e}"))?;
        if o.code != Some(0) {
            return Err(format!("cswap status exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 200)));
        }
        parse_status(&o.stdout)
    }

    /// `cswap login`: signs in to another account (browser flow) and adds it; the active account stays. Waits up to
    /// ten minutes for the user to finish signing in.
    pub fn login(&self) -> Result<(), String> {
        ccx_log::info!("cswap login");
        let slow = Self { timeout: Duration::from_secs(600), ..self.clone() };
        let o = slow.run(&["login"]).map_err(|e| format!("cswap login: {e}"))?;
        if o.code == Some(0) {
            Ok(())
        } else {
            Err(format!("cswap login exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 300)))
        }
    }

    /// `cswap switch <n>`: **changes the real active account.** Success is the exit code; the caller re-lists to see
    /// the result (the output of `switch` is not a verified format, so it is only logged).
    pub fn switch(&self, target: Target) -> Result<(), String> {
        let Target::Number(n) = target;
        ccx_log::info!("cswap switch -> account {n}");
        let o = self.run(&["switch", &n.to_string()]).map_err(|e| format!("cswap switch: {e}"))?;
        if o.code == Some(0) {
            ccx_log::info!("cswap switch -> account {n} ok");
            Ok(())
        } else {
            ccx_log::warn!("cswap switch -> account {n} failed code={:?}", o.code);
            Err(format!("cswap switch exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 300)))
        }
    }
}
