//! The cargo workspace as `cargo metadata` shows it: which package a file belongs to and which packages a change
//! can affect.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Cargo's arguments that print what [`Workspace::from_metadata`] reads.
pub const METADATA: [&str; 4] = ["metadata", "--no-deps", "--format-version", "1"];

#[derive(Debug)]
struct Package {
    name: String,
    dir: String,
    /// The workspace packages it depends on, in any way.
    deps: Vec<String>,
}

#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
    packages: Vec<Package>,
    /// Tested whatever changed: `[workspace.metadata.ccx.check] always = [..]`.
    always: Vec<String>,
    /// `used-by = { bin-package = ["tester", ..] }`: tests of the listed packages run a package's program, which cargo
    /// does not see as a dependency.
    used_by: BTreeMap<String, Vec<String>>,
}

/// Where a changed file counts.
#[derive(Debug, PartialEq)]
pub enum Owner<'a> {
    Package(&'a str),
    /// Outside every package (a lock file, a shared fixture): any of them may read it.
    All,
    /// A Markdown file outside every package.
    Nothing,
}

/// What a set of changed files can affect.
#[derive(Debug, Default, PartialEq)]
pub struct Affected {
    /// The packages holding a changed file.
    pub changed: BTreeSet<String>,
    /// The packages to test.
    pub test: BTreeSet<String>,
    /// The changed file that makes it every package.
    pub all_because: Option<String>,
}

/// A comparable form of a Windows path: forward slashes, lower case, no `\\?\` and no trailing slash.
fn norm(p: &str) -> String {
    let p = p.replace('\\', "/");
    p.strip_prefix("//?/").unwrap_or(&p).trim_end_matches('/').to_lowercase()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

impl Workspace {
    /// Read the output of `cargo metadata` ([`METADATA`]); warnings around the JSON line are skipped.
    pub fn from_metadata(output: &str) -> Result<Workspace, String> {
        let v: Value = output.lines().find(|l| l.starts_with('{')).and_then(|l| serde_json::from_str(l).ok()).ok_or("cargo metadata printed no JSON")?;
        let root = v["workspace_root"].as_str().ok_or("cargo metadata named no workspace root")?;
        let list = v["packages"].as_array().ok_or("cargo metadata listed no packages")?;
        let names: BTreeSet<&str> = list.iter().filter_map(|p| p["name"].as_str()).collect();
        let packages = list
            .iter()
            .filter_map(|p| {
                let manifest = Path::new(p["manifest_path"].as_str()?);
                let deps = p["dependencies"].as_array().map(|d| d.iter().filter(|d| d["path"].is_string()).filter_map(|d| d["name"].as_str()).filter(|d| names.contains(d)).map(str::to_owned).collect()).unwrap_or_default();
                Some(Package { name: p["name"].as_str()?.to_owned(), dir: norm(&manifest.parent()?.to_string_lossy()), deps })
            })
            .collect();
        let config = &v["metadata"]["ccx"]["check"];
        let used_by = config["used-by"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), strings(v))).collect()).unwrap_or_default();
        Ok(Workspace { root: PathBuf::from(root), packages, always: strings(&config["always"]), used_by })
    }

    pub fn names(&self) -> BTreeSet<String> {
        self.packages.iter().map(|p| p.name.clone()).collect()
    }

    /// Do other packages' tests run this package's program, so that it has to be built first?
    pub fn is_used_by_tests(&self, name: &str) -> bool {
        self.used_by.contains_key(name)
    }

    /// Where the file at the absolute path `file` counts.
    pub fn owner(&self, file: &Path) -> Owner<'_> {
        let file = norm(&file.to_string_lossy());
        let root = norm(&self.root.to_string_lossy());
        if let Some(rel) = file.strip_prefix(&root).and_then(|r| r.strip_prefix('/')) {
            if matches!(rel, "cargo.toml" | "cargo.lock") || rel.starts_with(".cargo/") || rel.starts_with("rust-toolchain") {
                return Owner::All;
            }
        }
        let inside = |dir: &str| file.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
        match self.packages.iter().filter(|p| inside(&p.dir)).max_by_key(|p| p.dir.len()) {
            Some(p) => Owner::Package(&p.name),
            None if file.ends_with(".md") => Owner::Nothing,
            None => Owner::All,
        }
    }

    /// The packages `name`'s tests use: itself, what it depends on, and the programs it runs, all the way down.
    pub fn uses(&self, name: &str) -> BTreeSet<String> {
        let (mut seen, mut next) = (BTreeSet::new(), vec![name.to_owned()]);
        while let Some(n) = next.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            next.extend(self.packages.iter().filter(|p| p.name == n).flat_map(|p| p.deps.iter().cloned()));
            next.extend(self.used_by.iter().filter(|(_, users)| users.contains(&n)).map(|(used, _)| used.clone()));
        }
        seen
    }

    /// What `files` (name to show, absolute path) can affect.
    pub fn affected(&self, files: &[(String, PathBuf)]) -> Affected {
        let mut out = Affected::default();
        for (shown, path) in files {
            match self.owner(path) {
                Owner::Package(p) => {
                    out.changed.insert(p.to_owned());
                }
                Owner::All => {
                    out.all_because.get_or_insert_with(|| shown.clone());
                }
                Owner::Nothing => {}
            }
        }
        if out.all_because.is_some() {
            out.test = self.names();
        } else if !files.is_empty() {
            out.test = self.packages.iter().filter(|p| self.uses(&p.name).iter().any(|u| out.changed.contains(u)) || self.always.contains(&p.name)).map(|p| p.name.clone()).collect();
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// `core` <- `mid`; `slow` and `docs` stand alone; `mock` is a program `mid`'s tests run.
    pub(crate) fn metadata(root: &Path) -> String {
        let root = root.to_string_lossy().replace('\\', "/");
        let pkg = |name: &str, deps: &[&str]| json!({ "name": name, "manifest_path": format!("{root}/{name}/Cargo.toml"), "dependencies": deps.iter().map(|d| json!({ "name": d, "path": format!("{root}/{d}") })).chain([json!({ "name": "serde" })]).collect::<Vec<_>>() });
        let meta = json!({ "workspace_root": root, "packages": [pkg("core", &[]), pkg("mid", &["core"]), pkg("slow", &[]), pkg("docs", &[]), pkg("mock", &[])], "metadata": { "ccx": { "check": { "always": ["docs", "gone"], "used-by": { "mock": ["mid"] } } } } });
        format!("warning: something\n{meta}\n")
    }

    fn affected(files: &[&str]) -> (Vec<String>, Option<String>) {
        let root = Path::new("C:/w");
        let w = Workspace::from_metadata(&metadata(root)).unwrap();
        let a = w.affected(&files.iter().map(|f| ((*f).to_owned(), root.join(f))).collect::<Vec<_>>());
        (a.test.into_iter().collect(), a.all_because)
    }

    #[test]
    fn a_change_reaches_what_depends_on_it() {
        assert_eq!(affected(&["core/src/lib.rs"]).0, ["core", "docs", "mid"]);
        assert_eq!(affected(&["mid/tests/api.rs"]).0, ["docs", "mid"]);
        assert_eq!(affected(&["mock/src/main.rs"]).0, ["docs", "mid", "mock"]);
        assert_eq!(affected(&["README.md", "docs2/x.md"]).0, ["docs"]);
        assert_eq!(affected(&[]).0, Vec::<String>::new());
    }

    #[test]
    fn a_shared_file_reaches_everything() {
        for file in ["Cargo.lock", ".cargo/config.toml", "fixtures/a.jsonl", "rust-toolchain.toml"] {
            let (test, why) = affected(&[file]);
            assert_eq!((test.len(), why.as_deref()), (5, Some(file)));
        }
    }

    #[test]
    fn paths_compare_as_windows_does() {
        let w = Workspace::from_metadata(&metadata(Path::new("C:/w"))).unwrap();
        assert_eq!(w.owner(Path::new(r"c:\W\Core\src\lib.rs")), Owner::Package("core"));
        assert_eq!(w.uses("mid").into_iter().collect::<Vec<_>>(), ["core", "mid", "mock"]);
    }
}
