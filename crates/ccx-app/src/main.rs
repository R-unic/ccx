#![cfg_attr(windows, windows_subsystem = "windows")]
// Settings::to_json is one big `json!` literal; each new key deepens the macro recursion.
#![recursion_limit = "256"]
//! ccx: a personal GUI for Claude Code. M2: single-session streaming chat.
//!
//! Usage: ccx [--cwd DIR] [--claude PATH] [--env KEY=VALUE]... [--model haiku|sonnet|opus] [--mode default|acceptEdits|plan|auto]
//!            [--mock [--scenario NAME[,NAME...]] [--delay-ms N]]
//!            [--hot] [--resume-session ID] [--bounds X,Y,W,H] [--adopt (set by a relaunch)] [--new-instance (skip handing off to a running ccx)] [--single-instance (with --mock)]
//!            [--log SPEC (e.g. debug or info,ccx_session=trace; same as CCX_LOG)]
//!            [--idle-exit SECS (default: Settings > Code, 15 min; 0 = never)] [--auto-prompt TEXT] [--load N] [--stats] [--exit-after SECS]
//! `--mock` runs tools/mock-claude instead of the real CLI (no tokens). `--load N` pre-fills N synthetic rows (benchmark).

mod assets;
mod attach;
mod chat;
mod cli_defaults;
mod commit_mine;
mod composer;
mod customize;
mod editor;
mod discord;
mod effort_hint;
mod efficiency;
mod file_links;
mod filter_cmd;
mod handoff;
mod installer;
mod read_dedup;
mod bulk_output;
mod rtk_search;
mod rtk_update;
mod rule_check;
mod guard;
mod guard_bash;
mod guard_msg;
mod guard_snap;
mod build_lock;
mod check_cmd;
mod test_note;
mod shell;
mod hooks;
mod hot;
mod lazy;
mod lean;
mod link_preview;
mod local_models;
mod md_view;
mod memory_dir;
mod mermaid;
mod menu;
mod prompts;
mod new_session;
mod no_folder;
mod paste_filter;
mod select;
mod stall;
mod frame_stats;
mod selfupdate;
mod settings;
mod task_list;
mod peers_mcp;
mod term_mcp;
mod term_msg;
mod term_view;
#[cfg(test)]
mod test_mock;
mod theme;
mod theme_file;
mod theme_store;
mod tips;
mod tool_card;
mod tags_cmd;
mod turn_log;
mod ui;
mod updates;

use chat::{OpenPrompts, ToggleSwitcher,ToggleSearch, ToggleUsage, ChatView, Interrupt, Options, Quit, ToggleSidebar, ToggleTheme, CycleMode, FocusComposer, ToggleSettings, ToggleContext, NewSession, NextSession, PrevSession, NextAttention, CloseSession, Rebuild, ZoomIn, ZoomOut, ZoomReset, ToggleDictation, ToggleTerminal, PermAllow, PermAllowSession, PermAlways, PermDeny, PermDenyMessage};
use ccx_session::PermissionMode;
use gpui::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn usage_exit(msg: &str) -> ! {
    eprintln!("ccx: {msg}\nsee the header of crates/ccx-app/src/main.rs for options");
    std::process::exit(2);
}

fn parse_args(started: Instant) -> Options {
    let mut a = std::env::args().skip(1);
    let mut o = Options {
        claude: "claude".into(),
        cwd: std::env::current_dir().unwrap_or_else(|_| ".".into()),
        env: vec![],
        model: None,
        mode: PermissionMode::Default,
        auto_prompt: None,
        load_rows: 0,
        stats: std::env::var_os("CCX_STATS").is_some(),
        exit_after: None,
        // Settings > Code (default 15 min); `--idle-exit` overrides it for this run.
        idle_exit: settings::Settings::load().idle_exit(),
        started,
        hot: false,
        resume_session: None,
        bounds: None,
    };
    let (mut mock, mut scenario, mut delay) = (false, None::<String>, None::<String>);
    let mut cwd_given = false;
    let (mut model_given, mut mode_given) = (false, false);
    while let Some(arg) = a.next() {
        let mut val = |name: &str| a.next().unwrap_or_else(|| usage_exit(&format!("{name} needs a value")));
        match arg.as_str() {
            "--cwd" => {
                o.cwd = val("--cwd").into();
                cwd_given = true;
            }
            "--log" => std::env::set_var("CCX_LOG", val("--log")),
            "--idle-exit" => {
                let n: f64 = val("--idle-exit").parse().unwrap_or_else(|_| usage_exit("--idle-exit needs seconds (0 = never)"));
                o.idle_exit = (n > 0.0).then(|| Duration::from_secs_f64(n));
            }
            "--claude" => o.claude = val("--claude").into(),
            "--env" => {
                let v = val("--env");
                match v.split_once('=') {
                    Some((k, x)) if !k.is_empty() => o.env.push((k.into(), x.into())),
                    _ => usage_exit("--env needs KEY=VALUE"),
                }
            }
            "--model" => {
                o.model = Some(val("--model"));
                model_given = true;
            }
            "--mode" => {
                mode_given = true;
                let v = val("--mode");
                o.mode = PermissionMode::from_str(&v).unwrap_or_else(|| usage_exit(&format!("unknown mode {v} (default|acceptEdits|plan|auto)")));
            }
            "--mock" => mock = true,
            "--scenario" => scenario = Some(val("--scenario")),
            "--delay-ms" => delay = Some(val("--delay-ms")),
            "--auto-prompt" => o.auto_prompt = Some(val("--auto-prompt")),
            "--load" => o.load_rows = val("--load").parse().unwrap_or_else(|_| usage_exit("--load needs a number")),
            "--hot" => o.hot = true,
            "--new-instance" | "--single-instance" => {} // read in `main` (single-instance hand-off)
            hot::ADOPT_FLAG => {}                       // read in `main` (live sessions on stdin)
            "--resume-session" => o.resume_session = Some(val("--resume-session")),
            "--park-session" => {
                val("--park-session"); // read by `hot::parked_from_args`
            }
            "--bounds" => o.bounds = Some(hot::parse_bounds(&val("--bounds")).unwrap_or_else(|| usage_exit("--bounds needs X,Y,W,H"))),
            "--stats" => o.stats = true,
            "--exit-after" => o.exit_after = Some(Duration::from_secs_f64(val("--exit-after").parse().unwrap_or_else(|_| usage_exit("--exit-after needs seconds")))),
            other => usage_exit(&format!("unknown argument {other}")),
        }
    }
    if mock {
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("mock-claude.exe"))).filter(|p| p.exists());
        o.claude = exe.unwrap_or_else(|| usage_exit("mock-claude.exe not next to ccx.exe (cargo build -p mock-claude)"));
        // Fake accounts too: the mock cswap keeps its state in a temp file and never touches a real account.
        if std::env::var_os("CCX_CSWAP").is_none() {
            if let Some(c) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("mock-cswap.exe"))).filter(|p| p.exists()) {
                std::env::set_var("CCX_CSWAP", c);
                std::env::set_var("MOCK_CSWAP_STATE", std::env::temp_dir().join(format!("ccx-mock-cswap-{}.json", std::process::id())));
            }
        }
        if let Some(s) = scenario {
            o.env.push(("MOCK_CLAUDE_SCENARIO".into(), s.into()));
        }
        if let Some(d) = delay {
            o.env.push(("MOCK_CLAUDE_DELAY_MS".into(), d.into()));
        }
    } else if o.claude.components().count() == 1 {
        // Resolve `claude` through PATH / PATHEXT (.exe preferred, .cmd shims handled by std).
        if let Some(p) = ccx_proc::resolve_program(o.claude.to_str().unwrap_or("claude")) {
            o.claude = p;
        }
    }
    // Without --model / --mode, start with the last choices made in the composer (Settings::model, ::mode).
    if !model_given || !mode_given {
        let saved = settings::Settings::load();
        if !model_given {
            o.model = saved.model;
        }
        if !mode_given {
            o.mode = saved.mode;
        }
    }
    if !cwd_given {
        // No --cwd: reopen the folder used last time, if it still exists.
        let last = ccx_history::State::default_path().and_then(|p| ccx_history::State::load(&p).ok()).and_then(|s| s.last_env);
        if let Some(l) = last.filter(|l| l.is_dir()) {
            o.cwd = l;
        }
    }
    o.cwd = ccx_proc::canonical_path(&o.cwd).unwrap_or(o.cwd);
    o
}

/// A GUI exe has no console, so a panic would vanish. Write it (with a backtrace) to the log first.
fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        ccx_log::error!("PANIC on thread {:?}: {info}
{bt}", std::thread::current().name());
        prev(info);
    }));
}

/// The GUI-subsystem build has no console of its own; when started from a terminal, borrow the parent's so the
/// CLI modes (`ccx filter`, `ccx hook`, `--stats`) still print. Harmless when there is none (double-click).
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
    }
    unsafe {
        AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console();
    // `ccx filter -- <cmd>` and `ccx hook <name>` run headless and exit before anything else.
    if let Some(code) = filter_cmd::dispatch() {
        std::process::exit(code);
    }
    hot::init();
    // A black screen must not end sessions: keep the machine from sleeping while ccx runs.
    #[cfg(windows)]
    ccx_proc::keep_system_awake();
    // Sessions run at normal priority whether visible or not; only the window itself goes ahead of them.
    #[cfg(windows)]
    ccx_proc::raise_own_priority();
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Sessions and `cswap` look `claude` up on PATH, which an installer's folder may not be on yet.
    installer::add_local_bin();
    // `--log` is applied while parsing arguments, so initialise the logger after that.
    let opts = Arc::new(parse_args(started));
    let log_path = ccx_log::init();
    install_panic_hook();
    ccx_log::info!("ccx {} start pid={} args={:?} cwd={} claude={} log={}", env!("CARGO_PKG_VERSION"), std::process::id(), args, opts.cwd.display(), opts.claude.display(), log_path.as_ref().map_or("-".into(), |p| p.display().to_string()));
    // One ccx per Windows session: a second launch hands its arguments to the running one (which shows its window)
    // and exits. A relaunch after a rebuild waits for the old process to let go instead. Mock runs are exempt (tests
    // and screenshot runs start several at once) unless `--single-instance` asks for it.
    let has = |f: &str| args.iter().any(|a| a == f);
    let relaunch = has("--bounds") || has("--resume-session") || has(hot::ADOPT_FLAG);
    // Before waiting for the old process: it waits for us to take its sessions over.
    if has(hot::ADOPT_FLAG) {
        hot::receive();
    }
    let slot = if has("--mock") { "ccx-single-instance-mock" } else { "ccx-single-instance" };
    let _instance = if has("--new-instance") || (has("--mock") && !has("--single-instance")) {
        None
    } else {
        match ccx_tray::acquire(slot, &args, if relaunch { Duration::from_secs(15) } else { Duration::ZERO }) {
            ccx_tray::Instance::Forwarded => {
                ccx_log::info!("another ccx is running; handed it the arguments and exiting");
                return;
            }
            ccx_tray::Instance::Primary(g) => Some(g),
        }
    };
    // Keep the real `claude`, `cswap` and `rtk` updated (never the mocks; `--mock` runs and tests have no updater).
    if !has("--mock") {
        let cswap = std::env::var_os("CCX_CSWAP").map(std::path::PathBuf::from).or_else(|| ccx_proc::resolve_program("cswap"));
        updates::start(opts.claude.clone(), cswap, rtk_update::program(), || settings::Settings::load().auto_update);
    }
    if !has("--mock") {
        discord::start(|| {
            let s = settings::Settings::load();
            (s.discord_rpc, s.discord_app_id, [s.discord_line1, s.discord_line2])
        });
    }
    // What the self-audit reads about ccx itself: real sessions only.
    if !has("--mock") {
        ccx_log::health::allow();
    }
    let s = settings::Settings::load();
    theme::set_mode(s.theme);
    if let Err(e) = theme_file::reload() {
        ccx_log::warn!("{e}");
    }
    theme_store::note_change();
    ui::set_zoom(s.zoom as f32 / 100.0);
    s.apply_look();
    ui::set_fps(s.fps);
    Application::new().with_assets(assets::Assets).run(move |cx: &mut App| {
        assets::load_fonts(cx);
        composer::bind_keys(cx);
        mermaid::init(cx);
        cx.bind_keys([KeyBinding::new("escape", Interrupt, None), KeyBinding::new("ctrl-q", Quit, None), KeyBinding::new("ctrl-b", ToggleSidebar, None), KeyBinding::new("shift-tab", CycleMode, None), KeyBinding::new("ctrl-l", FocusComposer, None), KeyBinding::new("ctrl-shift-l", ToggleTheme, None), KeyBinding::new("ctrl-,", ToggleSettings, None), KeyBinding::new("ctrl-shift-b", ToggleContext, None), KeyBinding::new("ctrl-n", NewSession, None), KeyBinding::new("ctrl-tab", NextSession, None), KeyBinding::new("ctrl-shift-tab", PrevSession, None), KeyBinding::new("ctrl-j", NextAttention, None), KeyBinding::new("ctrl-w", CloseSession, None),KeyBinding::new("alt-y", PermAllow, None), KeyBinding::new("alt-s", PermAllowSession, None), KeyBinding::new("alt-a", PermAlways, None), KeyBinding::new("alt-n", PermDeny, None), KeyBinding::new("alt-m", PermDenyMessage, None), KeyBinding::new("ctrl-shift-f", ToggleSearch, None), KeyBinding::new("ctrl-k", ToggleSwitcher, None),KeyBinding::new("ctrl-shift-u", ToggleUsage, None), KeyBinding::new("ctrl-shift-p", OpenPrompts, None), KeyBinding::new("ctrl-shift-r", Rebuild, None), KeyBinding::new("ctrl-shift-d", ToggleDictation, None), KeyBinding::new("ctrl-=", ZoomIn, None), KeyBinding::new("ctrl-+", ZoomIn, None), KeyBinding::new("ctrl-shift-=", ZoomIn, None), KeyBinding::new("ctrl--", ZoomOut, None), KeyBinding::new("ctrl-0", ZoomReset, None), KeyBinding::new("ctrl-c", composer::Copy, None), KeyBinding::new("ctrl-`", ToggleTerminal, None)]);
        term_view::bind_keys(cx);
        // Ctrl+Q is handled by the chat view (`request_quit`), which warns when sessions are busy.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = match opts.bounds {
            Some([x, y, w, h]) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            None => Bounds::centered(None, size(px(1040.), px(780.)), cx),
        };
        let o = opts.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("ccx: a client for coding agents".into()), ..Default::default() }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| ChatView::new(window, cx, o)),
        )
        .expect("open window");
        cx.activate(true);
    });
}
