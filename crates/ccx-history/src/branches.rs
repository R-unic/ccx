//! X7: the branching structure of a conversation, rebuilt from history files and from ccx's own fork records.
//!
//! Format facts (checked against real CLI 2.1.x files): every message line has `uuid` and `parentUuid` (null at the
//! root), `isSidechain`, and a `type`. Rewinding and re-answering inside one file leaves two lines sharing one
//! `parentUuid`. A forked session (`--resume-session-at` with `--fork-session`) is a new file; the CLI does not say which
//! session it came from, so ccx records `child -> (parent, at_uuid)` in [`crate::State::forks`]. A forked file usually
//! repeats the parent's earlier lines under the same uuids; those copies are recognised and merged into one node.
//! History files are only read.

use crate::index::{is_injected, is_meta, message_text, one_line, user_text};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// One line of a history file that takes part in the parent chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub uuid: String,
    pub parent: Option<String>,
    /// First line of what the person typed; `None` for assistant, tool and attachment lines.
    pub prompt: Option<String>,
    /// An assistant line: a point `--resume-session-at` can continue from.
    pub assistant: bool,
}

#[derive(Deserialize)]
struct Lean {
    uuid: Option<String>,
    #[serde(rename = "parentUuid")]
    parent: Option<String>,
    #[serde(rename = "isSidechain", default)]
    side: bool,
}

/// Every non-sidechain line with a uuid, in file order. Only user lines are parsed in full.
pub fn read_lines(path: &Path) -> Vec<Line> {
    let Ok(f) = File::open(path) else { return Vec::new() };
    let mut out = Vec::new();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("\"uuid\"") {
            continue;
        }
        let prompt = if line.contains("\"type\":\"user\"") {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            let text = (!is_meta(&v) && !is_injected(&v)).then(|| user_text(&v)).flatten().filter(|t| !t.trim().is_empty());
            let (uuid, parent) = (v.get("uuid").and_then(Value::as_str), v.get("parentUuid").and_then(Value::as_str));
            let Some(uuid) = uuid.filter(|_| v.get("isSidechain").and_then(Value::as_bool) != Some(true)) else { continue };
            out.push(Line { uuid: uuid.to_owned(), parent: parent.map(str::to_owned), prompt: text.map(|t| one_line(&t, 90)), assistant: false });
            continue;
        } else {
            None
        };
        let Ok(l) = serde_json::from_str::<Lean>(&line) else { continue };
        if let (Some(uuid), false) = (l.uuid, l.side) {
            out.push(Line { uuid, parent: l.parent, prompt, assistant: line.contains("\"type\":\"assistant\"") });
        }
    }
    out
}

/// ccx's record of a fork it made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Fork {
    pub parent: String,
    /// The message uuid the new session continues from (`--resume-session-at`).
    pub at: String,
    /// Unix seconds.
    pub ts: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub session: String,
    pub uuid: String,
    pub label: String,
    pub parent: Option<usize>,
    pub kids: Vec<usize>,
    /// The last assistant message of this turn: where a fork "from here" continues.
    pub reply: Option<String>,
    /// On the path from the root to the current conversation's last prompt.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
}

/// One row of the flattened view.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Node { ix: usize, depth: usize, branch_point: bool, leaf: bool },
    /// A collapsed run of `n` single-child turns.
    Skipped { n: usize, depth: usize },
}

impl Tree {
    /// Union of the sessions' lines and the recorded forks. `sessions` is `(session id, lines in file order)`;
    /// `current` is the live conversation's session id.
    pub fn build(sessions: &[(String, Vec<Line>)], forks: &BTreeMap<String, Fork>, current: Option<&str>) -> Tree {
        // Parents before children, otherwise the given order. A cycle in the records just falls back to that order.
        let ids: Vec<&str> = sessions.iter().map(|s| s.0.as_str()).collect();
        let mut order: Vec<usize> = Vec::new();
        let mut done: HashSet<&str> = HashSet::new();
        while order.len() < sessions.len() {
            let before = order.len();
            for (i, (id, _)) in sessions.iter().enumerate() {
                if done.contains(id.as_str()) {
                    continue;
                }
                let waits = forks.get(id).is_some_and(|f| ids.contains(&f.parent.as_str()) && !done.contains(f.parent.as_str()));
                if !waits {
                    done.insert(id);
                    order.push(i);
                }
            }
            if order.len() == before {
                for (i, (id, _)) in sessions.iter().enumerate() {
                    if done.insert(id) {
                        order.push(i);
                    }
                }
            }
        }

        let mut t = Tree::default();
        let mut parent_of: HashMap<String, Option<String>> = HashMap::new();
        let mut node_of: HashMap<String, usize> = HashMap::new();
        let mut last_prompt: HashMap<&str, usize> = HashMap::new();
        for &si in &order {
            let (sid, lines) = &sessions[si];
            let fork = forks.get(sid);
            let mut first_new = true;
            for l in lines {
                if parent_of.contains_key(&l.uuid) {
                    continue; // a copy of a line an earlier session already has
                }
                parent_of.insert(l.uuid.clone(), l.parent.clone());
                let Some(p) = &l.prompt else {
                    if l.assistant {
                        if let Some(n) = nearest(&l.uuid, &parent_of, &node_of) {
                            t.nodes[n].reply = Some(l.uuid.clone());
                        }
                    }
                    continue;
                };
                let mut up = l.parent.as_deref().and_then(|u| nearest(u, &parent_of, &node_of));
                if up.is_none() && first_new {
                    up = fork.and_then(|f| nearest(&f.at, &parent_of, &node_of));
                }
                first_new = false;
                let ix = t.nodes.len();
                t.nodes.push(Node { session: sid.clone(), uuid: l.uuid.clone(), label: p.clone(), parent: up, kids: vec![], reply: None, current: false });
                node_of.insert(l.uuid.clone(), ix);
                match up {
                    Some(u) => t.nodes[u].kids.push(ix),
                    None => t.roots.push(ix),
                }
                last_prompt.insert(sid, ix);
            }
        }
        if let Some(mut at) = current.and_then(|c| last_prompt.get(c).copied()) {
            loop {
                t.nodes[at].current = true;
                match t.nodes[at].parent {
                    Some(p) => at = p,
                    None => break,
                }
            }
        }
        t
    }

    pub fn branch_points(&self) -> usize {
        self.nodes.iter().filter(|n| n.kids.len() > 1).count()
    }

    /// Depth-first rows, the current path's child first. Runs of more than `keep` single-child turns are collapsed to
    /// one `Skipped` row (the run's first and last turns stay visible).
    pub fn rows(&self, keep: usize) -> Vec<Row> {
        let mut out = Vec::new();
        let mut stack: Vec<(usize, usize)> = self.roots.iter().rev().map(|&r| (r, 0)).collect();
        while let Some((ix, depth)) = stack.pop() {
            // Walk the linear run starting here.
            let mut run = vec![ix];
            let mut cur = ix;
            while self.nodes[cur].kids.len() == 1 {
                cur = self.nodes[cur].kids[0];
                run.push(cur);
            }
            let end = *run.last().unwrap_or(&ix);
            let hide = if run.len() > keep.max(2) { run.len() - 2 } else { 0 };
            for (k, &r) in run.iter().enumerate() {
                if hide > 0 && k == 1 {
                    out.push(Row::Skipped { n: hide, depth });
                }
                if hide > 0 && (1..=hide).contains(&k) {
                    continue;
                }
                let node = &self.nodes[r];
                out.push(Row::Node { ix: r, depth, branch_point: node.kids.len() > 1, leaf: node.kids.is_empty() });
            }
            let mut kids = self.nodes[end].kids.clone();
            kids.sort_by_key(|&k| !self.nodes[k].current); // current first
            for k in kids.into_iter().rev() {
                stack.push((k, depth + 1));
            }
        }
        out
    }
}

/// Two paths through the tree: what they share, then what only each has (prompt nodes, in order).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Divergence {
    pub common: Vec<usize>,
    pub a_only: Vec<usize>,
    pub b_only: Vec<usize>,
}

impl Tree {
    /// Node indexes from the root down to `ix`.
    pub fn path_to(&self, ix: usize) -> Vec<usize> {
        let mut p = Vec::new();
        let mut cur = Some(ix);
        while let Some(c) = cur.filter(|c| *c < self.nodes.len() && p.len() <= self.nodes.len()) {
            p.push(c);
            cur = self.nodes[c].parent;
        }
        p.reverse();
        p
    }

    /// The end of the branch that starts at `ix`: follow the current path when there is one, else the first child.
    pub fn tip(&self, ix: usize) -> usize {
        let mut cur = ix;
        for _ in 0..self.nodes.len() {
            let n = &self.nodes[cur];
            match n.kids.iter().find(|&&k| self.nodes[k].current).or(n.kids.first()) {
                Some(&k) => cur = k,
                None => break,
            }
        }
        cur
    }

    /// Compare the branches ending at the tips of `a` and `b`.
    pub fn diverge(&self, a: usize, b: usize) -> Divergence {
        if a >= self.nodes.len() || b >= self.nodes.len() {
            return Divergence::default();
        }
        let (pa, pb) = (self.path_to(self.tip(a)), self.path_to(self.tip(b)));
        let n = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        Divergence { common: pa[..n].to_vec(), a_only: pa[n..].to_vec(), b_only: pb[n..].to_vec() }
    }
}

/// The text of the assistant's answer at `uuid` in `path`: its own text, or the nearest earlier text up its parent chain
/// (an answer line that only holds a tool call has none). Reads the file once; call it off the UI thread.
pub fn assistant_text(path: &Path, uuid: &str) -> Option<String> {
    let f = File::open(path).ok()?;
    let mut by: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("\"uuid\"") || !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(u) = v.get("uuid").and_then(Value::as_str) else { continue };
        let parent = v.get("parentUuid").and_then(Value::as_str).map(str::to_owned);
        by.insert(u.to_owned(), (parent, message_text(&v).filter(|t| !t.trim().is_empty())));
    }
    let mut cur = Some(uuid.to_owned());
    for _ in 0..64 {
        let (parent, text) = by.get(cur.as_deref()?)?.clone();
        if text.is_some() {
            return text;
        }
        cur = parent;
    }
    None
}

/// The prompt node at or above `uuid` in the parent chain.
fn nearest(uuid: &str, parent_of: &HashMap<String, Option<String>>, node_of: &HashMap<String, usize>) -> Option<usize> {
    let mut cur = Some(uuid.to_owned());
    let mut guard = 0;
    while let Some(u) = cur {
        if let Some(&n) = node_of.get(&u) {
            return Some(n);
        }
        guard += 1;
        if guard > 100_000 {
            return None;
        }
        cur = parent_of.get(&u).cloned().flatten();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(uuid: &str, parent: Option<&str>, prompt: Option<&str>) -> Line {
        Line { uuid: uuid.into(), parent: parent.map(Into::into), prompt: prompt.map(Into::into), assistant: prompt.is_none() && uuid.starts_with('a') }
    }
    fn fork(parent: &str, at: &str) -> Fork {
        Fork { parent: parent.into(), at: at.into(), ts: 1 }
    }

    /// Session A: p1 -> a1 -> p2 -> a2 -> p3, then a rewind inside the file: p2b hangs off a1 (second branch).
    fn a() -> Vec<Line> {
        vec![
            l("p1", None, Some("first")),
            l("a1", Some("p1"), None),
            l("p2", Some("a1"), Some("second")),
            l("a2", Some("p2"), None),
            l("p3", Some("a2"), Some("third")),
            l("p2b", Some("a1"), Some("second, reworded")),
        ]
    }

    #[test]
    fn in_file_rewind_makes_a_branch_point() {
        let t = Tree::build(&[("A".into(), a())], &BTreeMap::new(), Some("A"));
        assert_eq!(t.nodes.len(), 4);
        assert_eq!(t.roots, vec![0]);
        assert_eq!(t.nodes[0].kids.len(), 2);
        assert_eq!(t.branch_points(), 1);
        // The file's last prompt is p2b, so that path is current.
        let cur: Vec<&str> = t.nodes.iter().filter(|n| n.current).map(|n| n.uuid.as_str()).collect();
        assert_eq!(cur, ["p1", "p2b"]);
        assert_eq!(t.nodes[0].reply.as_deref(), Some("a1"));
        assert_eq!(t.nodes[1].reply.as_deref(), Some("a2"), "p2's own reply, not a later turn's");
        assert_eq!(t.nodes[3].reply, None, "a prompt with no answer yet cannot be forked after");
    }

    #[test]
    fn cross_file_fork_with_copied_lines_merges_the_copies() {
        // B copies A's lines up to a2, then continues with its own prompt.
        let b = vec![l("p1", None, Some("first")), l("a1", Some("p1"), None), l("p2", Some("a1"), Some("second")), l("a2", Some("p2"), None), l("pb", Some("a2"), Some("another way"))];
        let forks = BTreeMap::from([("B".to_owned(), fork("A", "a2"))]);
        // Given child-first on purpose: the build orders parents first.
        let t = Tree::build(&[("B".into(), b), ("A".into(), a())], &forks, Some("B"));
        assert_eq!(t.nodes.len(), 5, "p1, p2, pb, p3, p2b: copies are not duplicated");
        let p2 = t.nodes.iter().position(|n| n.uuid == "p2").unwrap();
        assert_eq!(t.nodes[p2].kids.len(), 2, "p3 (in A) and pb (in B) both continue from p2");
        let pb = t.nodes.iter().find(|n| n.uuid == "pb").unwrap();
        assert_eq!(pb.session, "B");
        assert!(pb.current && t.nodes[p2].current);
    }

    #[test]
    fn cross_file_fork_without_copies_uses_the_recorded_point() {
        let b = vec![l("pb", None, Some("fresh start after fork")), l("ab", Some("pb"), None)];
        let forks = BTreeMap::from([("B".to_owned(), fork("A", "a2"))]);
        let t = Tree::build(&[("A".into(), a()), ("B".into(), b)], &forks, None);
        let pb = t.nodes.iter().position(|n| n.uuid == "pb").unwrap();
        let p2 = t.nodes.iter().position(|n| n.uuid == "p2").unwrap();
        assert_eq!(t.nodes[pb].parent, Some(p2), "a2 resolves to the prompt above it");
        assert!(t.nodes.iter().all(|n| !n.current));
    }

    #[test]
    fn unrelated_sessions_are_separate_roots_and_cycles_do_not_hang() {
        let c = vec![l("c1", None, Some("other"))];
        let t = Tree::build(&[("A".into(), a()), ("C".into(), c)], &BTreeMap::new(), None);
        assert_eq!(t.roots.len(), 2);
        let forks = BTreeMap::from([("A".to_owned(), fork("C", "c1")), ("C".to_owned(), fork("A", "p1"))]);
        let t = Tree::build(&[("A".into(), a()), ("C".into(), vec![l("c1", None, Some("other"))])], &forks, None);
        assert_eq!(t.nodes.len(), 5);
    }

    #[test]
    fn compare_finds_the_shared_start_and_what_each_side_adds() {
        let mut v = vec![l("n0", None, Some("start")), l("n1", Some("n0"), Some("shared step"))];
        v.push(l("x1", Some("n1"), Some("x one")));
        v.push(l("x2", Some("x1"), Some("x two")));
        v.push(l("y1", Some("n1"), Some("y one")));
        let t = Tree::build(&[("S".into(), v)], &BTreeMap::new(), Some("S"));
        let ix = |u: &str| t.nodes.iter().position(|n| n.uuid == u).unwrap();
        let d = t.diverge(ix("x1"), ix("y1"));
        let lab = |v: &[usize]| v.iter().map(|&i| t.nodes[i].label.clone()).collect::<Vec<_>>();
        assert_eq!(lab(&d.common), ["start", "shared step"]);
        assert_eq!(lab(&d.a_only), ["x one", "x two"], "a branch runs to its tip");
        assert_eq!(lab(&d.b_only), ["y one"]);
        // The same branch twice shares everything; a bad index is empty rather than a panic.
        assert!(t.diverge(ix("y1"), ix("y1")).b_only.is_empty());
        assert_eq!(t.diverge(99, 0), Divergence::default());
        assert_eq!(t.path_to(ix("x2")).len(), 4);
    }

    #[test]
    fn assistant_text_falls_back_up_the_chain_past_tool_only_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(
            &p,
            concat!(
                "{\"parentUuid\":\"u1\",\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Here is the plan\"}]}}
",
                "{\"parentUuid\":\"a1\",\"type\":\"assistant\",\"uuid\":\"a2\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Read\",\"input\":{}}]}}
",
            ),
        )
        .unwrap();
        assert_eq!(assistant_text(&p, "a2").as_deref(), Some("Here is the plan"));
        assert_eq!(assistant_text(&p, "a1").as_deref(), Some("Here is the plan"));
        assert_eq!(assistant_text(&p, "zz"), None);
    }

    #[test]
    fn long_linear_runs_collapse_and_current_branch_comes_first() {
        let mut v = vec![l("n0", None, Some("start"))];
        for i in 1..10 {
            v.push(l(&format!("n{i}"), Some(&format!("n{}", i - 1)), Some(&format!("step {i}"))));
        }
        v.push(l("x", Some("n9"), Some("branch x")));
        v.push(l("y", Some("n9"), Some("branch y")));
        let t = Tree::build(&[("S".into(), v)], &BTreeMap::new(), Some("S"));
        let rows = t.rows(4);
        assert!(matches!(rows[0], Row::Node { depth: 0, .. }));
        assert_eq!(rows[1], Row::Skipped { n: 8, depth: 0 });
        assert!(matches!(rows[2], Row::Node { branch_point: true, .. }));
        // `y` is the file's last prompt, so it is listed before `x`.
        let labels: Vec<&str> = rows.iter().filter_map(|r| if let Row::Node { ix, .. } = r { Some(t.nodes[*ix].label.as_str()) } else { None }).collect();
        assert_eq!(labels, ["start", "step 9", "branch y", "branch x"]);
    }

    #[test]
    fn reads_real_shaped_lines_and_skips_sidechains_and_injected_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(
            &p,
            concat!(
                "{\"type\":\"queue-operation\",\"sessionId\":\"s\"}\n",
                "{\"parentUuid\":null,\"isSidechain\":false,\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"hello\\nworld\"}}\n",
                "{\"parentUuid\":\"u1\",\"isSidechain\":false,\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"content\":[]}}\n",
                "{\"parentUuid\":\"a1\",\"isSidechain\":true,\"type\":\"user\",\"uuid\":\"side\",\"message\":{\"content\":\"agent\"}}\n",
                "{\"parentUuid\":\"a1\",\"isSidechain\":false,\"type\":\"user\",\"uuid\":\"inj\",\"origin\":{\"kind\":\"task-notification\"},\"message\":{\"content\":\"<task-notification>\"}}\n",
                "not json with \"uuid\"\n",
            ),
        )
        .unwrap();
        let ls = read_lines(&p);
        assert_eq!(ls.iter().map(|l| l.uuid.as_str()).collect::<Vec<_>>(), ["u1", "a1", "inj"]);
        assert_eq!(ls[0].prompt.as_deref(), Some("hello world"));
        assert_eq!(ls[2].prompt, None, "an injected turn is in the chain but is not a prompt node");
    }
}
