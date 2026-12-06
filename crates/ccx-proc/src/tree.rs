//! Process-tree inspection (ToolHelp snapshot). Used by tests and by diagnostics, not on a hot path.

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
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

/// Put `root` and everything under it in background mode (`true`: below-normal priority plus EcoQoS, so Windows
/// runs it on efficient cores at low clocks and the foreground keeps the machine) or back to normal (`false`).
/// Best effort: processes that vanished or refuse access are skipped. Walks a process snapshot, so call it off the
/// UI thread. Returns how many processes were changed.
pub fn set_background(root: u32, background: bool) -> usize {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation, BELOW_NORMAL_PRIORITY_CLASS,
        NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION,
    };
    let mut pids = descendants(root);
    pids.push(root);
    let mut changed = 0;
    for pid in pids {
        unsafe {
            let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if h.is_null() {
                continue;
            }
            let class = if background { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
            let a = SetPriorityClass(h, class);
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                StateMask: if background { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
            };
            let b = SetProcessInformation(h, ProcessPowerThrottling, &state as *const _ as *const _, std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32);
            CloseHandle(h);
            if a != 0 || b != 0 {
                changed += 1;
            }
        }
    }
    changed
}

/// A process and all its descendants: (number of processes, summed private bytes).
pub fn tree_usage(root: u32) -> (usize, u64) {
    let mut pids = descendants(root);
    pids.push(root);
    let bytes = pids.iter().filter_map(|p| private_bytes(*p)).sum();
    (pids.len(), bytes)
}
