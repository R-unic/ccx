//! Dev tool for measuring a filter without building the app: `cargo run -q -p ccx-filter --example filt -- git status`.
//! Runs the command, filters its merged output the way `ccx filter` does and prints it.

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((prog, args)) = argv.split_first() else {
        eprintln!("usage: filt <command> [args...]");
        std::process::exit(2);
    };
    let out = std::process::Command::new(prog).args(args).output().expect("spawn");
    let mut raw = String::from_utf8_lossy(&out.stdout).into_owned();
    raw.push_str(&String::from_utf8_lossy(&out.stderr));
    let id = ccx_filter::classify(&argv).unwrap_or(ccx_filter::FilterId::Generic);
    let f = ccx_filter::filter(id, &raw, out.status.code().unwrap_or(1));
    print!("{}", f.text);
    if f.lossy {
        println!("[lossy]");
    }
}
