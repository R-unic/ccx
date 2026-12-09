//! Dev tool: replay recorded command output through a filter. `cargo run -q -p ccx-filter --example replay -- <dir>`.
//! Each file in `<dir>` is named `<filter id>_<n>.txt` (`dotnet-build_1.txt`) and holds one recorded result. Prints the
//! calls, raw characters and filtered characters per filter id, and how many were lossy. The exit code is not
//! recorded, so a run counts as failed when the text says so (`Build FAILED`, `Failed!`, `: error `).

use std::collections::BTreeMap;

fn error_lines(s: &str) -> std::collections::HashSet<&str> {
    s.lines().filter(|l| l.contains(": error ")).map(str::trim).collect()
}

fn main() {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("usage: replay <dir>");
        std::process::exit(2);
    };
    let ids = ccx_filter::ALL;
    let mut totals: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(kind) = name.split('_').next() else { continue };
        let Some(id) = ids.iter().copied().find(|i| i.name() == kind) else { continue };
        let Ok(raw) = std::fs::read_to_string(entry.path()) else { continue };
        let failed = raw.contains("Build FAILED") || raw.contains("Failed!") || raw.contains(": error ");
        let f = ccx_filter::filter(id, &raw, i32::from(failed));
        let t = totals.entry(kind.to_owned()).or_default();
        t.0 += 1;
        t.1 += raw.chars().count();
        t.2 += f.text.chars().count();
        t.3 += usize::from(f.lossy);
        // A distinct error line of the raw text must survive.
        let lost = error_lines(&raw).difference(&error_lines(&f.text)).count();
        if lost > 0 {
            println!("LOST {lost} error lines: {name}");
            if std::env::var_os("REPLAY_SHOW").is_some() {
                println!("--- filtered ---\n{}\n--- raw ---\n{raw}\n---", f.text);
            }
        }
    }
    for (kind, (n, raw, out, lossy)) in totals {
        let saved = if raw == 0 { 0.0 } else { 100.0 * (raw as f64 - out as f64) / raw as f64 };
        println!("{kind}: {n} calls, raw {raw}, filtered {out}, saved {saved:.1} %, lossy {lossy}");
    }
}
