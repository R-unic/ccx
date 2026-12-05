//! The generic filter, applied to every command: ANSI and progress redraws out, repeated lines folded, and a head
//! and tail window over very long output that keeps every error-like line from the middle.

use crate::is_signal;

/// Lines of output with ANSI escape sequences removed, `\r` redraws resolved to their final text, trailing spaces
/// trimmed, and blank lines at both ends dropped.
pub fn clean(raw: &str) -> Vec<String> {
    let text = strip_ansi(raw);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| {
            let l = l.strip_suffix('\r').unwrap_or(l);
            // A progress bar redraws with `\r`: only the last state is what a terminal would show.
            let l = l.rsplit('\r').next().unwrap_or(l);
            l.trim_end().to_owned()
        })
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let lead = lines.iter().take_while(|l| l.is_empty()).count();
    lines.drain(..lead);
    lines
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match it.next() {
            // CSI: parameters, then one final byte in @..~.
            Some('[') => {
                for c in it.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // OSC (hyperlinks, titles): up to BEL or ESC \.
            Some(']') => {
                while let Some(c) = it.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && it.peek() == Some(&'\\') {
                        it.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Fold runs of the same line: three or more identical lines become one with ` (×N)`, and runs of blank lines
/// become one blank line. Nothing is lost.
pub fn dedupe(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len() && lines[j] == lines[i] {
            j += 1;
        }
        let n = j - i;
        if lines[i].is_empty() {
            out.push(String::new());
        } else if n >= 3 {
            out.push(format!("{} (×{n})", lines[i]));
        } else {
            out.extend(lines[i..j].iter().cloned());
        }
        i = j;
    }
    out
}

/// Keep the first `head` and last `tail` lines of long output. From the middle, every error-like line survives with
/// two lines of context either side; each gap becomes `… N lines elided …`. Returns whether anything was dropped.
pub fn cap(lines: Vec<String>, head: usize, tail: usize) -> (Vec<String>, bool) {
    // A little slack, so output just over the window is not cut for a saving of a few lines.
    if lines.len() <= head + tail + 20 {
        return (lines, false);
    }
    let n = lines.len();
    let mid = head..n - tail;
    let mut keep = vec![false; n];
    keep[..head].fill(true);
    keep[n - tail..].fill(true);
    for i in mid.clone() {
        if is_signal(&lines[i]) {
            let lo = i.saturating_sub(2).max(mid.start);
            let hi = (i + 3).min(mid.end);
            keep[lo..hi].fill(true);
        }
    }
    let mut out = Vec::with_capacity(head + tail + 8);
    let mut gap = 0;
    for (i, line) in lines.into_iter().enumerate() {
        if keep[i] {
            if gap > 0 {
                out.push(elided(gap));
                gap = 0;
            }
            out.push(line);
        } else {
            gap += 1;
        }
    }
    if gap > 0 {
        out.push(elided(gap));
    }
    (out, true)
}

fn elided(n: usize) -> String {
    format!("… {n} line{} elided …", if n == 1 { "" } else { "s" })
}
