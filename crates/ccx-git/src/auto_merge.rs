//! Merge a session worktree's branch back into the main checkout once its work is committed.

use super::{list_worktrees, run, status};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// One merge at a time: two sessions finishing together would fail on git's index lock.
static MERGING: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoMerge {
    /// Not a session worktree, or it has no commits the main checkout lacks.
    Nothing,
    Merged { branch: String, base: String, commits: usize },
    /// There are commits to merge, but merging now is not safe; the reason, in words.
    Skipped(String),
    /// The two branches conflict. The main checkout was not touched.
    Conflict { branch: String, base: String, files: Vec<String> },
}

/// Merge the branch checked out in `dir` into whatever branch the main checkout is on. Only for worktrees under
/// `<repo>/.claude/worktrees` (the ones sessions make), so a worktree the user set up by hand is never merged. A
/// conflict is found before the merge starts; uncommitted work in either checkout is never overwritten (git refuses).
pub fn auto_merge(dir: &Path) -> AutoMerge {
    try_merge(dir, false).unwrap_or_else(AutoMerge::Skipped)
}

/// Every check of [`auto_merge`] without merging: `Merged` means "would merge these commits now". Touches nothing.
/// Uncommitted work in the way is reported here too.
pub fn auto_merge_preview(dir: &Path) -> AutoMerge {
    try_merge(dir, true).unwrap_or_else(AutoMerge::Skipped)
}

/// Finish with a worktree: merge its branch into the main checkout like [`auto_merge`], then remove the folder and
/// delete the branch. Stops at the first thing that is not safe and says what it did and did not do; a conflict leaves
/// both checkouts as they were, and nothing is removed unless everything is committed and merged. Returns a sentence
/// for the user. The branch is deleted with `-d`, which git itself refuses for unmerged work.
pub fn merge_and_remove(worktree: &Path) -> Result<String, String> {
    let top = run(worktree, &["rev-parse", "--show-toplevel"])?;
    if !top.ok {
        return Err(why(&top));
    }
    let top = PathBuf::from(top.stdout.trim());
    let trees = list_worktrees(&top)?;
    let main = trees.first().ok_or("git lists no worktrees")?;
    let tree = trees.iter().find(|t| same_dir(&t.path, &top)).ok_or("this folder is not a worktree")?;
    if same_dir(&main.path, &top) {
        return Err("this is the main checkout, not a worktree".into());
    }
    let (Some(branch), Some(base)) = (tree.branch.clone(), main.branch.clone()) else {
        return Err("the worktree or the main checkout is not on a branch".into());
    };
    let merged = match auto_merge(&top) {
        AutoMerge::Nothing => "Nothing to merge".to_owned(),
        AutoMerge::Merged { commits, .. } => format!("Merged {commits} commit{} from {branch} into {base}", if commits == 1 { "" } else { "s" }),
        AutoMerge::Skipped(why) => return Err(format!("not merged, so nothing was removed: {why}")),
        AutoMerge::Conflict { files, .. } => return Err(format!("{branch} conflicts with {base} in {}; nothing was changed", files.join(", "))),
    };
    super::remove_worktree(&main.path, &top, &base, false, false).map_err(|e| format!("{merged}, but the worktree stays: {e}"))?;
    // Only a merged branch goes; `-d` refuses anything else, and a failure here costs nothing.
    let deleted = run(&main.path, &["branch", "-d", &branch]).is_ok_and(|o| o.ok);
    Ok(format!("{merged} and removed the worktree{}.", if deleted { " and its branch" } else { "" }))
}

/// The first line git printed about a failure.
fn why(o: &super::Out) -> String {
    o.stderr.lines().chain(o.stdout.lines()).map(str::trim).find(|l| !l.is_empty()).unwrap_or("git failed").to_owned()
}

/// Most files named in a reason; the rest are counted.
const NAMED: usize = 5;

/// The main checkout's uncommitted files that the merged `tree` would change, in words; `None` when none is in the way.
fn in_the_way(main: &Path, base: &str, tree: &str) -> Option<String> {
    let changed = run(main, &["diff", "--name-only", "--no-renames", "-z", &format!("refs/heads/{base}"), tree]).ok().filter(|o| o.ok)?;
    let changed: Vec<&str> = changed.stdout.split('\0').filter(|f| !f.is_empty()).collect();
    let dirty = status(main).ok()??;
    // A wholly untracked folder is one entry, `dir/`.
    let hit = |p: &str| changed.iter().any(|c| *c == p || (p.ends_with('/') && c.starts_with(p)));
    let files: Vec<&str> = dirty.entries.iter().map(|e| e.path.as_str()).filter(|p| hit(p)).collect();
    let more = files.len().saturating_sub(NAMED);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    (!files.is_empty()).then(|| format!("it would overwrite uncommitted changes in the main checkout to {}{more}", files[..files.len().min(NAMED)].join(", ")))
}

pub(super) fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

fn try_merge(dir: &Path, dry: bool) -> Result<AutoMerge, String> {
    let _one = MERGING.lock().unwrap_or_else(PoisonError::into_inner);
    let top = run(dir, &["rev-parse", "--show-toplevel"])?;
    if !top.ok {
        return Ok(AutoMerge::Nothing);
    }
    let top = PathBuf::from(top.stdout.trim());
    let trees = list_worktrees(&top)?;
    let Some(main) = trees.first() else { return Ok(AutoMerge::Nothing) };
    let ours = main.path.join(".claude").join("worktrees");
    if !top.parent().is_some_and(|p| same_dir(p, &ours)) {
        return Ok(AutoMerge::Nothing);
    }
    let Some(tree) = trees.iter().find(|t| same_dir(&t.path, &top)) else { return Ok(AutoMerge::Nothing) };
    let (Some(branch), Some(base)) = (tree.branch.clone(), main.branch.clone()) else { return Ok(AutoMerge::Nothing) };
    let range = format!("refs/heads/{base}..refs/heads/{branch}");
    let count = run(&top, &["rev-list", "--count", &range])?;
    if !count.ok {
        return Err(why(&count));
    }
    let commits: usize = count.stdout.trim().parse().unwrap_or(0);
    if commits == 0 {
        return Ok(AutoMerge::Nothing);
    }
    let dirty = status(&top)?.map_or(0, |s| s.entries.len());
    if dirty > 0 {
        return Err(format!("the worktree has {dirty} uncommitted change(s)"));
    }
    if run(&main.path, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.ok {
        return Err("the main checkout is in the middle of another merge".into());
    }
    // A trial merge in memory: exit 1 with a tree id first means conflicts, listed after it.
    let trial = run(&main.path, &["merge-tree", "--write-tree", "--name-only", "--no-messages", &base, &branch])?;
    if !trial.ok {
        let mut lines = trial.stdout.lines();
        if lines.next().is_some_and(|l| l.len() >= 40 && l.bytes().all(|b| b.is_ascii_hexdigit())) {
            let files = lines.take_while(|l| !l.is_empty()).map(str::to_owned).collect();
            return Ok(AutoMerge::Conflict { branch, base, files });
        }
        return Err(why(&trial));
    }
    let tree = trial.stdout.lines().next().unwrap_or_default();
    if dry {
        if let Some(why) = in_the_way(&main.path, &base, tree) {
            return Err(why);
        }
        return Ok(AutoMerge::Merged { branch, base, commits });
    }
    let merge = run(&main.path, &["merge", "--no-edit", &branch])?;
    if !merge.ok {
        // A hook that rejects the merge commit leaves the merge half done; the check above means it is ours to undo.
        if run(&main.path, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.ok {
            run(&main.path, &["merge", "--abort"])?;
        }
        return Err(in_the_way(&main.path, &base, tree).unwrap_or_else(|| why(&merge)));
    }
    Ok(AutoMerge::Merged { branch, base, commits })
}
