//! Hidden child processes on Windows.
//!
//! * `CREATE_NO_WINDOW`: no console flash when a GUI process spawns a console program.
//! * A Job Object with `KILL_ON_JOB_CLOSE`: the whole process tree dies when we kill it or when we exit/crash.
//! * `.exe` / `.cmd` / `.bat` resolution through PATH + PATHEXT. std quotes `.cmd`/`.bat` arguments safely.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};

use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::System::IO::CancelIoEx;

pub mod tree;
pub mod wsl;

/// `CREATE_NO_WINDOW`. Asserted by a test so nobody drops it by accident.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Flags every spawn uses.
pub const SPAWN_FLAGS: u32 = CREATE_NO_WINDOW;

#[derive(Debug, Clone, Default)]
pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
}

impl SpawnSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), ..Default::default() }
    }
    pub fn arg(mut self, a: impl Into<OsString>) -> Self {
        self.args.push(a.into());
        self
    }
    pub fn args<I, S>(mut self, it: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(it.into_iter().map(Into::into));
        self
    }
    pub fn cwd(mut self, p: impl Into<PathBuf>) -> Self {
        self.cwd = Some(p.into());
        self
    }
    pub fn env(mut self, k: impl Into<OsString>, v: impl Into<OsString>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    /// The configured [`Command`] (flags applied, stdio piped). Exposed so tests can inspect it.
    pub fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(SPAWN_FLAGS);
        if let Some(d) = &self.cwd {
            c.current_dir(d);
        }
        for (k, v) in &self.env {
            c.env(k, v);
        }
        for k in &self.env_remove {
            c.env_remove(k);
        }
        c
    }
}

/// A Job Object that kills every process assigned to it when closed.
pub struct JobObject(OwnedHandle);

impl JobObject {
    pub fn new_kill_on_close() -> io::Result<Self> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = JobObject(OwnedHandle::from_raw_handle(h as _));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }

    pub fn assign(&self, child: &Child) -> io::Result<()> {
        let ok = unsafe { AssignProcessToJobObject(self.0.as_raw_handle() as HANDLE, child.as_raw_handle() as HANDLE) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Assign a process we did not spawn through `Command` (a ConPTY shell) by pid.
    pub fn assign_pid(&self, pid: u32) -> io::Result<()> {
        use windows_sys::Win32::System::Threading::{PROCESS_SET_QUOTA, PROCESS_TERMINATE};
        unsafe {
            let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ok = AssignProcessToJobObject(self.0.as_raw_handle() as HANDLE, h);
            let err = io::Error::last_os_error();
            CloseHandle(h);
            if ok == 0 {
                Err(err)
            } else {
                Ok(())
            }
        }
    }

    pub fn terminate(&self) {
        unsafe { TerminateJobObject(self.0.as_raw_handle() as HANDLE, 1) };
    }
}

/// A running child plus the job that owns its tree. Dropping it kills the tree, unless it was [`release`]d to
/// another process that holds its own handles.
///
/// [`release`]: ChildProcess::release
pub struct ChildProcess {
    pid: u32,
    process: OwnedHandle,
    job: Option<JobObject>,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

/// The handles of a [`ChildProcess`] as numbers that are valid in the process they were duplicated into.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ChildHandles {
    pub pid: u32,
    process: u64,
    job: u64,
    stdin: u64,
    stdout: u64,
    stderr: u64,
}

pub fn spawn_hidden(spec: &SpawnSpec) -> io::Result<ChildProcess> {
    let job = JobObject::new_kill_on_close()?;
    let mut child = spec.command().spawn()?;
    // There is a tiny window before assignment in which the child could start a grandchild that would escape.
    // `claude` needs hundreds of ms to start anything, so we accept it rather than juggle CREATE_SUSPENDED.
    if let Err(e) = job.assign(&child) {
        let _ = child.kill();
        return Err(e);
    }
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    Ok(ChildProcess { pid: child.id(), process: child.into(), job: Some(job), stdin, stdout, stderr })
}

impl ChildProcess {
    pub fn id(&self) -> u32 {
        self.pid
    }
    /// Kill the child and everything it started. Safe to call twice.
    pub fn kill_tree(&mut self) {
        if let Some(job) = &self.job {
            job.terminate();
            let _ = self.wait();
        }
    }
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait_for(0)
    }
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.wait_for(INFINITE)?.ok_or_else(io::Error::last_os_error)
    }

    fn wait_for(&self, ms: u32) -> io::Result<Option<ExitStatus>> {
        let h = self.process.as_raw_handle() as HANDLE;
        // SAFETY: `h` is the process handle this value owns.
        unsafe {
            match WaitForSingleObject(h, ms) {
                WAIT_OBJECT_0 => {}
                windows_sys::Win32::Foundation::WAIT_TIMEOUT => return Ok(None),
                _ => return Err(io::Error::last_os_error()),
            }
            let mut code = 0u32;
            if GetExitCodeProcess(h, &mut code) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(ExitStatus::from_raw(code)))
        }
    }

    /// Give the process with handle `target` its own handles to this child, its job and its pipes (all three pipes
    /// must be present). The child dies only when both sides have let go.
    pub fn duplicate_into(&self, target: RawHandle) -> io::Result<ChildHandles> {
        let dup = |h: RawHandle| -> io::Result<u64> {
            let mut out: HANDLE = std::ptr::null_mut();
            // SAFETY: `h` is owned by `self`; `target` is a process handle the caller keeps open.
            let ok = unsafe { DuplicateHandle(GetCurrentProcess(), h as HANDLE, target as HANDLE, &mut out, 0, 0, DUPLICATE_SAME_ACCESS) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(out as usize as u64)
        };
        let gone = || io::Error::new(io::ErrorKind::BrokenPipe, "child handle already closed");
        Ok(ChildHandles {
            pid: self.pid,
            process: dup(self.process.as_raw_handle())?,
            job: dup(self.job.as_ref().ok_or_else(gone)?.0.as_raw_handle())?,
            stdin: dup(self.stdin.as_ref().ok_or_else(gone)?.as_raw_handle())?,
            stdout: dup(self.stdout.as_ref().ok_or_else(gone)?.as_raw_handle())?,
            stderr: dup(self.stderr.as_ref().ok_or_else(gone)?.as_raw_handle())?,
        })
    }

    /// Take over a child from handles that were duplicated into this process.
    ///
    /// # Safety
    /// `h` must come from [`duplicate_into`](ChildProcess::duplicate_into) targeting this process, and be used once.
    pub unsafe fn adopt(h: ChildHandles) -> ChildProcess {
        let own = |v: u64| unsafe { OwnedHandle::from_raw_handle(v as usize as RawHandle) };
        ChildProcess {
            pid: h.pid,
            process: own(h.process),
            job: Some(JobObject(own(h.job))),
            stdin: Some(own(h.stdin).into()),
            stdout: Some(own(h.stdout).into()),
            stderr: Some(own(h.stderr).into()),
        }
    }

    /// Close our handles and leave the tree running. Only call once another process holds its own handles: closing
    /// the last job handle kills the tree.
    pub fn release(mut self) {
        self.job = None;
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        // The job handle closing would do it too (KILL_ON_JOB_CLOSE); be explicit and reap.
        self.kill_tree();
    }
}

/// Make a read that another thread is blocked in on this handle return with an error. A read that already has data
/// still delivers it, so nothing is lost.
pub fn cancel_io(handle: RawHandle) {
    // SAFETY: the caller keeps the handle open; a null OVERLAPPED cancels this process's I/O on it.
    unsafe { CancelIoEx(handle as HANDLE, std::ptr::null()) };
}

/// True while a process with this pid exists and has not exited.
pub fn is_alive(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Program resolution

/// Resolve `name` (`claude`, `cswap`, `C:\x\claude.cmd`) to a concrete file.
/// Search order: explicit path as given, then each `dirs` entry, trying `.exe` before `.cmd`/`.bat`.
pub fn resolve_program_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    const EXTS: [&str; 3] = ["exe", "cmd", "bat"];
    let p = Path::new(name);
    let has_dir = p.components().count() > 1;
    let candidates = |base: &Path| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base.to_path_buf());
        }
        EXTS.iter().map(|e| base.with_extension_appended(e)).find(|c| c.is_file())
    };
    if has_dir {
        return candidates(p);
    }
    dirs.iter().find_map(|d| candidates(&d.join(name)))
}

/// Run this process above normal priority, so the window stays responsive while sessions use the machine. Children
/// do not inherit it: Windows starts them at normal unless the parent is below normal or idle.
pub fn raise_own_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS};
    // SAFETY: the pseudo-handle of the current process is always valid and needs no closing.
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}

/// Stop Windows sleeping the machine (which would suspend running sessions) while this process lives. The display
/// may still turn off. The execution state is per thread, so a dedicated thread holds it and parks forever.
pub fn keep_system_awake() {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    let _ = std::thread::Builder::new().name("keep-awake".into()).spawn(|| {
        // SAFETY: plain flag call with no pointers.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        loop {
            std::thread::park();
        }
    });
}

/// `resolve_program_in` over PATH, then the usual per-user install dir of the Claude CLI (`~/.local/bin`).
pub fn resolve_program(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        dirs.push(PathBuf::from(home).join(".local").join("bin"));
    }
    resolve_program_in(name, &dirs)
}

trait AppendExt {
    fn with_extension_appended(&self, ext: &str) -> PathBuf;
}
impl AppendExt for Path {
    /// `foo.bar` + `exe` = `foo.bar.exe` (unlike `with_extension`, which would replace `.bar`).
    fn with_extension_appended(&self, ext: &str) -> PathBuf {
        let mut s: OsString = self.as_os_str().to_owned();
        s.push(".");
        s.push(ext);
        PathBuf::from(s)
    }
}

/// Canonical long-form path with no `\\?\` prefix. Fixes the 8.3 (`RILEYP~1`) duplicate-environment problem.
pub fn canonical_path(p: &Path) -> io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    let s = c.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => c,
    })
}

pub fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}
