#![cfg(windows)]
use ccx_proc::*;
use std::io::Read;
use std::time::{Duration, Instant};

fn wait_until(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    f()
}

#[test]
fn spawn_flags_include_create_no_window() {
    assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
    assert_eq!(SPAWN_FLAGS & CREATE_NO_WINDOW, CREATE_NO_WINDOW);
}

#[test]
fn hidden_spawn_captures_output() {
    let spec = SpawnSpec::new(r"C:\Windows\System32\cmd.exe").args(["/d", "/c", "echo hello"]);
    let mut p = spawn_hidden(&spec).unwrap();
    let mut s = String::new();
    p.stdout.take().unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s.trim(), "hello");
    assert!(p.wait().unwrap().success());
}

#[test]
fn kill_tree_kills_grandchildren() {
    // cmd -> ping (grandchild) that would run ~30 s.
    let spec = SpawnSpec::new(r"C:\Windows\System32\cmd.exe").args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]);
    let mut p = spawn_hidden(&spec).unwrap();
    let root = p.id();
    assert!(wait_until(|| !tree::descendants(root).is_empty(), 5000), "ping never started");
    let kids = tree::descendants(root);
    assert!(kids.iter().all(|&k| is_alive(k)));
    p.kill_tree();
    assert!(wait_until(|| kids.iter().all(|&k| !is_alive(k)), 5000), "orphans left: {kids:?}");
    assert!(!is_alive(root));
}

/// What a hook sees of the others that the same CLI started for the same call.
#[test]
fn programs_started_beside_another_are_found_while_they_run() {
    let shell = || spawn_hidden(&SpawnSpec::new(r"C:\Windows\System32\cmd.exe").args(["/d", "/c", "pause"])).unwrap();
    let ping = || spawn_hidden(&SpawnSpec::new(r"C:\Windows\System32\ping.exe").args(["-n", "30", "127.0.0.1"])).unwrap();
    let before = shell();
    std::thread::sleep(Duration::from_millis(400));
    let (one, twin, mut after) = (ping(), ping(), shell());
    let beside = |within: u64| tree::started_beside(one.id(), Duration::from_millis(within));
    let all = beside(60_000);
    assert!(all.contains(&before.id()) && all.contains(&after.id()), "{all:?}");
    assert!(!all.contains(&one.id()) && !all.contains(&twin.id()), "the same program does not count: {all:?}");
    assert!(!beside(50).contains(&before.id()), "started too long before");
    after.kill_tree();
    assert!(wait_until(|| !beside(50).contains(&after.id()), 5000), "it has ended");
    assert!(tree::started_beside(u32::MAX, Duration::ZERO).is_empty());
}

#[test]
fn dropping_the_handle_kills_the_tree() {
    let spec = SpawnSpec::new(r"C:\Windows\System32\cmd.exe").args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]);
    let p = spawn_hidden(&spec).unwrap();
    let root = p.id();
    assert!(wait_until(|| !tree::descendants(root).is_empty(), 5000));
    let kids = tree::descendants(root);
    drop(p);
    assert!(wait_until(|| kids.iter().all(|&k| !is_alive(k)), 5000), "orphans left: {kids:?}");
}

#[test]
fn cmd_shim_in_directory_with_spaces() {
    let dir = std::env::temp_dir().join(format!("ccx proc test {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake claude.cmd"), "@echo off\r\necho args:%*\r\n").unwrap();
    // exe is preferred over cmd, cmd found when no exe, bare name resolves through the dir list
    let found = resolve_program_in("fake claude", &[dir.clone()]).expect("resolve");
    assert!(found.ends_with("fake claude.cmd"), "{found:?}");
    let spec = SpawnSpec::new(&found).args(["one", "two words"]).cwd(&dir);
    let mut p = spawn_hidden(&spec).unwrap();
    let mut s = String::new();
    p.stdout.take().unwrap().read_to_string(&mut s).unwrap();
    assert!(s.contains("one"), "{s:?}");
    assert!(s.contains("two words"), "{s:?}");
    std::fs::write(dir.join("fake claude.exe"), b"").unwrap();
    assert!(resolve_program_in("fake claude", &[dir.clone()]).unwrap().ends_with("fake claude.exe"));
    assert!(resolve_program_in("nope-nothing", &[dir.clone()]).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn canonical_path_expands_short_names() {
    let short = std::env::temp_dir(); // %TEMP% is the 8.3 form on this PC
    let c = canonical_path(&short).unwrap();
    assert!(!c.to_string_lossy().starts_with(r"\\?\"));
    assert!(!c.to_string_lossy().contains('~') || !short.to_string_lossy().contains('~'), "{c:?}");
}

#[test]
fn own_process_has_private_bytes() {
    let (n, bytes) = ccx_proc::tree::tree_usage(std::process::id());
    assert!(n >= 1);
    // Under nextest the process runs this test alone and can commit under 1 MB.
    assert!(bytes > 100_000, "a test process commits more than 100 KB ({bytes})");
}

#[test]
fn raising_our_priority_leaves_children_at_normal() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetPriorityClass, OpenProcess, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION};
    let class = |pid: u32| unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let c = GetPriorityClass(h);
        CloseHandle(h);
        c
    };
    raise_own_priority();
    assert_eq!(class(std::process::id()), ABOVE_NORMAL_PRIORITY_CLASS);
    let spec = SpawnSpec::new(r"C:\Windows\System32\cmd.exe").args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]);
    let mut p = spawn_hidden(&spec).unwrap();
    let root = p.id();
    assert!(wait_until(|| !tree::descendants(root).is_empty(), 5000), "ping never started");
    let mut all = tree::descendants(root);
    all.push(root);
    assert!(all.iter().all(|&x| class(x) == NORMAL_PRIORITY_CLASS));
    p.kill_tree();
}
