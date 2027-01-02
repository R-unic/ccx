//! A stand-in for `claude -p --input-format stream-json --output-format stream-json`.
//!
//! It replays the recorded fixtures in `fixtures/claude/` and speaks enough of the control protocol
//! (initialize, interrupt, can_use_tool round trip) to test the app without spending tokens.
//!
//! Environment:
//! * `MOCK_CLAUDE_SCENARIO`   comma list, one entry per user turn (cycled). Names: `simple`, `perm_allow`, `perm_deny`,
//!                            `interrupt` (streams, then waits for an interrupt), `stream:<N>` (N synthetic markdown deltas),
//!                            `image` (Read returns a PNG), `ask` (AskUserQuestion), `plan` (ExitPlanMode), `limit` (turn refused by the 5-hour limit), `error` (ends with an error result),
//!                            `wait` (subscribes to another session going idle; see below).
//!                            Default: `simple`.
//! * `MOCK_CLAUDE_DELAY_MS`   pause between replayed lines (default 0).
//! * `MOCK_CLAUDE_FIXTURES`   fixture dir (default: the repo's `fixtures/claude`).
//! * `MOCK_CLAUDE_ARGS_LOG`   if set, the argv is appended to this file as one JSON array per line.
//! * `MOCK_CLAUDE_RESPONSES_LOG` if set, every `control_response` the client sends (permission decisions) is appended
//!                            to this file, one JSON object per line.
//! * `MOCK_CLAUDE_EXIT_AFTER` exit(3) after this many user turns (simulates a crash).
//! * `MOCK_CLAUDE_NOTICE_FILE` scenario `wait` subscribes to another session's next idle moment; once this file exists, the
//!                            notice arrives and starts a turn. Unset: it never arrives.
//! * `MOCK_CLAUDE_PROJECTS`   where `wait` saves what the CLI writes only to the session's file (the notice), as
//!                            `<dir>/mock/<session>.jsonl`.

mod codex;

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct Mock {
    rx: Receiver<Value>,
    session_id: String,
    model: String,
    mode: String,
    cwd: String,
    fixtures: std::path::PathBuf,
    delay: Duration,
    inited: bool,
    /// MCP servers turned off by `mcp_toggle`.
    mcp_off: std::collections::HashSet<String>,
    /// Background tasks "running" (`bg_task` scenario): `(task id, description)`. `stop_task` removes one.
    tasks: Vec<(String, String)>,
    scenario: Vec<String>,
    turn: usize,
    out: std::io::Stdout,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(p) = std::env::var("MOCK_CLAUDE_ARGS_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", json!(args));
        }
    }
    if args.first().map(String::as_str) == Some("app-server") {
        codex::run();
        return;
    }
    // `codex exec` for a commit draft: progress on stderr, the message alone on stdout, as codex-cli 0.179.0 does.
    if args.first().map(String::as_str) == Some("exec") && !args.iter().any(|a| a == "--output-schema") {
        let mut prompt = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
        eprintln!("codex\ntokens used");
        println!("Draft from the mock ChatGPT");
        return;
    }
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    // One-shot structured run (`-p --output-format json --json-schema …`), as the W6 retro uses: read the prompt, answer
    // with one result object in the shape of fixtures/claude/retro_json_schema.json.
    // Skill evaluation (`ccx_workflow::skill_eval`): a task run answers from the SKILL.md in its folder (fewer turns when
    // the skill says "concise"), and the judge always names answer A.
    if args.iter().any(|a| a == "-p") && flag("--output-format").as_deref() == Some("json") && !args.iter().any(|a| a == "--json-schema") {
        let mut prompt = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
        let skills = std::path::Path::new(".claude").join("skills");
        let skill: String = std::fs::read_dir(&skills).into_iter().flatten().flatten().filter_map(|e| std::fs::read_to_string(e.path().join("SKILL.md")).ok()).collect();
        let turns = if skill.contains("concise") { 2 } else { 5 };
        let out = json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.002,"num_turns":turns,"session_id":new_id(),"result":format!("Mock answer to {:?} following the skill ({} chars).", prompt.lines().next().unwrap_or(""), skill.len())});
        println!("{out}");
        return;
    }
    if args.iter().any(|a| a == "--json-schema") && flag("--output-format").as_deref() == Some("json") {
        let mut prompt = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
        // The commit check (`ccx_workflow::claims`): one thing missing, unless the request names nothing to add.
        if flag("--json-schema").is_some_and(|s| s.contains("\"missing\"")) {
            let missing = if prompt.contains("nothing else") { json!([]) } else { json!(["Mock: something asked for is not in the diff."]) };
            println!("{}", json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.001,"structured_output":{"missing":missing}}));
            return;
        }
        if flag("--json-schema").is_some_and(|s| s.contains("\"winner\"")) {
            let answer = json!({"winner":"a","reason":"Mock judge: answer A."});
            println!("{}", json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.001,"result":answer.to_string(),"structured_output":answer}));
            return;
        }
        let proposals = if prompt.contains("1. [") {
            let mut all = json!([
                {"kind":"claude_md","text":"Run cargo commands through `rtk` (mock proposal).","why":"Mock: the evidence shows a correction.","evidence":[1]},
                {"kind":"note","text":"Mock note: consider plan mode for multi-file changes.","why":"Mock.","evidence":[1]}
            ]);
            // Only when the prompt offers the kind, as a real run would.
            if let (true, Some(v)) = (prompt.contains("ccx_feature"), all.as_array_mut()) {
                v.push(json!({"kind":"ccx_feature","text":"Mock task: ccx should add the missing flag itself.","why":"Mock.","evidence":[1]}));
            }
            all
        } else {
            json!([])
        };
        let out = json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.0012,"session_id":new_id(),"result":json!({"proposals":proposals}).to_string(),"structured_output":{"proposals":proposals}});
        println!("{out}");
        return;
    }
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}')) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
        // dropping tx = stdin EOF
    });
    let mut m = Mock {
        rx,
        session_id: flag("--resume").or_else(|| flag("--session-id")).unwrap_or_else(new_id),
        model: flag("--model").unwrap_or_else(|| "claude-mock".into()),
        mode: flag("--permission-mode").unwrap_or_else(|| "default".into()),
        cwd: start_dir(flag("--resume").is_some()),
        fixtures: std::env::var("MOCK_CLAUDE_FIXTURES")
            .map(Into::into)
            .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude")),
        delay: Duration::from_millis(std::env::var("MOCK_CLAUDE_DELAY_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(0)),
        inited: false,
        mcp_off: Default::default(),
        tasks: Vec::new(),
        scenario: std::env::var("MOCK_CLAUDE_SCENARIO").unwrap_or_else(|_| "simple".into()).split(',').map(|s| s.trim().to_owned()).collect(),
        turn: 0,
        out: std::io::stdout(),
    };
    let exit_after: Option<usize> = std::env::var("MOCK_CLAUDE_EXIT_AFTER").ok().and_then(|s| s.parse().ok());
    while let Ok(msg) = m.rx.recv() {
        match msg["type"].as_str() {
            Some("control_request") => m.handle_control(&msg),
            Some("user") => {
                m.ensure_init();
                m.run_turn();
                m.turn += 1;
                if exit_after == Some(m.turn) {
                    std::process::exit(3);
                }
            }
            _ => {}
        }
    }
}

/// The folder `init` reports. Like the real CLI (findings, "Worktree sessions"), a fresh `--worktree` session works in
/// `<repo>\.claude\worktrees\<name>`, not in the folder it was started in. The mock makes that folder (not a real git
/// worktree) and leaves `mock-worktree.txt` in it as the "work" done there. A copy it is given the name of is a real
/// worktree, on the branch and with the lock the CLI (2.1.358) gives it, so a test can see it taken away again.
fn start_dir(resumed: bool) -> String {
    let here = std::env::current_dir().unwrap_or_default();
    let args: Vec<String> = std::env::args().collect();
    let Some(flag) = args.iter().position(|a| a == "--worktree").filter(|_| !resumed) else {
        return here.display().to_string();
    };
    let repo = here.ancestors().find(|p| p.join(".git").exists()).unwrap_or(&here);
    if let Some(name) = args.get(flag + 1).filter(|n| !n.starts_with("--")) {
        let tree = repo.join(".claude").join("worktrees").join(name);
        let (branch, lock) = (format!("worktree-{name}"), format!("claude session {name} (pid {})", std::process::id()));
        let git = std::process::Command::new("git").current_dir(repo).args(["worktree", "add", "-q", "--lock", "--reason", &lock, "-b", &branch]).arg(&tree).arg("HEAD").output();
        if !git.is_ok_and(|o| o.status.success()) {
            eprintln!("Error creating worktree: {name}");
            std::process::exit(1);
        }
        return tree.display().to_string();
    }
    let tree = repo.join(".claude").join("worktrees").join(format!("mock-{}", std::process::id()));
    if std::fs::create_dir_all(&tree).is_err() || std::fs::write(tree.join("mock-worktree.txt"), "work\n").is_err() {
        return here.display().to_string();
    }
    tree.display().to_string()
}

fn new_id() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(1);
    let h = format!("{:032x}", n ^ ((std::process::id() as u128) << 96));
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

impl Mock {
    fn emit(&mut self, line: &str) {
        let mut o = self.out.lock();
        let _ = writeln!(o, "{line}");
        let _ = o.flush();
    }

    fn pause(&self) {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
    }

    fn load(&self, name: &str) -> Vec<String> {
        let p = self.fixtures.join(format!("{name}.jsonl"));
        std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("mock-claude: cannot read {}: {e}", p.display()))
            .lines()
            .map(|l| l.trim_start_matches('\u{feff}').trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect()
    }

    fn ensure_init(&mut self) {
        if !self.inited {
            self.emit_init();
        }
    }

    /// The real CLI sends this at the start of a turn, never in answer to a control request.
    fn emit_init(&mut self) {
        self.inited = true;
        let simple = self.load("simple");
        let mut v: Value = serde_json::from_str(&simple[0]).expect("init line");
        v["session_id"] = json!(self.session_id);
        v["model"] = json!(self.model);
        v["permissionMode"] = json!(self.mode);
        v["cwd"] = json!(self.cwd);
        let s = v.to_string();
        self.emit(&s);
    }

    /// The init fixture's MCP servers, each `connected` unless `mcp_toggle` turned it off.
    fn mcp_servers(&self) -> Vec<(String, &'static str)> {
        let init: Value = serde_json::from_str(&self.load("simple")[0]).expect("init line");
        let names = init["mcp_servers"].as_array().cloned().unwrap_or_default();
        names.iter().filter_map(|s| s["name"].as_str()).map(|n| (n.to_owned(), if self.mcp_off.contains(n) { "disabled" } else { "connected" })).collect()
    }

    fn handle_control(&mut self, msg: &Value) {
        let id = msg["request_id"].as_str().unwrap_or("").to_owned();
        match msg["request"]["subtype"].as_str() {
            Some("initialize") => {
                let cmds = json!([{"name":"mock-skill","description":"mock","argumentHint":""}]);
                let r = json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"commands":cmds}}});
                self.emit(&r.to_string());
            }
            Some("interrupt") => {
                // idle interrupt: acknowledge only
                let r = json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"still_queued":[]}}});
                self.emit(&r.to_string());
            }
            Some("remote_control") => {
                // Remote Control on: answer with a fake link (nothing leaves this machine).
                let url = format!("https://mock.invalid/code/{}", self.session_id);
                let r = json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"session_url":url,"connect_url":url,"environment_id":"env_mock","bridge_session_id":"bridge_mock"}}});
                self.emit(&r.to_string());
            }
            Some("mcp_status") => {
                let servers: Vec<Value> = self.mcp_servers().into_iter().map(|(name, status)| json!({"name":name,"status":status,"source":"user"})).collect();
                let r = json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"mcpServers":servers}}});
                self.emit(&r.to_string());
            }
            Some("mcp_toggle") => {
                let name = msg["request"]["serverName"].as_str().unwrap_or("").to_owned();
                let r = if self.mcp_servers().iter().any(|(n, _)| *n == name) {
                    if msg["request"]["enabled"] == false {
                        self.mcp_off.insert(name);
                    } else {
                        self.mcp_off.remove(&name);
                    }
                    json!({"type":"control_response","response":{"subtype":"success","request_id":id}})
                } else {
                    json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":format!("Server not found: {name}")}})
                };
                self.emit(&r.to_string());
            }
            Some("stop_task") => {
                let task = msg["request"]["task_id"].as_str().unwrap_or("").to_owned();
                let before = self.tasks.len();
                self.tasks.retain(|(t, _)| *t != task);
                if self.tasks.len() < before {
                    self.emit_tasks();
                    self.emit(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{}}}).to_string());
                } else {
                    self.emit(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":format!("No task found with ID: {task}")}}).to_string());
                }
            }
            Some("get_context_usage") => {
                let row = |id: &str, name: &str, tokens: u64, kind: &str| json!({"id":id,"name":name,"tokens":tokens,"kind":kind});
                let rows = json!([
                    row("system_prompt", "System prompt", 2700, "used"),
                    row("system_tools", "System tools", 7100, "used"),
                    row("system_tools_deferred", "System tools (deferred)", 16400, "deferred"),
                    row("memory_files", "Memory files", 900, "used"),
                    row("skills", "Skills", 6200, "used"),
                    row("messages", "Messages", 12100, "used"),
                    row("autocompact_buffer", "Autocompact buffer", 33000, "buffer"),
                    row("free_space", "Free space", 138000, "free"),
                ]);
                let r = json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"categories":rows,"totalTokens":29000,"maxTokens":200000}}});
                self.emit(&r.to_string());
            }
            Some("set_peer_delivery" | "rename_session") => {
                self.log_response(msg);
                self.emit(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{}}}).to_string());
            }
            Some("decide_held_peer_message") => {
                self.log_response(msg);
                let deliver = msg["request"]["decision"] == "deliver";
                let state = if deliver { "released" } else { "dropped" };
                let outcome = if deliver { Value::Null } else { json!("denied") };
                self.emit(&json!({"type":"system","subtype":"peer_message_hold","state":state,"outcome":outcome,"hold_id":msg["request"]["hold_id"],"lane":"socket","from":"uds:mock","session_id":self.session_id}).to_string());
                self.emit(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{}}}).to_string());
                if deliver {
                    self.replay_plain("peer_receive");
                }
            }
            _ => {
                let r = json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"mock: unsupported"}});
                self.emit(&r.to_string());
            }
        }
    }

    fn emit_tasks(&mut self) {
        let tasks: Vec<Value> = self.tasks.iter().map(|(id, d)| json!({"task_id":id,"task_type":"local_bash","description":d})).collect();
        self.emit(&json!({"type":"system","subtype":"background_tasks_changed","tasks":tasks,"session_id":self.session_id}).to_string());
    }

    fn fix(&self, line: &str, old_sid: &str) -> String {
        line.replace(old_sid, &self.session_id)
    }

    fn run_turn(&mut self) {
        let name = self.scenario[self.turn % self.scenario.len()].clone();
        if let Some(n) = name.strip_prefix("stream:") {
            return self.run_stream(n.parse().unwrap_or(200));
        }
        if let Some(n) = name.strip_prefix("todos:") {
            // A TodoWrite checklist (one done, one in progress, two pending), then a streamed reply.
            let todos = json!([
                {"content":"Read the existing code","status":"completed","activeForm":"Reading the existing code"},
                {"content":"Add the resize handles","status":"in_progress","activeForm":"Adding the resize handles"},
                {"content":"Wire up the effort picker","status":"pending","activeForm":"Wiring up the effort picker"},
                {"content":"Run the tests","status":"pending","activeForm":"Running the tests"}
            ]);
            let msg = json!({"type":"assistant","message":{"id":"msg_todo","model":self.model,"role":"assistant","content":[{"type":"tool_use","id":"toolu_todo","name":"TodoWrite","input":{"todos":todos}}]},"parent_tool_use_id":null,"session_id":self.session_id});
            self.emit(&msg.to_string());
            return self.run_stream(n.parse().unwrap_or(200));
        }
        if let Some(n) = name.strip_prefix("steered:") {
            // A long list as steering leaves it: much finished, several tasks still marked in progress.
            let done = ["Study the film set", "Rebuild the truck", "Restyle the train", "Put life in the set", "Pen the animals in", "Give the driver a seat"];
            let started = ["Run the film set and judge the stills", "Make the people move like players", "Give every job a point"];
            let todos: Vec<_> = done.iter().map(|t| (t, "completed")).chain(started.iter().map(|t| (t, "in_progress"))).chain([(&"Update docs, run tests and commit", "pending")]).map(|(t, s)| json!({"content":t,"status":s,"activeForm":t})).collect();
            let msg = json!({"type":"assistant","message":{"id":"msg_todo","model":self.model,"role":"assistant","content":[{"type":"tool_use","id":"toolu_todo","name":"TodoWrite","input":{"todos":todos}}]},"parent_tool_use_id":null,"session_id":self.session_id});
            self.emit(&msg.to_string());
            return self.run_stream(n.parse().unwrap_or(200));
        }
        match name.as_str() {
            "perm_allow" | "perm_deny" => self.run_permission(&name),
            "perm_edit" => self.run_perm_edit(),
            "interrupt" => self.run_interrupt(),
            "slow_bash" => self.run_slow_bash(),
            // Two background commands that run until the host stops them.
            "bg_task" => {
                self.tasks = vec![("mockbg1".into(), "Dev server".into()), ("mockbg2".into(), "Watch the tests".into())];
                self.emit_tasks();
                self.reply_and_finish("Both are running in the background.", false);
            }
            "agents" => self.run_agents(),
            "commit" => self.run_commit(),
            "image" => self.run_image(),
            "ask" => self.run_ask(),
            "plan" => self.run_plan(),
            "limit" => self.run_limit(),
            "wrapup" => self.run_wrapup(),
            "shell" => self.run_shell_reply(),
            "error" => self.run_error(),
            // A normal reply, then another session's message starts a turn by itself.
            "peer" => {
                self.replay_plain("simple");
                self.replay_plain("peer_receive");
            }
            // Subscribes with `notify_when_idle` and ends the turn.
            "wait" => self.run_wait(),
            // A normal reply, then a message that is held until the person answers.
            "held" => {
                self.replay_plain("simple");
                self.emit(&json!({"type":"system","subtype":"peer_message_hold","state":"held","hold_id":"hold-1","lane":"socket","from":"uds:mock","from_name":"Other session","cause":"mode-mismatch","can_deliver":true,"preview":{"text":"I changed src/lib.rs; please rebase on it before committing.","total_chars":60,"other_blocks":0,"is_whole":true},"session_id":self.session_id}).to_string());
            }
            other => self.replay_plain(other),
        }
    }

    /// The recorded `notify_when_idle` turn (`idle_wake.jsonl`). When the notice file appears, the turn it woke follows,
    /// opened by `init` alone, with the notice only in the saved session file. Control requests are answered meanwhile.
    fn run_wait(&mut self) {
        let lines = self.load("idle_wake");
        let end = lines.iter().position(|l| l.contains("\"type\": \"result\"")).expect("a result");
        let saved = self.load("idle_notice_saved");
        let sid: Value = serde_json::from_str(&lines[0]).expect("init line");
        let old = sid["session_id"].as_str().unwrap_or_default().to_owned();
        let named = |m: &Mock, l: &str| m.fix(l, &old).replace("ccx-spike-idle-t-default", "Parser fix");
        for l in &lines[1..=end] {
            let l = named(self, l);
            self.emit(&l);
            self.pause();
        }
        self.save(&named(self, &saved[0]));
        let Some(file) = std::env::var_os("MOCK_CLAUDE_NOTICE_FILE").map(std::path::PathBuf::from) else { return };
        while !file.exists() {
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(msg) if msg["type"] == "control_request" => self.handle_control(&msg),
                Err(mpsc::RecvTimeoutError::Disconnected) => std::process::exit(0),
                _ => {}
            }
        }
        self.save(&named(self, &saved[1]));
        self.emit_init();
        for l in &lines[end + 2..] {
            let l = named(self, l);
            self.emit(&l);
            self.pause();
        }
    }

    /// Append a line to the session file under `MOCK_CLAUDE_PROJECTS`.
    fn save(&self, line: &str) {
        let Some(dir) = std::env::var_os("MOCK_CLAUDE_PROJECTS").map(|d| std::path::PathBuf::from(d).join("mock")) else { return };
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{}.jsonl", self.session_id))) {
            let _ = writeln!(f, "{line}");
        }
    }

    /// Lines of a recorded turn, without the init / commands / initialize-response noise.
    fn turn_lines(&self, name: &str) -> (Vec<String>, String) {
        let all = self.load(name);
        let sid = all
            .iter()
            .find_map(|l| serde_json::from_str::<Value>(l).ok().filter(|v| v["subtype"] == "init").and_then(|v| v["session_id"].as_str().map(str::to_owned)))
            .unwrap_or_default();
        let lines = all
            .into_iter()
            .filter(|l| {
                let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
                let skip_sys = v["type"] == "system" && (v["subtype"] == "init" || v["subtype"] == "commands_changed");
                !(skip_sys || (v["type"] == "control_response" && v["response"]["request_id"] == "init1"))
            })
            .collect();
        (lines, sid)
    }

    fn replay_plain(&mut self, name: &str) {
        let (lines, sid) = self.turn_lines(name);
        for l in lines {
            let l = self.fix(&l, &sid);
            self.emit(&l);
            self.pause();
        }
    }

    /// Replay up to and including the first `can_use_tool`, wait for the client's decision, then continue from the
    /// fixture that matches the decision (allow → perm_allow, deny → perm_deny).
    fn run_permission(&mut self, name: &str) {
        let (lines, sid) = self.turn_lines(name);
        let req_ix = lines.iter().position(|l| l.contains("\"can_use_tool\"")).expect("fixture has no can_use_tool");
        for l in &lines[..=req_ix] {
            let l = self.fix(l, &sid);
            self.emit(&l);
            self.pause();
        }
        let req: Value = serde_json::from_str(&lines[req_ix]).unwrap();
        let req_id = req["request_id"].as_str().unwrap_or("").to_owned();
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            match msg["type"].as_str() {
                Some("control_response") if msg["response"]["request_id"] == req_id => {
                    let allow = msg["response"]["response"]["behavior"] == "allow";
                    let (cont_name, ix_marker) = if allow { ("perm_allow", "can_use_tool") } else { ("perm_deny", "can_use_tool") };
                    let (cl, csid) = self.turn_lines(cont_name);
                    let ix = cl.iter().position(|l| l.contains(ix_marker)).unwrap();
                    // The continuation was recorded with its own tool_use_id; keep the one we already announced.
                    let old_tool = serde_json::from_str::<Value>(&cl[ix]).ok().and_then(|v| v["request"]["tool_use_id"].as_str().map(str::to_owned)).unwrap_or_default();
                    let new_tool = req["request"]["tool_use_id"].as_str().unwrap_or("").to_owned();
                    for l in &cl[ix + 1..] {
                        let l = self.fix(l, &csid);
                        let l = if old_tool.is_empty() { l } else { l.replace(&old_tool, &new_tool) };
                        self.emit(&l);
                        self.pause();
                    }
                    return;
                }
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                    return;
                }
                Some("control_request") => self.handle_control(&msg),
                _ => {}
            }
        }
    }

    fn log_response(&self, msg: &Value) {
        if let Ok(p) = std::env::var("MOCK_CLAUDE_RESPONSES_LOG") {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{msg}");
            }
        }
    }

    /// A streamed `Edit` tool call (input arrives as partial JSON), then a `can_use_tool` request carrying suggestions
    /// (one of them a `bypassPermissions` switch the client must never forward), then the outcome of the decision.
    fn run_perm_edit(&mut self) {
        let sid = self.session_id.clone();
        let ev = |e: Value| json!({"type":"stream_event","event":e,"session_id":sid,"parent_tool_use_id":null}).to_string();
        let tool_id = "toolu_mock_edit";
        let input = json!({"file_path":"src/lib.rs","old_string":"let value = compute(a, b);
","new_string":"let value = compute(a, c);
"});
        let full = input.to_string();
        let (h1, h2) = full.split_at(full.len() / 2);
        self.emit(&ev(json!({"type":"message_start","message":{"id":"msg_mock_edit","model":self.model,"role":"assistant","content":[],"usage":{"input_tokens":3,"cache_creation_input_tokens":1200,"cache_read_input_tokens":41800,"output_tokens":1}}})));
        self.emit(&ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":tool_id,"name":"Edit","input":{}}})));
        self.emit(&ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":h1}})));
        self.emit(&ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":h2}})));
        self.emit(&ev(json!({"type":"content_block_stop","index":0})));
        self.emit(&json!({"type":"assistant","message":{"id":"msg_mock_edit","model":self.model,"role":"assistant","content":[{"type":"tool_use","id":tool_id,"name":"Edit","input":input}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
        self.emit(&ev(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})));
        self.emit(&ev(json!({"type":"message_stop"})));
        let req_id = format!("perm-edit-{}", self.turn);
        self.emit(&json!({"type":"control_request","request_id":req_id,"request":{"subtype":"can_use_tool","tool_name":"Edit","display_name":"Edit","input":input,
            "description":"src/lib.rs","decision_reason":"Edits need approval in this mode.",
            "permission_suggestions":[
                {"type":"setMode","mode":"acceptEdits","destination":"session"},
                {"type":"setMode","mode":"bypassPermissions","destination":"session"}],
            "tool_use_id":tool_id}}).to_string());
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            match msg["type"].as_str() {
                Some("control_response") if msg["response"]["request_id"] == req_id.as_str() => {
                    self.log_response(&msg);
                    let allow = msg["response"]["response"]["behavior"] == "allow";
                    if allow && std::env::var_os("MOCK_CLAUDE_APPLY_EDITS").is_some() {
                        // Opt-in: really write the file (replace old_string with new_string, or create it), so checkpoint
                        // tests see a genuine change on disk.
                        if let Some(p) = input["file_path"].as_str() {
                            let old = std::fs::read_to_string(p).unwrap_or_default();
                            let new = match (input["old_string"].as_str(), input["new_string"].as_str()) {
                                (Some(o), Some(n)) if old.contains(o) => old.replacen(o, n, 1),
                                (_, Some(n)) => n.to_owned(),
                                _ => old,
                            };
                            let _ = std::fs::write(p, new);
                        }
                    }
                    let (text, is_error) = if allow {
                        ("The file src/lib.rs has been updated.".to_owned(), false)
                    } else {
                        (msg["response"]["response"]["message"].as_str().unwrap_or("denied").to_owned(), true)
                    };
                    self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"is_error":is_error,"content":text}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
                    self.emit(&json!({"type":"result","subtype":"success","is_error":false,"session_id":sid,"total_cost_usd":0.0,"duration_ms":1,"num_turns":1,"result":"done","usage":{"input_tokens":1,"output_tokens":1}}).to_string());
                    return;
                }
                Some("control_response") => self.log_response(&msg),
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                    return;
                }
                Some("control_request") => self.handle_control(&msg),
                _ => {}
            }
        }
    }

    fn tool_call(&mut self, msg_id: &str, tool_id: &str, name: &str, input: &Value) {
        let msg = json!({"type":"assistant","message":{"id":msg_id,"model":self.model,"role":"assistant","content":[{"type":"tool_use","id":tool_id,"name":name,"input":input}]},"parent_tool_use_id":null,"session_id":self.session_id});
        self.emit(&msg.to_string());
    }

    fn reply_and_finish(&mut self, text: &str, is_error: bool) {
        let sid = self.session_id.clone();
        if !is_error {
            self.emit(&json!({"type":"assistant","message":{"id":format!("msg_end_{}", self.turn),"model":self.model,"role":"assistant","content":[{"type":"text","text":text}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
        }
        let subtype = if is_error { "error_during_execution" } else { "success" };
        self.emit(&json!({"type":"result","subtype":subtype,"is_error":is_error,"session_id":sid,"total_cost_usd":0.0,"duration_ms":1,"num_turns":1,"result":text,"usage":{"input_tokens":1,"output_tokens":1}}).to_string());
    }

    /// Two spawned agents between ordinary calls: one that reports back inside the turn and one left working in the
    /// background after it.
    fn run_agents(&mut self) {
        let result = |m: &mut Mock, id: &str, text: &str, parent: Value| {
            m.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":text}]},"parent_tool_use_id":parent,"session_id":m.session_id}).to_string());
        };
        self.tool_call("msg_read", "toolu_read", "Read", &json!({"file_path":"src/lib.rs"}));
        result(self, "toolu_read", "fn main() {}", Value::Null);
        let search = json!({"description":"Find every parser entry point","subagent_type":"Explore","model":"haiku","prompt":"List the parser entry points."});
        self.tool_call("msg_agent_a", "toolu_agent_a", "Agent", &search);
        let nested = json!({"type":"assistant","message":{"id":"msg_sub","model":self.model,"role":"assistant","content":[{"type":"tool_use","id":"toolu_sub","name":"Grep","input":{"pattern":"fn parse"}}]},"parent_tool_use_id":"toolu_agent_a","session_id":self.session_id});
        self.emit(&nested.to_string());
        result(self, "toolu_sub", "src/lib.rs:1", json!("toolu_agent_a"));
        result(self, "toolu_agent_a", "There are three entry points.", Value::Null);
        let review = json!({"description":"Review the parser changes","subagent_type":"general-purpose","prompt":"Review the diff."});
        self.tool_call("msg_agent_b", "toolu_agent_b", "Agent", &review);
        result(self, "toolu_agent_b", "Async agent launched successfully.\nagentId: mockagent1 (internal ID)\nThe agent is working in the background.", Value::Null);
        self.emit(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"mockagent1","task_type":"local_agent","description":"Review the parser changes"}],"session_id":self.session_id}).to_string());
        self.reply_and_finish("One agent has reported; the reviewer is still working in the background.", false);
    }

    /// A turn that says it committed: a `git commit` call answered with the folder's real `HEAD`, so what reads the
    /// commit finds it. Nothing is committed. For the commit check's card.
    fn run_commit(&mut self) {
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&self.cwd).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
        let (hash, subject) = (git(&["rev-parse", "--short", "HEAD"]), git(&["log", "-1", "--format=%s"]));
        let tool_id = format!("toolu_commit_{}", self.turn);
        self.tool_call("msg_commit", &tool_id, "Bash", &json!({"command": "git commit -m \"...\""}));
        self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"content":format!("[master {hash}] {subject}")}]},"parent_tool_use_id":null,"session_id":self.session_id}).to_string());
        self.reply_and_finish("Committed.", false);
    }

    /// Read on an image file: the tool result carries a base64 PNG block, as the real Read tool's does.
    fn run_image(&mut self) {
        let tool_id = format!("toolu_img_{}", self.turn);
        self.tool_call("msg_img", &tool_id, "Read", &json!({"file_path":"docs/screenshot.png"}));
        let png = include_str!("demo.png.b64").trim();
        self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}]}]},"parent_tool_use_id":null,"session_id":self.session_id}).to_string());
        self.reply_and_finish("That screenshot shows a gradient over a checkerboard.", false);
    }

    /// `AskUserQuestion` through `can_use_tool`, as CLI 2.1.336 does: the answer is an allow whose `updatedInput`
    /// carries `answers`. The response is logged (`MOCK_CLAUDE_RESPONSES_LOG`) and echoed in the tool result.
    fn run_ask(&mut self) {
        let tool_id = format!("toolu_ask_{}", self.turn);
        let input = json!({"questions":[
            {"question":"Which database should the service use?","header":"Database","multiSelect":false,"options":[
                {"label":"Postgres","description":"Relational, runs as its own server"},
                {"label":"SQLite","description":"A single file next to the app"}]},
            {"question":"Which extras do you want?","header":"Extras","multiSelect":true,"options":[
                {"label":"Auth","description":"Sign-in with sessions"},
                {"label":"Metrics","description":"Prometheus endpoint"},
                {"label":"Docs","description":"Generated API docs"}]}
        ]});
        self.tool_call("msg_ask", &tool_id, "AskUserQuestion", &input);
        let req_id = format!("ask-{}", self.turn);
        self.emit(&json!({"type":"control_request","request_id":req_id,"request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":input,"tool_use_id":tool_id,"permission_suggestions":[]}}).to_string());
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            match msg["type"].as_str() {
                Some("control_response") if msg["response"]["request_id"] == req_id.as_str() => {
                    self.log_response(&msg);
                    let r = &msg["response"]["response"];
                    let (text, is_error) = if r["behavior"] == "allow" {
                        let answers = r["updatedInput"]["answers"].as_object().map(|a| a.iter().map(|(q, v)| format!("\"{q}\"=\"{}\"", v.as_str().unwrap_or(""))).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                        (format!("User has answered your questions: {answers}. You can now continue with the user's answers in mind."), false)
                    } else {
                        (r["message"].as_str().unwrap_or("declined").to_owned(), true)
                    };
                    self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"is_error":is_error,"content":text}]},"parent_tool_use_id":null,"session_id":self.session_id}).to_string());
                    self.reply_and_finish("Thanks, going with that.", false);
                    return;
                }
                Some("control_response") => self.log_response(&msg),
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                    return;
                }
                Some("control_request") => self.handle_control(&msg),
                _ => {}
            }
        }
    }

    /// Plan mode's `ExitPlanMode` through `can_use_tool`: approving is an allow (its `updatedPermissions` setMode picks
    /// the next mode), keep planning is a deny with feedback. The response is logged (`MOCK_CLAUDE_RESPONSES_LOG`).
    fn run_plan(&mut self) {
        let tool_id = format!("toolu_plan_{}", self.turn);
        let input = json!({"plan":"# Add a health endpoint

1. Add `GET /health` in `src/server.rs` returning `200 OK`.
2. Register the route next to `/metrics`.
3. Add a test in `tests/http.rs`.

```rust
async fn health() -> &'static str { \"ok\" }
```"});
        self.tool_call("msg_plan", &tool_id, "ExitPlanMode", &input);
        let req_id = format!("plan-{}", self.turn);
        self.emit(&json!({"type":"control_request","request_id":req_id,"request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":input,"tool_use_id":tool_id,"permission_suggestions":[]}}).to_string());
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            match msg["type"].as_str() {
                Some("control_response") if msg["response"]["request_id"] == req_id.as_str() => {
                    self.log_response(&msg);
                    let r = &msg["response"]["response"];
                    let (text, is_error, reply) = if r["behavior"] == "allow" {
                        ("User has approved your plan. You can now start coding.".to_owned(), false, "Plan approved, starting on the health endpoint.")
                    } else {
                        (r["message"].as_str().unwrap_or("rejected").to_owned(), true, "Understood, I'll revise the plan.")
                    };
                    self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"is_error":is_error,"content":text}]},"parent_tool_use_id":null,"session_id":self.session_id}).to_string());
                    self.reply_and_finish(reply, false);
                    return;
                }
                Some("control_response") => self.log_response(&msg),
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                    return;
                }
                Some("control_request") => self.handle_control(&msg),
                _ => {}
            }
        }
    }

    /// A turn refused by the plan's 5-hour limit: a `rejected` window, then the CLI's failure line. Reset is
    /// `MOCK_CLAUDE_LIMIT_RESET_SECS` from now (default 3600; 0 = already reset). Synthetic: shaped after the strings in
    /// the CLI 2.1.336 bundle, not recorded from a real limit hit.
    fn run_limit(&mut self) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let secs: u64 = std::env::var("MOCK_CLAUDE_LIMIT_RESET_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(3600);
        let at = now + secs;
        self.emit(&json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":at,
            "unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":at,"status":"rejected"},"seven_day":{"utilization":0.62,"resetsAt":now + 4 * 86_400,"status":"allowed"}}},"session_id":self.session_id}).to_string());
        self.reply_and_finish("You've hit your session limit · resets soon", true);
    }

    /// A turn that runs out of the 5-hour limit and is allowed to wrap up: `rateLimitGraceActive`, then a normal reply.
    /// Synthetic: shaped after the event schema in the CLI 2.1.337 bundle, not recorded from a real limit.
    fn run_wrapup(&mut self) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let at = now + 3600;
        self.emit(&json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour","utilization":1.0,"resetsAt":at,"rateLimitGraceActive":true,
            "unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":at,"status":"rejected"},"seven_day":{"utilization":0.62,"resetsAt":now + 4 * 86_400,"status":"allowed"}}},"session_id":self.session_id}).to_string());
        self.reply_and_finish("I've saved the work so far. Still to do: run the tests.", false);
    }

    /// Stream the recorded head of the interrupt fixture, then wait for an interrupt request.
    fn run_interrupt(&mut self) {
        let (lines, sid) = self.turn_lines("interrupt");
        let ack = lines.iter().position(|l| l.contains("\"still_queued\"")).expect("no interrupt ack in fixture");
        for l in &lines[..ack] {
            let l = self.fix(l, &sid);
            self.emit(&l);
            self.pause();
        }
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            if msg["type"] == "control_request" && msg["request"]["subtype"] == "interrupt" {
                self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                return;
            }
        }
    }

    /// A Bash call that never ends by itself (V4.2): it finishes only when the host sends `background_tasks` for it, the
    /// way the real CLI does (`backgrounded: true`, then a normal tool_result naming the output file).
    fn run_slow_bash(&mut self) {
        let sid = self.session_id.clone();
        let tool_id = "toolu_mock_slow";
        let input = json!({"command":"sleep 45","description":"A slow command"});
        self.emit(&json!({"type":"assistant","message":{"id":"msg_slow","model":self.model,"role":"assistant","content":[{"type":"tool_use","id":tool_id,"name":"Bash","input":input}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
        loop {
            let Ok(msg) = self.rx.recv() else { std::process::exit(0) };
            match msg["type"].as_str() {
                Some("control_request") if msg["request"]["subtype"] == "background_tasks" && msg["request"]["tool_use_id"] == tool_id => {
                    let id = msg["request_id"].as_str().unwrap_or("bg");
                    self.emit(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"backgrounded":true}}}).to_string());
                    let text = "Command was manually backgrounded by user with ID mock1. Output is written to mock-output.txt";
                    self.emit(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tool_id,"is_error":false,"content":text}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
                    self.reply_and_finish("The command is running in the background.", false);
                    return;
                }
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                    return;
                }
                Some("control_request") => self.handle_control(&msg),
                _ => {}
            }
        }
    }

    /// A turn that fails: a short reply, then an `error_during_execution` result.
    fn run_error(&mut self) {
        let sid = self.session_id.clone();
        self.emit(&json!({"type":"assistant","message":{"id":"msg_err","model":self.model,"role":"assistant","content":[{"type":"text","text":"Something went wrong."}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
        self.emit(&json!({"type":"result","subtype":"error_during_execution","is_error":true,"session_id":sid,"total_cost_usd":0.0,"duration_ms":1,"num_turns":1,"usage":{"input_tokens":1,"output_tokens":1}}).to_string());
    }

    fn emit_interrupt_tail(&mut self, request_id: &str) {
        let (lines, sid) = self.turn_lines("interrupt");
        let ack = lines.iter().position(|l| l.contains("\"still_queued\"")).unwrap();
        for l in &lines[ack..] {
            let mut l = self.fix(l, &sid);
            if l.contains("\"still_queued\"") {
                l = json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":{"still_queued":[]}}}).to_string();
            }
            self.emit(&l);
            self.pause();
        }
    }

    /// Synthetic long reply made of `n` deltas of varied markdown. Honours interrupts between deltas.
    fn run_stream(&mut self, n: usize) {
        const PIECES: [&str; 15] = [
            "## Section\n\n", "Some **bold** text, ", "`inline_code()` ", "and a [link](https://example.com).\n\n",
            "- item one\n", "- item *two*\n", "- item three\n\n",
            "```rust\n", "fn main() {\n", "    let v: Vec<u32> = (0..10).collect();\n", "    println!(\"{}\", v.len());\n", "}\n", "```\n\n",
            "A closing sentence that is long enough to wrap onto more than one line when the window is narrow. ", "\n\n",
        ];
        self.run_stream_with(n, &PIECES);
    }

    /// A reply with shell blocks, for the terminal's Run button: one bash block, one PowerShell block.
    fn run_shell_reply(&mut self) {
        const PIECES: [&str; 13] = [
            "Run these two checks:\n\n", "```bash\n", "echo from-bash\n", "echo second line\n", "```\n\n",
            "Then this one:\n\n", "```powershell\n", "Get-Date -Format yyyy\n", "cmd /c exit 3\n", "```\n\n",
            "And a Rust block, which has no Run button:\n\n", "```rust\nfn main() {}\n```\n\n", "Tell me what they print.",
        ];
        self.run_stream_with(PIECES.len(), &PIECES);
    }

    fn run_stream_with(&mut self, n: usize, pieces: &[&str]) {
        let sid = self.session_id.clone();
        let ev = |e: Value| json!({"type":"stream_event","event":e,"session_id":sid,"parent_tool_use_id":null}).to_string();
        self.emit(&ev(json!({"type":"message_start","message":{"id":"msg_mock","model":self.model,"role":"assistant","content":[],"usage":{"input_tokens":3,"cache_creation_input_tokens":1200,"cache_read_input_tokens":41800,"output_tokens":1}}})));
        self.emit(&ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})));
        let mut full = String::new();
        for i in 0..n {
            if let Ok(msg) = self.rx.try_recv() {
                if msg["type"] == "control_request" && msg["request"]["subtype"] == "interrupt" {
                    return self.emit_interrupt_tail(msg["request_id"].as_str().unwrap_or("int"));
                }
            }
            let p = pieces[i % pieces.len()];
            full.push_str(p);
            self.emit(&ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":p}})));
            self.pause();
        }
        self.emit(&json!({"type":"assistant","message":{"id":"msg_mock","model":self.model,"role":"assistant","content":[{"type":"text","text":full}]},"parent_tool_use_id":null,"session_id":sid}).to_string());
        self.emit(&ev(json!({"type":"content_block_stop","index":0})));
        self.emit(&ev(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":37}})));
        self.emit(&ev(json!({"type":"message_stop"})));
        self.emit(&json!({"type":"result","subtype":"success","is_error":false,"session_id":sid,"total_cost_usd":0.0,"duration_ms":1,"num_turns":1,"result":"ok","usage":{"input_tokens":1,"output_tokens":n}}).to_string());
    }
}
