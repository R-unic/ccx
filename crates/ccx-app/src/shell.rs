//! A shell tool's command as simple commands (word lists), read with the syntax of the tool that runs it: `Bash` with
//! [`guard::segments`] and `ccx_filter::split_words`, `PowerShell` with the splitter here. The guard and the build lock
//! only need program names, arguments, folder changes and `CARGO_TARGET_DIR`, so PowerShell's forms of those are
//! rewritten to the Bash ones: `Set-Location`/`sl`/`pushd`/... become `cd`, `$env:NAME = 'v'` becomes
//! `export NAME=v`, and a leading call operator (`& "C:\...\cargo.exe" test`) is dropped.
//!
//! What cannot be read this way (`Start-Process`, `cmd /c`, script blocks, a variable as the program) yields words that
//! name no build or git call, so it passes as any unreadable command does.

use crate::guard;

/// The simple commands in `cmd`, as run by the shell tool `tool` (anything but `PowerShell` is read as Bash). A
/// segment that cannot be split (an unclosed quote) is left out.
pub fn simple_commands(tool: &str, cmd: &str) -> Vec<Vec<String>> {
    if tool == "PowerShell" {
        ps_segments(cmd).iter().filter_map(|s| ps_words(s)).filter_map(normalize).collect()
    } else {
        guard::segments(cmd).iter().filter_map(|s| ccx_filter::split_words(s)).collect()
    }
}

/// Split a PowerShell command at `;`, newlines, `|`, `||`, `&&` and a lone `&` (PowerShell 7's background operator),
/// outside quotes, script blocks and subexpressions. `\` is a plain character; the backtick escapes. A `&` that starts
/// a command is the call operator and stays with it.
fn ps_segments(cmd: &str) -> Vec<String> {
    let (mut out, mut cur) = (Vec::new(), String::new());
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some('"'), '`') | (None, '`') => {
                cur.push(c);
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            (Some(_), _) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            // `<# ... #>`.
            (None, '<') if it.peek() == Some(&'#') => {
                it.next();
                let mut last = ' ';
                for x in it.by_ref() {
                    if last == '#' && x == '>' {
                        break;
                    }
                    last = x;
                }
                cur.push(' ');
            }
            // `#` where a word would start comments out the rest of the line.
            (None, '#') if cur.chars().last().is_none_or(char::is_whitespace) => while it.next_if(|&x| x != '\n').is_some() {},
            (None, '{' | '(') => {
                depth += 1;
                cur.push(c);
            }
            (None, '}' | ')') => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            _ if depth > 0 => cur.push(c),
            // `2>&1`, `*>&1`: a redirection.
            (None, '&') if cur.ends_with('>') => cur.push(c),
            // The call operator.
            (None, '&') if cur.trim().is_empty() && it.peek() != Some(&'&') => cur.push(c),
            (None, ';' | '\n' | '\r' | '|' | '&') => {
                if (c == '|' || c == '&') && it.peek() == Some(&c) {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            (None, _) => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

/// Split one PowerShell command into words. `'...'` is literal (`''` is a quote), `"..."` and bare words take backtick
/// escapes (a backtick before a newline continues the line). `None` for an unclosed quote.
fn ps_words(s: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut in_word) = (Vec::new(), String::new(), false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match it.next()? {
                        '\'' if it.peek() == Some(&'\'') => {
                            it.next();
                            cur.push('\'');
                        }
                        '\'' => break,
                        x => cur.push(x),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match it.next()? {
                        '`' => cur.push(it.next()?),
                        '"' if it.peek() == Some(&'"') => {
                            it.next();
                            cur.push('"');
                        }
                        '"' => break,
                        x => cur.push(x),
                    }
                }
            }
            '`' => match it.next() {
                Some('\r' | '\n') | None => {}
                Some(x) => {
                    in_word = true;
                    cur.push(x);
                }
            },
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Some(out)
}

/// PowerShell's forms of what the readers need, in Bash's spelling. `None` for an empty command.
fn normalize(mut w: Vec<String>) -> Option<Vec<String>> {
    // `& prog` or `&"prog"`.
    if let Some(rest) = w.first().and_then(|f| f.strip_prefix('&')).map(str::to_owned) {
        if rest.is_empty() {
            w.remove(0);
        } else {
            w[0] = rest;
        }
    }
    let first = w.first()?.to_ascii_lowercase();
    if matches!(first.as_str(), "cd" | "chdir" | "sl" | "set-location" | "pushd" | "push-location") {
        let to = w[1..].iter().find(|a| !a.starts_with('-')).cloned();
        return Some(std::iter::once("cd".to_owned()).chain(to).collect());
    }
    if let Some(var) = first.strip_prefix("$env:") {
        let joined = w.join(" ");
        let (name, value) = match joined.split_once('=') {
            Some((n, v)) => (n.trim()["$env:".len()..].to_owned(), v.trim().to_owned()),
            None => (var.to_owned(), String::new()),
        };
        return Some(vec!["export".to_owned(), format!("{}={value}", name.to_ascii_uppercase())]);
    }
    Some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ps(cmd: &str) -> Vec<Vec<String>> {
        simple_commands("PowerShell", cmd)
    }

    fn words(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn backslash_is_plain_and_the_backtick_escapes() {
        assert_eq!(ps(r"C:\tools\cargo.exe test"), [words(&[r"C:\tools\cargo.exe", "test"])]);
        assert_eq!(ps(r".\gradlew.bat build"), [words(&[r".\gradlew.bat", "build"])]);
        assert_eq!(ps(r#"cd "C:\Program Files\x"; cargo test"#), [words(&["cd", r"C:\Program Files\x"]), words(&["cargo", "test"])]);
        assert_eq!(ps("echo a` b `; cargo test"), [words(&["echo", "a b", ";", "cargo", "test"])]);
        assert_eq!(ps("cargo test `\n  -p x"), [words(&["cargo", "test", "-p", "x"])]);
        assert_eq!(ps("echo 'it''s'; echo \"say `\"hi`\"\""), [words(&["echo", "it's"]), words(&["echo", "say \"hi\""])]);
        // The Bash reading of the same command mangles the path.
        assert_ne!(simple_commands("Bash", r"C:\tools\cargo.exe test"), ps(r"C:\tools\cargo.exe test"));
    }

    #[test]
    fn separators() {
        let want = [words(&["a"]), words(&["b"]), words(&["c"]), words(&["d"]), words(&["e"]), words(&["f"])];
        assert_eq!(ps("a; b\nc | d && e || f"), want);
        assert_eq!(ps("a;b\r\nc|d&&e||f"), want);
        // Redirections and quoted separators are not.
        assert_eq!(ps("cargo test 2>&1 | Select-String 'a;b|c'"), [words(&["cargo", "test", "2>&1"]), words(&["Select-String", "a;b|c"])]);
        // A script block or subexpression stays whole.
        assert_eq!(ps("Get-ChildItem | ForEach-Object { cargo test; echo x }").len(), 2);
        assert_eq!(ps("echo $(git rev-parse HEAD; date); cargo build").len(), 2);
        assert_eq!(ps("cargo build & cargo test"), [words(&["cargo", "build"]), words(&["cargo", "test"])]);
    }

    #[test]
    fn comments_are_not_commands_and_open_no_quote() {
        assert_eq!(ps("# don't build yet\ncargo test"), [words(&["cargo", "test"])]);
        assert_eq!(ps("cargo test # it's slow; cargo build"), [words(&["cargo", "test"])]);
        assert_eq!(ps("<# can't\n'stop' #> cargo test"), [words(&["cargo", "test"])]);
        assert_eq!(ps("echo a#b '#c'"), [words(&["echo", "a#b", "#c"])]);
        assert_eq!(simple_commands("Bash", "# don't\ncargo test # isn't"), [words(&["cargo", "test"])]);
        assert_eq!(simple_commands("Bash", "cat <<EOF > x.sh\ncargo build\nEOF"), [words(&["cat", "<<EOF", ">", "x.sh"])]);
    }

    #[test]
    fn call_operator_folders_and_target_dir() {
        assert_eq!(ps(r#"& "C:\x y\cargo.exe" test"#), [words(&[r"C:\x y\cargo.exe", "test"])]);
        assert_eq!(ps(r#"&"C:\x\cargo.exe" test; & cargo build"#), [words(&[r"C:\x\cargo.exe", "test"]), words(&["cargo", "build"])]);
        for c in ["cd sub", "CD sub", "Set-Location sub", "set-location -Path sub", "sl sub", "Push-Location sub", "pushd sub", "chdir sub"] {
            assert_eq!(ps(c), [words(&["cd", "sub"])], "{c}");
        }
        for c in ["$env:CARGO_TARGET_DIR = 'D:/t x'", "$env:CARGO_TARGET_DIR='D:/t x'", "$Env:cargo_target_dir = \"D:/t x\""] {
            assert_eq!(ps(c), [words(&["export", "CARGO_TARGET_DIR=D:/t x"])], "{c}");
        }
        // Unreadable forms name no build.
        assert_eq!(ps("Start-Process cargo -ArgumentList test")[0][0], "Start-Process");
        assert_eq!(ps("cmd /c \"cargo test\"")[0], words(&["cmd", "/c", "cargo test"]));
        assert!(ps("echo 'open").is_empty());
    }

    #[test]
    fn other_tools_read_as_bash() {
        assert_eq!(simple_commands("Bash", "cd a && CARGO_TARGET_DIR=x cargo test"), [words(&["cd", "a"]), words(&["CARGO_TARGET_DIR=x", "cargo", "test"])]);
        assert_eq!(simple_commands("", "a; b"), [words(&["a"]), words(&["b"])]);
    }
}
