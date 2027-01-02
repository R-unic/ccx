//! Process-tree inspection (ToolHelp snapshot). Used by tests, by diagnostics and by a hook that rewrites a command, not
//! on a hot path.

use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

/// `(pid, parent_pid, exe_name)` for every process.
pub fn snapshot() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

/// All transitive children of `root` (not including it).
pub fn descendants(root: u32) -> Vec<u32> {
    let all = snapshot();
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let p = found[i];
        for &(pid, ppid, _) in &all {
            if ppid == p && !found.contains(&pid) {
                found.push(pid);
            }
        }
        i += 1;
    }
    found.remove(0);
    found
}

/// Programs still running that the parent of `pid` started at most `within` before it, or later. Others of the same
/// program as `pid` and console hosts are left out.
pub fn started_beside(pid: u32, within: Duration) -> Vec<u32> {
    let all = snapshot();
    let Some((_, parent, own)) = all.iter().find(|p| p.0 == pid) else { return Vec::new() };
    let Some(since) = started(pid).map(|t| t.saturating_sub((within.as_nanos() / 100) as u64)) else { return Vec::new() };
    let counts = |name: &str| !name.eq_ignore_ascii_case(own) && !name.eq_ignore_ascii_case("conhost.exe");
    all.iter().filter(|(p, pp, name)| pp == parent && *p != pid && counts(name) && started(*p).is_some_and(|t| t >= since)).map(|p| p.0).collect()
}

/// When a process started, in steps of 100 ns, or `None` if it is gone or not accessible.
fn started(pid: u32) -> Option<u64> {
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [created, exited, kernel, user] = &mut t;
        let ok = GetProcessTimes(h, created, exited, kernel, user);
        CloseHandle(h);
        (ok != 0).then_some((t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
    }
}

/// Pids of processes whose exe name equals `name` (case-insensitive). For orphan checks.
pub fn find_by_name(name: &str) -> Vec<u32> {
    snapshot().into_iter().filter(|(_, _, n)| n.eq_ignore_ascii_case(name)).map(|(p, _, _)| p).collect()
}

/// Private bytes (commit charge) of a process, or `None` if it is gone or not accessible. This is the
/// `PrivateUsage` counter (Task Manager's "Commit size"), not the private working set.
pub fn private_bytes(pid: u32) -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(h, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
        CloseHandle(h);
        (ok != 0).then_some(c.PrivateUsage as u64)
    }
}

/// A process and all its descendants: (number of processes, summed private bytes).
pub fn tree_usage(root: u32) -> (usize, u64) {
    let mut pids = descendants(root);
    pids.push(root);
    let bytes = pids.iter().filter_map(|p| private_bytes(*p)).sum();
    (pids.len(), bytes)
}
