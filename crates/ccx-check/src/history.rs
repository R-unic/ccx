//! What is remembered per checkout, under `%APPDATA%\ccx\check`: how often each test failed in a full run and passed
//! alone, and the last files `ccx check` passed on.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The last green `ccx check` of a checkout.
#[derive(Debug, Clone, PartialEq)]
pub struct Green {
    /// Git's tree of the working files, untracked ones included.
    pub tree: String,
    /// The packages that were tested.
    pub packages: Vec<String>,
    /// When, in seconds since 1970.
    pub at: u64,
}

pub struct History {
    dir: PathBuf,
}

impl History {
    pub fn new(dir: impl Into<PathBuf>) -> History {
        History { dir: dir.into() }
    }

    pub fn default_dir() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("check"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// One file per checkout, named by a hash (FNV-1a) of its path.
    fn file(&self, checkout: &Path) -> PathBuf {
        let key = checkout.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
        let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
        self.dir.join(format!("{hash:016x}.json"))
    }

    fn read(&self, checkout: &Path) -> Value {
        std::fs::read_to_string(self.file(checkout)).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    /// Temp file and rename; a failure only loses the memory.
    fn write(&self, checkout: &Path, v: &Value) {
        let file = self.file(checkout);
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::create_dir_all(&self.dir).is_ok() && std::fs::write(&tmp, v.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }

    /// Count one more "failed in a full run, passed alone" for each test; returns the counts so far.
    pub fn flaky(&self, checkout: &Path, tests: &[String]) -> Vec<u64> {
        if tests.is_empty() {
            return Vec::new();
        }
        let mut v = self.read(checkout);
        let counts = tests
            .iter()
            .map(|t| {
                let n = v["flaky"][t.as_str()].as_u64().unwrap_or(0) + 1;
                v["flaky"][t.as_str()] = n.into();
                n
            })
            .collect();
        self.write(checkout, &v);
        counts
    }

    pub fn green(&self, checkout: &Path) -> Option<Green> {
        let g = &self.read(checkout)["green"];
        Some(Green { tree: g["tree"].as_str()?.to_owned(), packages: g["packages"].as_array()?.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect(), at: g["at"].as_u64()? })
    }

    pub fn set_green(&self, checkout: &Path, green: &Green) {
        let mut v = self.read(checkout);
        v["green"] = json!({ "tree": green.tree, "packages": green.packages, "at": green.at });
        self.write(checkout, &v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_the_last_green_run_are_kept_per_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let h = History::new(dir.path());
        let (a, b) = (Path::new("C:/a"), Path::new("C:/b"));
        let tests = ["p x".to_owned(), "p y".to_owned()];
        assert_eq!(h.flaky(a, &tests), [1, 1]);
        assert_eq!(h.flaky(Path::new(r"c:\A\"), &tests[..1]), [2]);
        assert_eq!(h.flaky(b, &tests[..1]), [1]);
        assert_eq!(h.green(a), None);
        let green = Green { tree: "abc".into(), packages: vec!["p".into()], at: 7 };
        h.set_green(a, &green);
        assert_eq!((h.green(a), h.green(b)), (Some(green), None));
        assert_eq!(h.flaky(a, &tests[..1]), [3]);
    }
}
