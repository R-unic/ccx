//! Hostile tests: the same file spelled two ways, interrupted turns, files that outgrow the snapshot limit and blobs
//! cut short by a crash.

use ccx_checkpoint::{Checkpoints, MAX_FILE_BYTES};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn env() -> (tempfile::TempDir, PathBuf, Checkpoints) {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let cp = Checkpoints::open(t.path().join("cp")).unwrap();
    (t, work, cp)
}

fn edit(cp: &mut Checkpoints, p: &Path, text: &str) {
    cp.track(p).unwrap();
    fs::write(p, text).unwrap();
    cp.finish(p).unwrap();
}

#[test]
fn one_file_under_two_spellings_is_one_file() {
    let (_t, work, mut cp) = env();
    let (upper, lower) = (work.join("Readme.md"), work.join("readme.md"));
    fs::write(&upper, "original").unwrap();
    cp.begin("m1").unwrap();
    edit(&mut cp, &upper, "first");
    edit(&mut cp, &lower, "second");
    let plan = cp.plan_rewind("m1");
    assert_eq!((plan.actions.len(), plan.conflicts().len()), (1, 0));
    cp.apply(&plan, &HashSet::new());
    assert_eq!(fs::read_to_string(&upper).unwrap(), "original");
    assert_eq!(cp.final_states().len(), 1);
    assert_eq!(cp.plan_undo("m1", Some(&lower)).actions.len(), 1);
}

#[test]
fn an_old_interrupted_turn_does_not_license_overwriting_later_work() {
    let (_t, work, mut cp) = env();
    let a = work.join("a.txt");
    fs::write(&a, "v0").unwrap();
    cp.begin("m1").unwrap();
    cp.track(&a).unwrap(); // interrupted: never finished
    cp.begin("m2").unwrap();
    edit(&mut cp, &a, "v1");
    fs::write(&a, "typed by hand").unwrap();
    let plan = cp.plan_rewind("m1");
    assert_eq!(plan.conflicts().len(), 1);
    cp.apply(&plan, &HashSet::new());
    assert_eq!(fs::read_to_string(&a).unwrap(), "typed by hand");
}

#[test]
fn a_file_too_large_to_compare_is_never_taken_for_ours() {
    let (_t, work, mut cp) = env();
    let a = work.join("a.bin");
    fs::write(&a, "small").unwrap();
    cp.begin("m1").unwrap();
    cp.track(&a).unwrap();
    fs::write(&a, vec![1u8; MAX_FILE_BYTES as usize + 1]).unwrap();
    cp.finish(&a).unwrap();
    // Someone else's equally large content: not comparable, so ask first.
    fs::write(&a, vec![2u8; MAX_FILE_BYTES as usize + 1]).unwrap();
    assert_eq!(cp.plan_undo("m1", None).conflicts().len(), 1);
}

#[test]
fn a_blob_cut_short_is_written_again() {
    let (t, work, mut cp) = env();
    let a = work.join("a.txt");
    fs::write(&a, "precious content").unwrap();
    cp.begin("m1").unwrap();
    cp.track(&a).unwrap();
    let blob = fs::read_dir(t.path().join("cp").join("blobs")).unwrap().next().unwrap().unwrap().path();
    fs::write(&blob, "prec").unwrap(); // as after a crash mid-write
    cp.begin("m2").unwrap();
    edit(&mut cp, &a, "changed");
    cp.apply(&cp.plan_rewind("m1"), &HashSet::new());
    assert_eq!(fs::read_to_string(&a).unwrap(), "precious content");
}

#[test]
fn damaged_stores_do_not_panic() {
    let (t, work, mut cp) = env();
    let a = work.join("a.txt");
    fs::write(&a, "v0").unwrap();
    cp.begin("m1").unwrap();
    edit(&mut cp, &a, "v1");
    for blob in fs::read_dir(t.path().join("cp").join("blobs")).unwrap() {
        fs::remove_file(blob.unwrap().path()).unwrap();
    }
    let out = cp.apply(&cp.plan_rewind("m1"), &HashSet::new());
    assert_eq!((out.restored.len(), out.failed.len()), (0, 1));
    assert_eq!(fs::read_to_string(&a).unwrap(), "v1");
    fs::write(t.path().join("cp").join("index.json"), "{\"checkpoints\":[{").unwrap();
    assert!(Checkpoints::open(t.path().join("cp")).unwrap().checkpoints().is_empty());
}
