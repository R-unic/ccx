//! Whether a Bash or PowerShell call looks like it writes files (sed -i, a redirection, a Python or Node script that
//! writes), so the run summary counts it as an edit ("Made 2 edits") instead of "ran 2 commands". A text heuristic on
//! the command: it can miss a script that hides its write, and a command that only mentions one of these can match.

use serde_json::Value;

/// Substrings (compared lowercase) that mean a command writes a file.
const WRITE_MARKERS: &[&str] = &[
    "sed -i",
    "sed --in-place",
    "perl -pi",
    "perl -i",
    "tee ",
    "set-content",
    "add-content",
    "out-file",
    "writealltext",
    "writeallbytes",
    "write_text(",
    "write_bytes(",
    "writefilesync(",
    "writefile(",
    "appendfilesync(",
    "git apply",
    "patch -p",
    "new-item",
];

/// Python `open(..., "w")` modes: the quote then a mode that creates, truncates or appends.
const OPEN_MODES: &[&str] = &["'w", "\"w", "'a", "\"a", "'x", "\"x"];

/// True when the tool call is a shell command that looks like it changes a file.
pub(super) fn writes_files(name: &str, input: Option<&Value>) -> bool {
    if !matches!(name, "Bash" | "PowerShell") {
        return false;
    }
    let Some(cmd) = input.and_then(|i| i["command"].as_str()) else { return false };
    command_writes_files(cmd)
}

pub(super) fn command_writes_files(cmd: &str) -> bool {
    let low = cmd.to_lowercase();
    if WRITE_MARKERS.iter().any(|m| low.contains(m)) {
        return true;
    }
    if low.contains("open(") && OPEN_MODES.iter().any(|m| low.contains(&format!(",{m}")) || low.contains(&format!(", {m}")) || low.contains(&format!("mode={m}"))) {
        return true;
    }
    redirects_to_file(&low)
}

/// `> file` or `>> file`: not `2>&1`, `>&2`, `=>`, `->`, and not a discard into `/dev/null`, `$null` or `nul`.
fn redirects_to_file(cmd: &str) -> bool {
    let b = cmd.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c != b'>' {
            continue;
        }
        if i > 0 && matches!(b[i - 1], b'-' | b'=' | b'>' | b'&' | b'<') {
            continue;
        }
        let mut j = i + 1;
        if b.get(j) == Some(&b'>') {
            j += 1;
        }
        if b.get(j) == Some(&b'&') {
            continue;
        }
        let target = cmd[j..].trim_start().split_whitespace().next().unwrap_or("");
        let target = target.trim_matches(|c| c == '"' || c == '\'');
        if target.is_empty() || matches!(target, "/dev/null" | "$null" | "nul" | "/dev/stderr" | "/dev/stdout") {
            continue;
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writing_commands_count_as_edits() {
        for c in [
            "sed -i 's/a/b/' src/x.rs",
            "python -c \"open('a.txt','w').write('x')\"",
            "python - <<'EOF'\nfrom pathlib import Path\nPath('a').write_text('x')\nEOF",
            "echo hi > out.txt",
            "cat x >> log.txt",
            "Set-Content -Path a.txt -Value hi",
            "node -e \"require('fs').writeFileSync('a','b')\"",
            "git apply fix.patch",
            "ls | tee list.txt",
        ] {
            assert!(command_writes_files(c), "{c}");
        }
    }

    #[test]
    fn reading_commands_do_not() {
        for c in ["ls -la", "cargo test 2>&1", "grep a b > /dev/null", "git status", "cat a.txt", "x=>y", "cargo build 2>$null", "python -c \"print(open('a').read())\"", "echo a >&2"] {
            assert!(!command_writes_files(c), "{c}");
        }
    }

    #[test]
    fn only_shell_tools_are_checked() {
        assert!(!writes_files("Read", Some(&json!({ "command": "echo a > b" }))));
        assert!(writes_files("Bash", Some(&json!({ "command": "echo a > b" }))));
        assert!(!writes_files("Bash", None));
    }
}
