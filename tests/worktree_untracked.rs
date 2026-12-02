use poo::providers::git::{dirty_state, git};
use std::ffi::OsString;
use std::fs;

#[test]
fn dirty_check_keeps_untracked_source_beside_build_output() {
    let root = std::env::temp_dir().join(format!("poo-worktree-untracked-{}", std::process::id()));
    let output = root.join("new-module/build");
    let source = "new-module/part [1]\nsource.rs";
    fs::create_dir_all(&output).unwrap();
    fs::create_dir_all(root.join("all-source")).unwrap();
    assert!(git(&root, &["init", "--quiet"], 10).is_some());
    fs::write(root.join(source), "").unwrap();
    fs::write(output.join("output.o"), "").unwrap();
    fs::write(root.join("all-source/one.rs"), "").unwrap();
    fs::write(root.join("all-source/two.rs"), "").unwrap();

    let dirty = dirty_state(&root, &[output]);
    fs::remove_dir_all(root).unwrap();

    let dirty = dirty.unwrap();
    assert!(dirty.is_dirty());
    assert_eq!(dirty.untracked, vec![OsString::from("all-source/"), OsString::from(source)]);
}
