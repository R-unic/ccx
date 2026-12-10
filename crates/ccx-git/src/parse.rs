//! `git status --porcelain=v2 -z --branch` parser. With `-z`, entries are NUL separated; a rename entry (`2`) is
//! followed by one extra NUL-separated field holding the original path. Header lines (`# branch.*`) are NUL separated
//! too.

/// One side of a file's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    None,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Conflict,
    Untracked,
}

impl Change {
    fn from_code(c: char) -> Change {
        match c {
            'A' => Change::Added,
            'M' => Change::Modified,
            'D' => Change::Deleted,
            'R' => Change::Renamed,
            'C' => Change::Copied,
            'T' => Change::TypeChanged,
            'U' => Change::Conflict,
            _ => Change::None,
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            Change::None => " ",
            Change::Added => "A",
            Change::Modified => "M",
            Change::Deleted => "D",
            Change::Renamed => "R",
            Change::Copied => "C",
            Change::TypeChanged => "T",
            Change::Conflict => "U",
            Change::Untracked => "?",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub orig_path: Option<String>,
    /// Index (staged) state and work-tree (unstaged) state.
    pub staged: Change,
    pub unstaged: Change,
}

impl Entry {
    pub fn is_untracked(&self) -> bool {
        self.staged == Change::Untracked
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// `None` when detached.
    pub branch: Option<String>,
    /// Short object id of HEAD (`None` on an unborn branch).
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub entries: Vec<Entry>,
}

impl Status {
    pub fn dirty(&self) -> bool {
        !self.entries.is_empty()
    }

    pub fn detached(&self) -> bool {
        self.branch.is_none() && self.oid.is_some()
    }

    /// "main", "main ↑2 ↓1", "detached 1a2b3c4".
    pub fn label(&self) -> String {
        let mut s = match (&self.branch, &self.oid) {
            (Some(b), _) => b.clone(),
            (None, Some(o)) => format!("detached {o}"),
            (None, None) => "no commits".into(),
        };
        if self.ahead > 0 {
            s.push_str(&format!(" ↑{}", self.ahead));
        }
        if self.behind > 0 {
            s.push_str(&format!(" ↓{}", self.behind));
        }
        s
    }
}

pub fn parse_status(text: &str) -> Status {
    let mut st = Status::default();
    let mut it = text.split('\0').filter(|l| !l.is_empty());
    while let Some(line) = it.next() {
        if let Some(h) = line.strip_prefix("# ") {
            let (k, v) = h.split_once(' ').unwrap_or((h, ""));
            match k {
                "branch.oid" => st.oid = (v != "(initial)").then(|| v.chars().take(7).collect()),
                "branch.head" => st.branch = (v != "(detached)").then(|| v.to_owned()),
                "branch.upstream" => st.upstream = Some(v.to_owned()),
                "branch.ab" => {
                    let mut p = v.split_whitespace();
                    st.ahead = p.next().and_then(|a| a.trim_start_matches('+').parse().ok()).unwrap_or(0);
                    st.behind = p.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
                }
                _ => {}
            }
            continue;
        }
        let kind = line.as_bytes().first().copied();
        match kind {
            // `1 XY sub mH mI mW hH hI path`
            Some(b'1') => {
                let f: Vec<&str> = line.splitn(9, ' ').collect();
                if f.len() == 9 {
                    st.entries.push(entry(f[1], f[8], None));
                }
            }
            // `2 XY sub mH mI mW hH hI Xscore path` then the original path as the next field.
            Some(b'2') => {
                let f: Vec<&str> = line.splitn(10, ' ').collect();
                let orig = it.next().map(str::to_owned);
                if f.len() == 10 {
                    st.entries.push(entry(f[1], f[9], orig));
                }
            }
            // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
            Some(b'u') => {
                let f: Vec<&str> = line.splitn(11, ' ').collect();
                if f.len() == 11 {
                    st.entries.push(Entry { path: f[10].to_owned(), orig_path: None, staged: Change::Conflict, unstaged: Change::Conflict });
                }
            }
            Some(b'?') => {
                if let Some(path) = line.strip_prefix("? ") {
                    st.entries.push(Entry { path: path.to_owned(), orig_path: None, staged: Change::Untracked, unstaged: Change::Untracked });
                }
            }
            _ => {}
        }
    }
    st
}

fn entry(xy: &str, path: &str, orig: Option<String>) -> Entry {
    let mut c = xy.chars().map(|c| if c == '.' { Change::None } else { Change::from_code(c) });
    Entry { path: path.to_owned(), orig_path: orig, staged: c.next().unwrap_or(Change::None), unstaged: c.next().unwrap_or(Change::None) }
}
