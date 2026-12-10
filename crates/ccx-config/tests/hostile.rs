//! Hostile rules, calls and settings files. The matcher follows the documented rule syntax
//! (code.claude.com/docs/en/permissions); a suggested rule is written to the user's settings, so it must mean exactly
//! what the card says.

use ccx_config::rules::*;
use ccx_config::writer;
use ccx_config::Scope;
use serde_json::json;
use std::time::{Duration, Instant};

fn ctx() -> Ctx {
    Ctx { cwd: Some(r"C:\proj".into()), home: Some(r"C:\Users\u".into()) }
}

fn m(rule: &str, tool: &str, arg: &str, b: Behavior) -> bool {
    matches(&parse(rule).unwrap(), &Call::new(tool, arg), b, &ctx())
}

#[test]
fn many_stars_do_not_hang() {
    let command = "a ".repeat(4000);
    let path = format!("C:/proj/{}x", "ab/".repeat(1500));
    let t = Instant::now();
    assert!(!m(&format!("Bash({}z)", "* ".repeat(20)), "Bash", &command, Behavior::Allow));
    assert!(!m(&format!("Edit({}z)", "**a".repeat(20)), "Edit", &path, Behavior::Allow));
    assert!(!m(&format!("Edit({}z)", "**/*".repeat(20)), "Edit", &path, Behavior::Allow));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn double_star_slash_means_whole_folders() {
    assert!(!m("Read(.env)", "Read", r"C:\proj\prod.env", Behavior::Deny), "a bare name is a whole name");
    assert!(m("Read(.env)", "Read", r"C:\proj\a\.env", Behavior::Deny));
    assert!(m("Read(**/.env)", "Read", r"C:\proj\.env", Behavior::Deny));
    assert!(!m("Edit(src/**/x.rs)", "Edit", r"C:\proj\src\abcx.rs", Behavior::Allow));
    assert!(m("Edit(src/**/x.rs)", "Edit", r"C:\proj\src\x.rs", Behavior::Allow));
}

#[test]
fn windows_paths_are_matched_in_posix_form() {
    assert!(m("Read(//c/**/.env)", "Read", r"C:\a\b\.env", Behavior::Deny));
    assert!(m("Read(//**/.env)", "Read", r"D:\.env", Behavior::Deny));
    assert!(m("Edit(//c/proj/a.rs)", "Edit", r"C:\Proj\a.rs", Behavior::Allow));
    assert!(m("Edit(C:/proj/a.rs)", "Edit", r"C:\proj\a.rs", Behavior::Allow), "rules written by earlier versions");
    assert!(m("Read(~/.ssh/**)", "Read", r"C:\Users\u\.ssh\id", Behavior::Deny));
}

#[test]
fn dot_dot_does_not_escape_an_allowed_folder() {
    assert!(!m("Edit(src/**)", "Edit", r"C:\proj\src\..\..\Windows\x", Behavior::Allow));
    assert!(!m("Edit(src/**)", "Edit", "src/../secrets", Behavior::Allow));
    assert!(m("Read(secrets/**)", "Read", r"C:\proj\x\..\secrets\k", Behavior::Deny));
}

#[test]
fn a_relative_folder_denies_at_any_depth_but_allows_only_under_the_project() {
    assert!(m("Read(secrets/**)", "Read", r"C:\proj\pkg\secrets\k", Behavior::Deny));
    assert!(!m("Edit(src/**)", "Edit", r"C:\proj\pkg\src\k", Behavior::Allow));
}

#[test]
fn a_leading_slash_in_user_settings_is_the_claude_folder() {
    let set = |scope| RuleSet { entries: vec![Entry { behavior: Behavior::Deny, scope, file: Default::default(), raw: String::new(), rule: parse("Read(/secrets/**)") }], ..Default::default() };
    let call = |p: &str| Call::new("Read", p);
    assert_ne!(set(Scope::User).decide(&call(r"C:\Users\u\.claude\secrets\k"), &ctx()), Decision::Prompt);
    assert_eq!(set(Scope::User).decide(&call(r"C:\proj\secrets\k"), &ctx()), Decision::Prompt);
    assert_ne!(set(Scope::Project).decide(&call(r"C:\proj\secrets\k"), &ctx()), Decision::Prompt);
}

#[test]
fn deny_rules_see_into_wrappers_substitutions_and_assignments() {
    for cmd in [
        "echo $(rm -rf x)",
        "echo `rm x`",
        "(cd a; rm x)",
        "timeout 5 rm x",
        "nice -n 3 rm x",
        "FOO=1 BAR=2 rm x",
        "ls |& rm x",
        "ls 2>&1 | rm x",
        "ls & rm x",
        "ls\nrm x",
        "rm",
    ] {
        assert!(m("Bash(rm:*)", "Bash", cmd, Behavior::Deny), "{cmd}");
        assert!(m("Bash(rm *)", "Bash", cmd, Behavior::Deny), "{cmd}");
    }
    assert!(!m("Bash(rm:*)", "Bash", "echo rm", Behavior::Deny));
}

#[test]
fn quotes_and_escapes_do_not_hide_a_second_command_from_an_allow_rule() {
    for cmd in [r#"echo "a\"" && rm x"#, r"echo \' ; rm x", r#"echo \" && rm x"#, "echo 'a\\' && rm x"] {
        assert!(!m("Bash(echo:*)", "Bash", cmd, Behavior::Allow), "{cmd}");
    }
    assert!(m("Bash(echo:*)", "Bash", r"echo a\;b", Behavior::Allow));
    assert!(m("Bash(cargo test:*)", "Bash", "cargo test 2>&1", Behavior::Allow), "a redirection is not a second command");
    assert!(m("Bash(cargo test:*)", "Bash", "cargo test &> log", Behavior::Allow));
}

#[test]
fn every_suggestion_matches_the_call_it_came_from() {
    let cases = [
        ("Bash", json!({"command": "cargo test 2>&1"})),
        ("Bash", json!({"command": r"find . -name x -exec grep y {} \;"})),
        ("Bash", json!({"command": "git commit -m \"a (b) && c\""})),
        ("Bash", json!({"command": "echo $(date)"})),
        ("Bash", json!({"command": "echo `date`"})),
        ("Bash", json!({"command": "ls;"})),
        ("Bash", json!({"command": "  spaced out  "})),
        ("Edit", json!({"file_path": r"C:\proj\src\a.rs"})),
        ("Edit", json!({"file_path": r"D:\other (1)\a.rs"})),
        ("Read", json!({"file_path": "/etc/hosts"})),
        ("Write", json!({"file_path": "rel/a.rs"})),
        ("WebFetch", json!({"url": "https://user:pw@Docs.RS.:443/x?y#z"})),
        ("mcp__a__b", json!({})),
        ("Glob", json!({})),
    ];
    for (tool, input) in cases {
        for s in [suggest(tool, &input), suggest_broad(tool, &input)].into_iter().flatten() {
            let rule = parse(&s.rule).unwrap_or_else(|e| panic!("{}: {e}", s.rule));
            assert!(matches(&rule, &Call::from_input(tool, &input), Behavior::Allow, &ctx()), "{} does not match {input}", s.rule);
        }
    }
    assert!(suggest("Bash", &json!({"command": "cargo test 2>&1"})).is_some());
    // An absolute path outside the project is not turned into a project-relative rule.
    assert_eq!(suggest("Read", &json!({"file_path": "/etc/hosts"})).unwrap().rule, "Read(//etc/hosts)");
    assert!(!m("Read(//etc/hosts)", "Read", r"C:\proj\etc\hosts", Behavior::Allow));
    assert_eq!(suggest("WebFetch", &json!({"url": "https://evil.com\\@good.com/"})).unwrap().rule, "WebFetch(domain:evil.com)");
}

#[test]
fn the_wider_suggestion_never_opens_the_door() {
    for command in ["python -c print(1)", "python3 -m http.server", "node -e x", "git -C . status", "npm --prefix x test", "env FOO=1 make", "FOO=1 make all", "timeout 5 make all", "nice make all", "xargs rm a", "rm -rf a b", "sudo -u x ls", "npx --yes cowsay hi"] {
        let s = suggest_broad("Bash", &json!({ "command": command }));
        assert!(s.is_none(), "{command} offered {:?}", s.map(|s| s.rule));
    }
    for path in [r"C:\a.txt", "/a.txt", "~/.bashrc"] {
        let s = suggest_broad("Edit", &json!({ "file_path": path }));
        assert!(s.is_none(), "{path} offered {:?}", s.map(|s| s.rule));
    }
    for rule in ["Bash(python:*)", "Bash(python *)", "Bash(node -e *)", "Bash(npx:*)"] {
        assert!(!hygiene(&parse(rule).unwrap()).is_empty(), "{rule}");
    }
    for rule in ["Bash(python tools/x.py:*)", "Bash(python --version)", "Bash(nodemon:*)"] {
        assert!(hygiene(&parse(rule).unwrap()).is_empty(), "{rule}");
    }
}

#[test]
fn parse_survives_garbage() {
    const ATOMS: &[&str] = &["Bash", "Read", "WebFetch", "mcp__", "(", ")", ":*", "*", "**", "/", "\\", "~", ".", "..", " ", "domain:", "é", "'", "\"", "&", ";", "$(", "`", "=", "?", "[", "C:"];
    let mut seed = 0x77_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..20_000 {
        let mut word = || (0..below(8)).map(|_| ATOMS[below(ATOMS.len())]).collect::<String>();
        let (raw, arg) = (word(), word());
        let _ = split_command(&arg);
        for tool in ["Bash", "Read", "WebFetch", "Glob"] {
            let input = json!({ "command": arg, "file_path": arg, "url": arg });
            let _ = (suggest(tool, &input), suggest_broad(tool, &input));
            if let Ok(r) = parse(&raw) {
                // Writing and reading a rule back gives the same rule.
                assert_eq!(parse(&r.to_string()), Ok(r.clone()), "{raw:?}");
                let _ = (matches(&r, &Call::new(tool, &arg), Behavior::Allow, &ctx()), matches(&r, &Call::new(tool, &arg), Behavior::Deny, &ctx()), hygiene(&r));
            }
        }
    }
}

#[test]
fn the_writer_never_loses_a_settings_file() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("s.json");
    for broken in ["[1]", "1", "\"x\"", "{\"a\":1,}", "{\"a\":1}{", "\u{0}", "{\"a\":"] {
        std::fs::write(&f, broken).unwrap();
        assert!(add(&f, None, Behavior::Allow, "Read").is_err(), "{broken:?}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), broken);
    }
    std::fs::write(&f, [0xff, 0xfe, b'{', b'}']).unwrap();
    assert!(add(&f, None, Behavior::Allow, "Read").is_err());
    assert_eq!(std::fs::read(&f).unwrap(), [0xff, 0xfe, b'{', b'}']);
    // Numbers too big for 64 bits and floats must come through an edit unchanged.
    std::fs::write(&f, r#"{"big":18446744073709551615,"float":0.1,"neg":-9223372036854775808}"#).unwrap();
    add(&f, None, Behavior::Allow, "Read").unwrap();
    let text = std::fs::read_to_string(&f).unwrap();
    for kept in ["18446744073709551615", "0.1", "-9223372036854775808"] {
        assert!(text.contains(kept), "{text}");
    }
    // Backups made in the same millisecond must not overwrite each other.
    let bk = d.path().join("bk");
    let made: std::collections::HashSet<_> = (0..20).map(|_| writer::backup(&f, &bk).unwrap()).collect();
    assert_eq!(made.len(), 20);
    assert_eq!(std::fs::read_dir(&bk).unwrap().count(), 20);
}

#[test]
fn writers_at_once_leave_a_whole_file() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("s.json");
    std::fs::write(&f, "{}").unwrap();
    std::thread::scope(|s| {
        for i in 0..8 {
            let f = &f;
            s.spawn(move || {
                for _ in 0..40 {
                    // A rename can be refused while another handle has the file open; it must not tear it.
                    let _ = writer::atomic_write(f, format!("{{\"writer\":{i},\"pad\":\"{}\"}}\n", "x".repeat(20_000 + i)).as_bytes());
                    if let Ok(t) = std::fs::read_to_string(f) {
                        assert!(t == "{}" || serde_json::from_str::<serde_json::Value>(&t).is_ok(), "torn: {} bytes", t.len());
                    }
                }
            });
        }
    });
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "a temporary file was left behind");
}
