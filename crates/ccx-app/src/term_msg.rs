//! The message sent to Claude when a command run from the terminal panel finishes (M8.2): the command, its exit code
//! and its output, filtered by `ccx-filter` and capped. Pure; the caller saves the unfiltered output when this
//! reports that something was dropped.

use ccx_term::Lang;

/// What the message needs to know about a finished (or snapshotted) run.
pub struct Run<'a> {
    pub lang: Lang,
    pub command: &'a str,
    /// `None`: the command still runs and this is its output so far.
    pub exit: Option<i32>,
    pub output: &'a str,
}

pub struct Message {
    pub text: String,
    /// The filter dropped lines with information in them: the caller should save the raw output and call
    /// [`Message::with_full_output`].
    pub lossy: bool,
}

fn fence(label: &str, body: &str) -> String {
    // A longer fence than any run of backticks in the body keeps the block closed.
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat((longest + 1).max(3));
    format!("{f}{label}\n{}\n{f}", body.trim_end_matches('\n'))
}

fn lang_label(l: Lang) -> &'static str {
    match l {
        Lang::PowerShell => "powershell",
        Lang::Bash => "bash",
        Lang::Cmd => "cmd",
    }
}

/// The filter for a one-line command, as the Bash hook would pick it; anything else gets the generic one.
pub(crate) fn filter_for(command: &str) -> ccx_filter::FilterId {
    let one_line = !command.trim().contains('\n');
    one_line
        .then(|| ccx_filter::split_words(command.trim()))
        .flatten()
        .and_then(|argv| ccx_filter::classify(&argv))
        .unwrap_or(ccx_filter::FilterId::Generic)
}

pub fn build(run: &Run) -> Message {
    let filtered = ccx_filter::filter(filter_for(run.command), run.output, run.exit.unwrap_or(0));
    let head = match run.exit {
        Some(0) => "I ran this in the terminal. It finished with exit code 0:".to_owned(),
        Some(c) => format!("I ran this in the terminal. It failed with exit code {c}:"),
        None => "I ran this in the terminal and it is still running. The output so far:".to_owned(),
    };
    let body = filtered.text.trim_end();
    let out = if body.is_empty() { "It printed nothing.".to_owned() } else { format!("Output:\n\n{}", fence("", body)) };
    let text = format!("{head}\n\n{}\n\n{out}", fence(lang_label(run.lang), run.command));
    Message { text, lossy: filtered.lossy }
}

impl Message {
    /// Add where the unfiltered output was saved.
    pub fn with_full_output(mut self, path: &str) -> Message {
        self.text = format!("{}\n\n(Shortened. The full output is in {path}.)", self.text);
        self.lossy = false;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<'a>(command: &'a str, exit: Option<i32>, output: &'a str) -> Run<'a> {
        Run { lang: Lang::PowerShell, command, exit, output }
    }

    #[test]
    fn success_message_is_exact() {
        let m = build(&run("Get-Date", Some(0), "Tuesday\n"));
        assert_eq!(
            m.text,
            "I ran this in the terminal. It finished with exit code 0:\n\n```powershell\nGet-Date\n```\n\nOutput:\n\n```\nTuesday\n```"
        );
        assert!(!m.lossy);
    }

    #[test]
    fn failure_reports_the_exit_code() {
        let m = build(&run("cargo build", Some(101), "error[E0425]: cannot find value `x`\n"));
        assert!(m.text.starts_with("I ran this in the terminal. It failed with exit code 101:"), "{}", m.text);
        assert!(m.text.contains("error[E0425]"));
    }

    #[test]
    fn send_now_says_it_is_still_running() {
        let m = build(&run("npm run dev", None, "ready on :3000\n"));
        assert!(m.text.starts_with("I ran this in the terminal and it is still running. The output so far:"));
        assert!(m.text.ends_with("```\nready on :3000\n```"), "{}", m.text);
    }

    #[test]
    fn no_output_says_so() {
        let m = build(&run("mkdir x", Some(0), ""));
        assert!(m.text.ends_with("It printed nothing."), "{}", m.text);
    }

    #[test]
    fn fences_grow_around_backticks() {
        let m = build(&run("echo", Some(0), "a ``` b\n"));
        assert!(m.text.contains("````\na ``` b\n````"), "{}", m.text);
    }

    #[test]
    fn huge_output_is_shortened_and_points_at_the_full_text() {
        let raw: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let m = build(&run("some-tool", Some(0), &raw));
        assert!(m.lossy);
        assert!(m.text.len() < raw.len() / 3);
        let m = m.with_full_output("C:/x/tee/1.txt");
        assert!(m.text.ends_with("(Shortened. The full output is in C:/x/tee/1.txt.)"));
    }

    #[test]
    fn a_known_command_gets_its_own_filter() {
        let raw = "On branch main\nYour branch is up to date with 'origin/main'.\n\nnothing to commit, working tree clean\n";
        let m = build(&run("git status", Some(0), raw));
        assert!(!m.text.contains("Your branch is up to date"), "{}", m.text);
    }
}
