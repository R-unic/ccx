//! Permission rules (X5): syntax check, the rule list across scopes, an approximate matcher, shadowing and hygiene
//! warnings, and edits through the safe writer.
//!
//! The matcher is built from the CLI's documented rule forms and is **approximate** (the UI says so): the CLI is the
//! authority. Precedence used: deny beats ask beats allow, whichever scope the rule is in.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::scope::Scope;
use crate::writer::{self, Error};

/// Strongest first, so `Ord` gives precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Behavior {
    Deny,
    Ask,
    Allow,
}

impl Behavior {
    pub const ALL: [Behavior; 3] = [Behavior::Deny, Behavior::Ask, Behavior::Allow];
    /// The key under `permissions`.
    pub fn key(self) -> &'static str {
        match self {
            Behavior::Deny => "deny",
            Behavior::Ask => "ask",
            Behavior::Allow => "allow",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub tool: String,
    pub spec: Option<String>,
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.spec {
            Some(s) => write!(f, "{}({s})", self.tool),
            None => f.write_str(&self.tool),
        }
    }
}

fn is_shell(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell")
}

fn is_file_tool(tool: &str) -> bool {
    matches!(tool, "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit")
}

/// Parse and syntax-check one rule: `Tool`, `Tool(specifier)`, `Bash(prefix:*)`, path globs for the file tools,
/// `WebFetch(domain:host)`, `mcp__server__tool`.
pub fn parse(s: &str) -> Result<Rule, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("The rule is empty.".into());
    }
    let (tool, spec) = match s.find('(') {
        None => (s, None),
        Some(i) => {
            let Some(inner) = s[i + 1..].strip_suffix(')') else { return Err("A rule with a specifier must end with `)`.".into()) };
            let mut depth = 0i32;
            let mut prev = ' ';
            for c in inner.chars() {
                if prev != '\\' {
                    depth += (c == '(') as i32 - (c == ')') as i32;
                    if depth < 0 {
                        break;
                    }
                }
                prev = c;
            }
            if depth != 0 {
                return Err("Unbalanced parentheses in the specifier.".into());
            }
            if inner.trim().is_empty() {
                return Err("The specifier is empty; write the bare tool name instead.".into());
            }
            (&s[..i], Some(inner.to_owned()))
        }
    };
    if tool.is_empty() || !tool.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '*')) {
        return Err(format!("\"{tool}\" is not a tool name (letters, digits, `_`, `-`)."));
    }
    if tool.starts_with("mcp__") && spec.is_some() {
        return Err("MCP rules take no specifier: `mcp__server`, `mcp__server__tool`.".into());
    }
    if let Some(sp) = &spec {
        match tool {
            "WebFetch" => match sp.strip_prefix("domain:") {
                Some(d) if !d.trim().is_empty() && !d.contains('/') => {}
                _ => return Err("WebFetch rules look like `WebFetch(domain:example.com)`.".into()),
            },
            t if is_shell(t) => {
                if let Some(i) = sp.find(":*") {
                    if i + 2 != sp.len() {
                        return Err("`:*` is only allowed at the end of a command prefix.".into());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Rule { tool: tool.to_owned(), spec })
}

// ---- matching --------------------------------------------------------------------------------------------------------

/// What a tool call is, for matching: the tool name and its one argument that rules look at (the command for `Bash`, the
/// path for file tools, the URL for `WebFetch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub tool: String,
    pub arg: String,
}

impl Call {
    pub fn new(tool: &str, arg: &str) -> Call {
        Call { tool: tool.to_owned(), arg: arg.to_owned() }
    }

    /// From a tool's JSON input as the stream carries it.
    pub fn from_input(tool: &str, input: &Value) -> Call {
        let key = match tool {
            t if is_shell(t) => "command",
            "WebFetch" => "url",
            "NotebookEdit" => "notebook_path",
            t if is_file_tool(t) => "file_path",
            _ => "",
        };
        Call::new(tool, input.get(key).and_then(Value::as_str).unwrap_or(""))
    }
}

/// Where relative paths and `~` resolve to.
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    pub cwd: Option<String>,
    pub home: Option<String>,
}

/// One step of a wildcard pattern.
enum Tok {
    Lit(char),
    /// `?`: one character but `/`.
    One,
    /// `*` in a path: anything but `/`.
    Name,
    /// Anything.
    Any,
    /// `**/`: nothing, or whole folders.
    Dirs,
}

/// Does the whole of `text` match? Tracks every position the pattern can have reached, so a pattern with many stars
/// costs its length times the text's, not an exponential search.
fn matched(pat: &[Tok], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let mut at = vec![false; text.len() + 1];
    at[0] = true;
    for tok in pat {
        let mut next = vec![false; at.len()];
        let mut open = false; // a run of the wildcard is under way
        for i in 0..at.len() {
            match tok {
                Tok::Lit(c) => next[i] = i > 0 && at[i - 1] && text[i - 1] == *c,
                Tok::One => next[i] = i > 0 && at[i - 1] && text[i - 1] != '/',
                Tok::Name => {
                    open = at[i] || (open && text[i - 1] != '/');
                    next[i] = open;
                }
                Tok::Any => {
                    open |= at[i];
                    next[i] = open;
                }
                Tok::Dirs => {
                    next[i] = at[i] || (open && text[i - 1] == '/');
                    open |= at[i];
                }
            }
        }
        if !next.contains(&true) {
            return false;
        }
        at = next;
    }
    at[text.len()]
}

/// `*` = anything but `/`, `**` = anything (`**/` whole folders only), `?` = one character but `/`.
pub fn glob(pat: &str, text: &str) -> bool {
    let mut toks = Vec::new();
    let mut chars = pat.chars().peekable();
    while let Some(c) = chars.next() {
        toks.push(match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if chars.next_if_eq(&'/').is_some() {
                    Tok::Dirs
                } else {
                    Tok::Any
                }
            }
            '*' => Tok::Name,
            '?' => Tok::One,
            c => Tok::Lit(c),
        });
    }
    matched(&toks, text)
}

/// In shell specifiers `*` matches anything (including `/` and spaces) and `?` is itself.
fn wild(pat: &str, text: &str) -> bool {
    matched(&pat.chars().map(|c| if c == '*' { Tok::Any } else { Tok::Lit(c) }).collect::<Vec<_>>(), text)
}

fn drive_of(p: &str) -> Option<char> {
    let mut c = p.chars();
    c.next().filter(|d| d.is_ascii_alphabetic() && c.next() == Some(':'))
}

fn is_abs(p: &str) -> bool {
    p.starts_with(['/', '\\']) || drive_of(p).is_some()
}

/// A path in the form rules are matched in, as the CLI does: forward slashes, `C:\x` as `/c/x`, `.` and `..` resolved.
fn posix(p: &str) -> String {
    let mut p = p.replace('\\', "/");
    if let Some(d) = drive_of(&p) {
        p = format!("/{}{}", d.to_ascii_lowercase(), &p[2..]);
    }
    let root = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." if out.last().is_some_and(|s| *s != "..") => {
                out.pop();
            }
            ".." if root => {}
            s => out.push(s),
        }
    }
    format!("{}{}", if root { "/" } else { "" }, out.join("/"))
}

fn join_cwd(cwd: &str, rest: &str) -> String {
    format!("{}/{rest}", cwd.replace('\\', "/").trim_end_matches('/'))
}

/// `any_depth`: a deny or ask rule for a relative folder also covers folders of that name further down.
fn path_matches(spec: &str, path: &str, ctx: &Ctx, any_depth: bool) -> bool {
    let spec = spec.replace('\\', "/");
    let under = |base: &Option<String>, rest: &str| base.as_deref().map_or_else(|| rest.to_owned(), |b| join_cwd(b, rest));
    let mut deeper = None;
    let pat = if let Some(rest) = spec.strip_prefix("~/") {
        under(&ctx.home, rest)
    } else if let Some(rest) = spec.strip_prefix("//") {
        // Absolute from the file system root: `//c/x` on Windows.
        if drive_of(rest).is_some() { rest.to_owned() } else { format!("/{rest}") }
    } else if let Some(rest) = spec.strip_prefix('/') {
        // Relative to the folder of the settings file's project.
        under(&ctx.cwd, rest)
    } else if is_abs(&spec) || spec.starts_with("**/") {
        spec.clone()
    } else if let Some(rest) = spec.strip_prefix("./") {
        under(&ctx.cwd, rest)
    } else if !spec.contains('/') {
        format!("**/{spec}") // a bare name matches anywhere, like gitignore
    } else {
        deeper = any_depth.then(|| format!("**/{spec}"));
        under(&ctx.cwd, &spec)
    };
    let full = if is_abs(path) { path.to_owned() } else { under(&ctx.cwd, path) };
    let norm = |p: &str| if cfg!(windows) { posix(p).to_lowercase() } else { posix(p) };
    let full = norm(&full);
    std::iter::once(pat).chain(deeper).any(|p| glob(&norm(&p), &full))
}

/// Split a shell command into its simple commands at `&&`, `||`, `;`, `|`, `&` and newlines outside quotes and not
/// escaped. The `&` of a redirection (`2>&1`, `&>`) is part of its command.
pub fn split_command(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote) = (Vec::new(), String::new(), None::<char>);
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                cur.push(c);
            }
            (None | Some('"'), '\\') => {
                cur.push(c);
                cur.extend(it.next());
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                cur.push(c);
            }
            (None, '&') if cur.ends_with(['>', '<']) || it.peek() == Some(&'>') => cur.push(c),
            (None, '&' | '|') => {
                if it.peek() == Some(&c) || (c == '|' && it.peek() == Some(&'&')) {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            (None, ';' | '\n') => out.push(std::mem::take(&mut cur)),
            (None, c) => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

/// Words that run the command that follows them.
const WRAPPERS: [&str; 9] = ["timeout", "time", "nice", "nohup", "stdbuf", "command", "builtin", "noglob", "xargs"];

/// Every command a deny or ask rule is checked against: each simple command, also those inside substitutions and
/// subshells, and what follows a wrapper or a variable assignment.
fn denied_forms(cmd: &str) -> Vec<String> {
    let mut forms = split_command(cmd);
    forms.extend(cmd.split(['(', ')', '`']).filter(|_| cmd.contains(['(', '`'])).flat_map(split_command));
    let behind: Vec<String> = forms
        .iter()
        .flat_map(|f| {
            let words: Vec<&str> = f.split_whitespace().collect();
            let wrapped = words.first().is_some_and(|w| w.contains('=') || WRAPPERS.contains(w));
            (1..if wrapped { words.len() } else { 0 }).map(move |i| words[i..].join(" "))
        })
        .collect();
    forms.extend(behind);
    forms.push(cmd.trim().to_owned());
    forms
}

/// A trailing `:*` is a trailing ` *`, which also covers the bare command.
fn shell_one(spec: &str, cmd: &str) -> bool {
    let spec = spec.trim();
    let spec = match spec.strip_suffix(":*").map(str::trim_end) {
        Some("") => "*".to_owned(),
        Some(p) => format!("{p} *"),
        None => spec.to_owned(),
    };
    if !spec.contains('*') {
        return spec == cmd;
    }
    wild(&spec, cmd) || spec.strip_suffix(" *").is_some_and(|head| wild(head, cmd))
}

fn host_of(url: &str) -> String {
    let s = url.split_once("://").map_or(url, |x| x.1);
    // Web URLs read `\` as `/`.
    let s = s.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let s = s.rsplit_once('@').map_or(s, |x| x.1);
    let host = match s.strip_prefix('[').and_then(|v6| v6.split_once(']')) {
        Some((v6, _)) => v6,
        None => s.split(':').next().unwrap_or(""),
    };
    host.trim_end_matches('.').to_lowercase()
}

/// `domain:` matches one host. `*.example.com` is every subdomain (not the domain itself); a `*` elsewhere stays within
/// one label.
fn domain_matches(pat: &str, host: &str) -> bool {
    let pat = pat.trim().trim_end_matches('.').to_lowercase();
    if pat == "*" {
        return true;
    }
    if let Some(parent) = pat.strip_prefix("*.") {
        return host.strip_suffix(parent).is_some_and(|sub| sub.len() > 1 && sub.ends_with('.'));
    }
    let (p, h): (Vec<&str>, Vec<&str>) = (pat.split('.').collect(), host.split('.').collect());
    p.len() == h.len() && p.iter().zip(&h).all(|(p, h)| wild(p, h))
}

fn mcp_tool_matches(rule_tool: &str, call_tool: &str) -> bool {
    if let Some(server) = rule_tool.strip_suffix("__*") {
        return call_tool.starts_with(&format!("{server}__"));
    }
    // `mcp__server` covers every tool of that server; `mcp__server__tool` only that one.
    call_tool == rule_tool || (rule_tool.matches("__").count() == 1 && call_tool.strip_prefix(rule_tool).is_some_and(|r| r.starts_with("__")))
}

/// Does `rule` apply to `call`? For deny and ask rules one simple command of a compound one is enough; for allow rules
/// every simple command must match, and a command with a substitution (`$(…)`, backticks) is never matched.
pub fn matches(rule: &Rule, call: &Call, behavior: Behavior, ctx: &Ctx) -> bool {
    let tool_ok = if rule.tool == "*" {
        true
    } else if rule.tool.starts_with("mcp__") {
        mcp_tool_matches(&rule.tool, &call.tool)
    } else {
        call.tool == rule.tool
    };
    if !tool_ok {
        return false;
    }
    let Some(spec) = &rule.spec else { return true };
    match call.tool.as_str() {
        t if is_shell(t) => {
            let simple = split_command(&call.arg);
            if simple.is_empty() {
                return false;
            }
            if behavior == Behavior::Allow {
                !(call.arg.contains("$(") || call.arg.contains('`')) && simple.iter().all(|c| shell_one(spec, c))
            } else {
                denied_forms(&call.arg).iter().any(|c| shell_one(spec, c))
            }
        }
        t if is_file_tool(t) => path_matches(spec, &call.arg, ctx, behavior != Behavior::Allow),
        "WebFetch" => spec.strip_prefix("domain:").is_some_and(|d| domain_matches(d, &host_of(&call.arg))),
        _ => glob(spec, &call.arg),
    }
}

/// `/path` in the user's own settings is relative to `~/.claude`, not to the project.
fn as_read_from(rule: &Rule, scope: Scope) -> Cow<'_, Rule> {
    match &rule.spec {
        Some(s) if scope == Scope::User && is_file_tool(&rule.tool) && s.starts_with('/') && !s.starts_with("//") => {
            Cow::Owned(Rule { tool: rule.tool.clone(), spec: Some(format!("~/.claude{s}")) })
        }
        _ => Cow::Borrowed(rule),
    }
}

// ---- the rule list ---------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Entry {
    pub behavior: Behavior,
    pub scope: Scope,
    pub file: PathBuf,
    /// The string as written in the file.
    pub raw: String,
    /// `Err` = syntax the CLI would not accept; kept in the list so it can be seen and deleted.
    pub rule: Result<Rule, String>,
}

#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub entries: Vec<Entry>,
    /// `permissions.defaultMode` per scope that sets it. Shown read-only, never changed here.
    pub default_modes: Vec<(Scope, String)>,
    /// Files that exist but do not parse (they are never rewritten).
    pub unreadable: Vec<(Scope, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// No rule matched: the CLI asks (or applies the mode).
    Prompt,
    Rule { behavior: Behavior, by: Vec<usize> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowKind {
    /// A stronger rule (deny over ask over allow) already covers it, so it never takes effect.
    Overridden,
    /// Same behavior and a broader (or identical) rule already covers it.
    Redundant,
}

impl RuleSet {
    /// Read every scope's file. `home` and `folder` as in [`Scope::settings_path`].
    pub fn load(home: &Path, folder: &Path) -> RuleSet {
        let mut set = RuleSet::default();
        for scope in Scope::ALL {
            let file = scope.settings_path(home, folder);
            let map = match writer::read(&file) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(e) => {
                    set.unreadable.push((scope, e.to_string()));
                    continue;
                }
            };
            let Some(perm) = map.get("permissions").and_then(Value::as_object) else { continue };
            if let Some(m) = perm.get("defaultMode").and_then(Value::as_str) {
                set.default_modes.push((scope, m.to_owned()));
            }
            for b in Behavior::ALL {
                for raw in perm.get(b.key()).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                    set.entries.push(Entry { behavior: b, scope, file: file.clone(), raw: raw.to_owned(), rule: parse(raw) });
                }
            }
        }
        set
    }

    /// The decision for a call, and the indexes of the entries that produced it.
    pub fn decide(&self, call: &Call, ctx: &Ctx) -> Decision {
        for b in Behavior::ALL {
            let by: Vec<usize> = self.entries.iter().enumerate().filter(|(_, e)| e.behavior == b && e.rule.as_ref().is_ok_and(|r| matches(&as_read_from(r, e.scope), call, b, ctx))).map(|(i, _)| i).collect();
            if !by.is_empty() {
                return Decision::Rule { behavior: b, by };
            }
        }
        Decision::Prompt
    }

    /// Is entry `i` made pointless by another entry?
    pub fn shadow(&self, i: usize) -> Option<(usize, ShadowKind)> {
        let me = &self.entries[i];
        let mine = me.rule.as_ref().ok()?;
        self.entries.iter().enumerate().find_map(|(j, o)| {
            let theirs = o.rule.as_ref().ok()?;
            if j == i || !covers(theirs, mine) {
                return None;
            }
            if o.behavior < me.behavior {
                Some((j, ShadowKind::Overridden))
            } else if o.behavior == me.behavior && (theirs != mine || j < i) {
                Some((j, ShadowKind::Redundant))
            } else {
                None
            }
        })
    }

    /// For each entry, the latest time (of the `(call, time)` pairs given) at which it matched a call; `None` = never in
    /// those calls, so "unused" for however far back they reach. Entries with bad syntax are always `None`.
    pub fn last_matched(&self, calls: &[(Call, i64)], ctx: &Ctx) -> Vec<Option<i64>> {
        self.entries
            .iter()
            .map(|e| {
                let r = &*as_read_from(e.rule.as_ref().ok()?, e.scope);
                // The index lists calls oldest first: walking backwards, nothing older than a match is checked.
                calls.iter().rev().fold(None, |best, (c, t)| if Some(*t) > best && matches(r, c, e.behavior, ctx) { Some(*t) } else { best })
            })
            .collect()
    }

    /// Hygiene warnings for entry `i`.
    pub fn warnings(&self, i: usize) -> Vec<String> {
        let e = &self.entries[i];
        match &e.rule {
            Err(msg) => vec![format!("Not valid: {msg}")],
            Ok(r) if e.behavior == Behavior::Allow => hygiene(r),
            Ok(_) => vec![],
        }
    }
}

/// Does `a` match everything `b` matches (conservatively)?
fn covers(a: &Rule, b: &Rule) -> bool {
    if a == b || a.tool == "*" {
        return true;
    }
    let tool_covers = if a.tool.starts_with("mcp__") { mcp_tool_matches(&a.tool, &b.tool) } else { a.tool == b.tool };
    if !tool_covers {
        return false;
    }
    match (&a.spec, &b.spec) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(x), Some(y)) if is_shell(&a.tool) => {
            let x = x.trim();
            // `p:*` and `p *` are the same prefix rule.
            match x.strip_suffix(":*").or_else(|| x.strip_suffix(" *").filter(|p| !p.contains('*'))).map(str::trim_end) {
                Some(p) => p.is_empty() || y == p || y.strip_prefix(p).is_some_and(|r| r.starts_with(' ') || r.starts_with(":*")),
                None => x == "*" || x == y,
            }
        }
        (Some(x), Some(y)) if a.tool == "WebFetch" => {
            x == y || x.strip_prefix("domain:").zip(y.strip_prefix("domain:")).is_some_and(|(x, y)| x == "*" || (!y.contains('*') && domain_matches(x, &y.to_lowercase())))
        }
        (Some(x), Some(y)) => x == y || (x.contains('*') && !y.contains('*') && glob(x, y)),
    }
}

const RISKY: [&str; 18] = ["rm", "sudo", "git push", "curl", "wget", "sh", "bash", "zsh", "pwsh", "powershell", "cmd", "eval", "iex", "del", "rmdir", "remove-item", "chmod", "ssh"];

/// Programs that run whatever they are given.
const INTERPRETERS: [&str; 11] = ["python", "python3", "py", "node", "deno", "bun", "perl", "ruby", "npx", "uvx", "env"];

/// Programs whose first word chooses what they do, so a rule must keep it.
const SUBCOMMANDS: [&str; 11] = ["git", "cargo", "npm", "pnpm", "yarn", "docker", "kubectl", "gh", "dotnet", "go", "uv"];

/// Does this program run another command named in its arguments? Then no prefix of it limits what runs.
fn runs_commands(program: &str) -> bool {
    program == "env" || program.contains('=') || WRAPPERS.contains(&program)
}

/// A wildcard rule that leaves the code that runs open: `python:*`, `node -e *`, `timeout 5:*`.
fn runs_any_code(spec: &str) -> bool {
    let (program, rest) = spec.split_once([' ', ':']).unwrap_or((spec, ""));
    let rest = rest.trim_start_matches([' ', ':']);
    runs_commands(program) || (INTERPRETERS.contains(&program) && (rest.starts_with('*') || ["-c", "-e", "-m:", "-m *"].iter().any(|f| rest.starts_with(f))))
}

/// Warnings for an allow rule that is wider than most people mean.
pub fn hygiene(r: &Rule) -> Vec<String> {
    let mut w = Vec::new();
    match (&r.spec, r.tool.as_str()) {
        (_, "*") => w.push("Allows every tool.".to_owned()),
        (None, t) if is_shell(t) => w.push(format!("Allows every {t} command.")),
        (None, t) if is_file_tool(t) && t != "Read" => w.push(format!("Allows {t} on every file.")),
        (None, "WebFetch") => w.push("Allows fetching any site.".to_owned()),
        (Some(s), t) if is_shell(t) => {
            let s = s.trim();
            if matches!(s, "*" | ":*" | "**") {
                w.push(format!("Allows every {t} command."));
            } else {
                let lower = s.to_lowercase();
                if lower.contains('*') {
                    if let Some(p) = RISKY.iter().find(|p| lower.strip_prefix(**p).is_some_and(|r| r.is_empty() || r.starts_with([' ', ':', '*']))) {
                        w.push(format!("A wildcard on `{p}` can do real damage; allow exact commands instead."));
                    }
                    if runs_any_code(&lower) {
                        w.push("A wildcard here lets any code run; allow exact commands instead.".to_owned());
                    }
                    if ["sh", "bash"].iter().any(|x| lower.contains(&format!("| {x}"))) {
                        w.push("Looks like `curl | sh`: it runs whatever the download contains.".to_owned());
                    }
                }
            }
        }
        _ => {}
    }
    w
}

// ---- the narrowest rule for a card -----------------------------------------------------------------------------------

/// The rule "Always allow in this project" would write, and what it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub rule: String,
    pub covers: String,
}

/// The narrowest rule that allows exactly this call, or `None` when no safe exact form exists (a command with `*`,
/// unbalanced parentheses or several commands would mean something else as a rule).
pub fn suggest(tool: &str, input: &Value) -> Option<Suggestion> {
    let call = Call::from_input(tool, input);
    let arg = call.arg.trim();
    let (rule, covers) = if tool.starts_with("mcp__") {
        (tool.to_owned(), "this MCP tool, with any input".to_owned())
    } else if is_shell(tool) {
        // A rule never matches a command with a substitution, so there is no rule to offer for one.
        if arg.is_empty() || arg.contains(['*', '\n', '`']) || arg.contains("$(") || split_command(arg) != [arg] {
            return None;
        }
        (format!("{tool}({arg})"), "only this exact command".to_owned())
    } else if is_file_tool(tool) {
        if arg.is_empty() || arg.contains(['*', '?', '\n']) {
            return None;
        }
        (format!("{tool}({})", rule_path(arg)), "only this file".to_owned())
    } else if tool == "WebFetch" {
        let h = host_of(arg);
        if h.is_empty() || h.contains(['*', ':']) {
            return None;
        }
        (format!("WebFetch(domain:{h})"), format!("every page on {h}"))
    } else {
        (tool.to_owned(), format!("every {tool} call"))
    };
    parse(&rule).ok().map(|_| Suggestion { rule, covers })
}

/// A file as a rule names it. An absolute one starts with `//` (a single `/` means the project folder).
fn rule_path(path: &str) -> String {
    if is_abs(path) {
        format!("/{}", posix(path))
    } else {
        path.replace('\\', "/")
    }
}

/// A wider rule for "allow similar calls": a shell command keeps its program and first argument (a subcommand or script)
/// and allows any further arguments; a file call allows its whole folder. `None` when that is no wider than [`suggest`],
/// when the call has no safe exact form, or when the wider rule would trip a [`hygiene`] warning (`rm`, `curl`, shells).
pub fn suggest_broad(tool: &str, input: &Value) -> Option<Suggestion> {
    let narrow = suggest(tool, input)?;
    let call = Call::from_input(tool, input);
    let arg = call.arg.trim();
    let (rule, covers) = if is_shell(tool) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        let keep = if words.get(1).is_some_and(|w| !w.starts_with('-')) { 2 } else { 1 };
        if words.len() <= keep || arg.contains(['"', '\'']) {
            return None;
        }
        let program = words[0].to_lowercase();
        if runs_commands(&program) || keep == 1 && (SUBCOMMANDS.contains(&program.as_str()) || INTERPRETERS.contains(&program.as_str())) {
            return None;
        }
        let prefix = words[..keep].join(" ");
        (format!("{tool}({prefix}:*)"), format!("`{prefix}` with any arguments"))
    } else if is_file_tool(tool) {
        let path = rule_path(arg);
        // Never a whole drive, file system or home folder.
        let dir = path.rsplit_once('/').map(|(d, _)| d).filter(|d| {
            let below = d.trim_start_matches('/');
            !below.is_empty() && below != "~" && !(d.starts_with("//") && below.len() == 1)
        })?;
        (format!("{tool}({dir}/**)"), format!("every file under {dir}"))
    } else {
        return None;
    };
    let parsed = parse(&rule).ok()?;
    (rule != narrow.rule && hygiene(&parsed).is_empty()).then_some(Suggestion { rule, covers })
}

// ---- edits -----------------------------------------------------------------------------------------------------------

fn permissions_array<'a>(m: &'a mut serde_json::Map<String, Value>, key: &str) -> Result<&'a mut Vec<Value>, Error> {
    let perm = m.entry("permissions").or_insert_with(|| json!({}));
    let perm = perm.as_object_mut().ok_or_else(|| Error::Rejected("`permissions` in this file is not an object; fix it by hand.".into()))?;
    perm.entry(key).or_insert_with(|| json!([])).as_array_mut().ok_or_else(|| Error::Rejected(format!("`permissions.{key}` in this file is not a list; fix it by hand.")))
}

/// Add a rule to a settings file. Rejects bad syntax before anything is written; adding one that is already there
/// changes nothing. Returns whether the file changed.
pub fn add(file: &Path, backups: Option<&Path>, behavior: Behavior, raw: &str) -> Result<bool, Error> {
    let canon = parse(raw).map_err(Error::Rejected)?.to_string();
    writer::edit(file, backups, |m| {
        let list = permissions_array(m, behavior.key())?;
        if !list.iter().any(|v| v.as_str() == Some(&canon)) {
            list.push(Value::String(canon));
        }
        Ok(())
    })
    .map(|(_, changed)| changed)
}

/// Remove a rule (exactly as written) from a settings file. A list left empty is removed too.
pub fn remove(file: &Path, backups: Option<&Path>, behavior: Behavior, raw: &str) -> Result<bool, Error> {
    writer::edit(file, backups, |m| {
        let Some(perm) = m.get_mut("permissions").and_then(Value::as_object_mut) else { return Ok(()) };
        let Some(list) = perm.get_mut(behavior.key()).and_then(Value::as_array_mut) else { return Ok(()) };
        list.retain(|v| v.as_str() != Some(raw));
        if list.is_empty() {
            perm.shift_remove(behavior.key());
        }
        Ok(())
    })
    .map(|(_, changed)| changed)
}

/// Move a rule to another scope's file (added there first, so a failure never loses it).
pub fn move_to(from: &Path, to: &Path, backups: Option<&Path>, behavior: Behavior, raw: &str) -> Result<(), Error> {
    add(to, backups, behavior, raw)?;
    remove(from, backups, behavior, raw).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> Rule {
        parse(s).unwrap()
    }

    fn m(rule: &str, tool: &str, arg: &str, b: Behavior) -> bool {
        matches(&r(rule), &Call::new(tool, arg), b, &Ctx { cwd: Some("/proj".into()), home: Some("/home/u".into()) })
    }

    #[test]
    fn syntax() {
        for ok in ["Bash", "Read", "Bash(git status)", "Bash(npm run test:*)", "Edit(src/**/*.rs)", "WebFetch(domain:example.com)", "mcp__srv__tool", "mcp__srv", "Bash(echo (a))"] {
            assert!(parse(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Bash(", "Bash()", "Bash(a:*b)", "WebFetch(example.com)", "WebFetch(domain:)", "mcp__s__t(x)", "Ba sh", "Bash(x))", "Bash((x)"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(r(" Bash( git status ) ").spec.as_deref(), Some(" git status "));
    }

    #[test]
    fn bash_forms() {
        assert!(m("Bash(git status)", "Bash", "git status", Behavior::Allow));
        assert!(!m("Bash(git status)", "Bash", "git status -s", Behavior::Allow));
        assert!(m("Bash(git status:*)", "Bash", "git status -s", Behavior::Allow));
        assert!(m("Bash(git status:*)", "Bash", "git status", Behavior::Allow));
        assert!(!m("Bash(git:*)", "Bash", "gitk", Behavior::Allow));
        assert!(m("Bash(npm run *)", "Bash", "npm run build --if-present", Behavior::Allow));
        assert!(m("Bash", "Bash", "anything", Behavior::Allow));
        assert!(!m("Read", "Bash", "x", Behavior::Allow));
    }

    #[test]
    fn compound_commands() {
        // allow needs every part to match, deny needs one
        assert!(!m("Bash(git status:*)", "Bash", "git status && rm -rf /", Behavior::Allow));
        assert!(m("Bash(rm:*)", "Bash", "git status && rm -rf /", Behavior::Deny));
        assert!(m("Bash(git status:*)", "Bash", "git status; git status -s", Behavior::Allow));
        assert!(!m("Bash(echo:*)", "Bash", "echo $(rm x)", Behavior::Allow));
        assert!(m("Bash(echo:*)", "Bash", "echo 'a && b'", Behavior::Allow));
        assert_eq!(split_command("a && b | c; d\ne"), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn file_forms() {
        assert!(m("Edit(src/**/*.rs)", "Edit", "/proj/src/a/b.rs", Behavior::Allow));
        assert!(m("Edit(src/**/*.rs)", "Edit", "src/b.rs", Behavior::Allow));
        assert!(!m("Edit(src/*.rs)", "Edit", "/proj/src/a/b.rs", Behavior::Allow));
        assert!(m("Read(*.env)", "Read", "/proj/deep/dir/x.env", Behavior::Deny));
        assert!(m("Read(~/secrets/**)", "Read", "/home/u/secrets/a/b", Behavior::Deny));
        assert!(m("Read(//etc/**)", "Read", "/etc/hosts", Behavior::Deny));
        assert!(m("Read(/docs/**)", "Read", "/proj/docs/x.md", Behavior::Allow));
        assert!(!m("Edit(src/**)", "Edit", "/other/src/x", Behavior::Allow));
    }

    #[test]
    fn web_and_mcp() {
        // As documented: a domain is one host; subdomains need `*.`.
        assert!(m("WebFetch(domain:example.com)", "WebFetch", "https://Example.com./a?b=1", Behavior::Allow));
        assert!(!m("WebFetch(domain:example.com)", "WebFetch", "https://docs.example.com/a", Behavior::Allow));
        assert!(m("WebFetch(domain:*.example.com)", "WebFetch", "https://a.b.example.com/", Behavior::Allow));
        assert!(!m("WebFetch(domain:*.example.com)", "WebFetch", "https://example.com/", Behavior::Allow));
        assert!(m("WebFetch(domain:example.*)", "WebFetch", "https://example.org/", Behavior::Allow));
        assert!(!m("WebFetch(domain:example.*)", "WebFetch", "https://example.evil.com/", Behavior::Allow));
        assert!(!m("WebFetch(domain:example.com)", "WebFetch", "https://evil.com\\@example.com/", Behavior::Allow));
        assert!(!m("WebFetch(domain:example.com)", "WebFetch", "https://notexample.com/", Behavior::Allow));
        assert!(!m("WebFetch(domain:example.com)", "WebFetch", "https://x.com/example.com", Behavior::Allow));
        assert!(m("mcp__srv", "mcp__srv__tool", "", Behavior::Allow));
        assert!(m("mcp__srv__*", "mcp__srv__tool", "", Behavior::Allow));
        assert!(m("mcp__srv__tool", "mcp__srv__tool", "", Behavior::Allow));
        assert!(!m("mcp__srv", "mcp__srv2__tool", "", Behavior::Allow));
        assert!(!m("mcp__srv__a", "mcp__srv__b", "", Behavior::Allow));
    }

    fn set(entries: &[(Behavior, Scope, &str)]) -> RuleSet {
        RuleSet { entries: entries.iter().map(|(b, s, raw)| Entry { behavior: *b, scope: *s, file: PathBuf::new(), raw: raw.to_string(), rule: parse(raw) }).collect(), ..Default::default() }
    }

    #[test]
    fn deny_beats_ask_beats_allow_across_scopes() {
        let s = set(&[(Behavior::Allow, Scope::Local, "Bash(git push:*)"), (Behavior::Ask, Scope::Project, "Bash(git push:*)"), (Behavior::Deny, Scope::User, "Bash(git push --force:*)")]);
        let ctx = Ctx::default();
        assert_eq!(s.decide(&Call::new("Bash", "git push --force origin"), &ctx), Decision::Rule { behavior: Behavior::Deny, by: vec![2] });
        assert_eq!(s.decide(&Call::new("Bash", "git push origin"), &ctx), Decision::Rule { behavior: Behavior::Ask, by: vec![1] });
        assert_eq!(s.decide(&Call::new("Bash", "ls"), &ctx), Decision::Prompt);
    }

    #[test]
    fn shadowing() {
        let s = set(&[(Behavior::Allow, Scope::Local, "Bash(git push origin)"), (Behavior::Deny, Scope::User, "Bash(git push:*)"), (Behavior::Allow, Scope::Local, "Bash(ls)"), (Behavior::Allow, Scope::Project, "Bash(ls)"), (Behavior::Allow, Scope::User, "Bash")]);
        assert_eq!(s.shadow(0), Some((1, ShadowKind::Overridden)));
        assert_eq!(s.shadow(1), None);
        // the bare `Bash` rule makes both `ls` rules redundant; it is itself not shadowed
        assert_eq!(s.shadow(2), Some((4, ShadowKind::Redundant)));
        assert_eq!(s.shadow(3), Some((2, ShadowKind::Redundant)));
        assert_eq!(s.shadow(4), None);
        // identical rules: only the later one is flagged
        let d = set(&[(Behavior::Allow, Scope::User, "Bash(ls)"), (Behavior::Allow, Scope::Local, "Bash(ls)")]);
        assert_eq!(d.shadow(0), None);
        assert_eq!(d.shadow(1), Some((0, ShadowKind::Redundant)));
    }

    #[test]
    fn last_matched_is_the_newest_matching_call() {
        let s = set(&[(Behavior::Allow, Scope::Local, "Bash(git status:*)"), (Behavior::Allow, Scope::Local, "Bash(cargo test)"), (Behavior::Deny, Scope::User, "Bash(rm:*)"), (Behavior::Allow, Scope::User, "Bash(")]);
        let calls = [
            (Call::new("Bash", "git status"), 10),
            (Call::new("Bash", "git status -s"), 30),
            (Call::new("Bash", "git status && rm x"), 20), // allow needs every part to match; deny needs one
            (Call::new("Read", "a"), 99),
        ];
        assert_eq!(s.last_matched(&calls, &Ctx::default()), [Some(30), None, Some(20), None]);
        assert_eq!(s.last_matched(&[], &Ctx::default()), [None, None, None, None]);
    }

    #[test]
    fn hygiene_warnings() {
        for w in ["Bash", "Bash(*)", "Bash(:*)", "Bash(rm:*)", "Bash(git push:*)", "Bash(curl * | sh)", "Edit", "WebFetch", "Write"] {
            assert!(!hygiene(&r(w)).is_empty(), "{w}");
        }
        for fine in ["Bash(git status)", "Bash(npm run test:*)", "Read", "Edit(src/**)", "WebFetch(domain:docs.rs)", "Bash(rm target/x.o)"] {
            assert!(hygiene(&r(fine)).is_empty(), "{fine}");
        }
        assert!(set(&[(Behavior::Allow, Scope::User, "Bash(")]).warnings(0)[0].starts_with("Not valid"));
    }

    #[test]
    fn narrowest_suggestion() {
        let s = suggest("Bash", &json!({"command": "cargo test -p ccx-app"})).unwrap();
        assert_eq!(s.rule, "Bash(cargo test -p ccx-app)");
        assert!(suggest("Bash", &json!({"command": "ls *"})).is_none());
        assert!(suggest("Bash", &json!({"command": "a && b"})).is_none());
        assert!(suggest("Bash", &json!({"command": "echo (x"})).is_none());
        assert_eq!(suggest("Edit", &json!({"file_path": "C:\\p\\a.rs"})).unwrap().rule, "Edit(//c/p/a.rs)");
        assert_eq!(suggest("WebFetch", &json!({"url": "https://docs.rs/x/1"})).unwrap().rule, "WebFetch(domain:docs.rs)");
        assert_eq!(suggest("mcp__a__b", &json!({})).unwrap().rule, "mcp__a__b");
        // the call auto mode's classifier blocked in a real session: a single command, so an exact rule exists
        let gate = json!({"command": "python tools/s_v4_gate.py 1", "run_in_background": true});
        assert_eq!(suggest("Bash", &gate).unwrap().rule, "Bash(python tools/s_v4_gate.py 1)");
        // a suggested rule always matches the call it came from
        let input = json!({"command": "git log --oneline"});
        let rule = parse(&suggest("Bash", &input).unwrap().rule).unwrap();
        assert!(matches(&rule, &Call::from_input("Bash", &input), Behavior::Allow, &Ctx::default()));
    }

    #[test]
    fn broader_suggestion() {
        let gate = json!({"command": "python tools/s_v4_gate.py 1"});
        let b = suggest_broad("Bash", &gate).unwrap();
        assert_eq!(b.rule, "Bash(python tools/s_v4_gate.py:*)");
        let rule = parse(&b.rule).unwrap();
        assert!(matches(&rule, &Call::from_input("Bash", &json!({"command": "python tools/s_v4_gate.py 2 --x"})), Behavior::Allow, &Ctx::default()));
        assert!(!matches(&rule, &Call::from_input("Bash", &json!({"command": "python other.py"})), Behavior::Allow, &Ctx::default()));
        assert_eq!(suggest_broad("Bash", &json!({"command": "cargo test -p x"})).unwrap().rule, "Bash(cargo test:*)");
        assert_eq!(suggest_broad("Bash", &json!({"command": "cargo build --release"})).unwrap().rule, "Bash(cargo build:*)");
        assert!(suggest_broad("Bash", &json!({"command": "make"})).is_none(), "nothing wider than the exact command");
        assert!(suggest_broad("Bash", &json!({"command": "rm -rf x"})).is_none(), "risky programs stay exact");
        assert!(suggest_broad("Bash", &json!({"command": "curl https://a.b/c"})).is_none());
        assert_eq!(suggest_broad("Edit", &json!({"file_path": "C:\\p\\src\\a.rs"})).unwrap().rule, "Edit(//c/p/src/**)");
        assert!(suggest_broad("Edit", &json!({"file_path": "a.rs"})).is_none());
        assert!(suggest_broad("WebFetch", &json!({"url": "https://docs.rs/x"})).is_none());
    }

    #[test]
    fn edits_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("h"), d.path().join("p"));
        let local = Scope::Local.settings_path(&home, &proj);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, r#"{"env":{"A":"1"},"permissions":{"allow":["Read"],"additionalDirectories":["../x"],"defaultMode":"plan"},"other":true}"#).unwrap();
        let bk = d.path().join("bk");
        assert!(add(&local, Some(&bk), Behavior::Allow, " Bash( git status ) ").unwrap());
        assert!(!add(&local, Some(&bk), Behavior::Allow, "Bash( git status )").unwrap()); // already there
        assert!(add(&local, Some(&bk), Behavior::Deny, "Bash(rm:*)").unwrap());
        assert!(add(&local, Some(&bk), Behavior::Allow, "Bash(").is_err());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&local).unwrap()).unwrap();
        assert_eq!(v["env"], json!({"A": "1"}));
        assert_eq!(v["other"], true);
        assert_eq!(v["permissions"]["additionalDirectories"], json!(["../x"]));
        assert_eq!(v["permissions"]["defaultMode"], "plan");
        let set = RuleSet::load(&home, &proj);
        assert_eq!(set.entries.len(), 3);
        assert_eq!(set.default_modes, [(Scope::Local, "plan".to_owned())]);
        let project = Scope::Project.settings_path(&home, &proj);
        let raw = set.entries.iter().find(|e| e.raw.contains("git status")).unwrap().raw.clone();
        move_to(&local, &project, Some(&bk), Behavior::Allow, &raw).unwrap();
        let set = RuleSet::load(&home, &proj);
        assert!(set.entries.iter().any(|e| e.scope == Scope::Project && e.raw.contains("git status")));
        assert!(!set.entries.iter().any(|e| e.scope == Scope::Local && e.raw.contains("git status")));
        assert!(remove(&local, Some(&bk), Behavior::Deny, "Bash(rm:*)").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&local).unwrap()).unwrap();
        assert!(v["permissions"].get("deny").is_none());
    }

    #[test]
    fn wrong_shaped_permissions_are_rejected_not_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("s.json");
        std::fs::write(&f, r#"{"permissions":{"allow":"Read"}}"#).unwrap();
        assert!(add(&f, None, Behavior::Allow, "Bash(ls)").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), r#"{"permissions":{"allow":"Read"}}"#);
    }
}
