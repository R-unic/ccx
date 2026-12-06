//! Finds the mock programs for tests.
use std::path::PathBuf;

/// `name` is the program without its suffix, e.g. `mock-claude`.
pub(crate) fn exe(name: &str) -> PathBuf {
    // Newer cargo puts test binaries under `build/<pkg>/<hash>/out`, older under `deps`, so search every ancestor.
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let start = std::env::current_exe().unwrap();
    let found = start.ancestors().skip(1).map(|d| d.join(&file)).find(|c| c.exists());
    found.unwrap_or_else(|| panic!("build the mock first: cargo build -p {name} (looked above {})", start.display()))
}
