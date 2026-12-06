use poo::bulk::read_entries_bulk;
use poo::fsutil::{read_entries_std, Entry};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn tmpdir() -> PathBuf {
    let p = std::env::temp_dir().join(format!("poo-bulk-{}-{}", std::process::id(), line!()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn sorted(mut v: Vec<Entry>) -> Vec<Entry> {
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn assert_same(dir: &Path) -> usize {
    let a = sorted(read_entries_std(dir));
    let Some(b) = read_entries_bulk(dir) else {
        assert!(!cfg!(target_os = "macos"), "bulk reader failed on {}", dir.display());
        return 0;
    };
    let b = sorted(b);
    assert_eq!(a.len(), b.len(), "entry count in {}", dir.display());
    for (x, y) in a.iter().zip(&b) {
        let ctx = format!("{:?}\n vs {:?}", x, y);
        assert_eq!(x.name, y.name, "{ctx}");
        assert_eq!(x.path, y.path, "{ctx}");
        assert_eq!(x.is_dir, y.is_dir, "{ctx}");
        assert_eq!(x.is_symlink, y.is_symlink, "{ctx}");
        assert_eq!(x.alloc, y.alloc, "{ctx}");
        assert_eq!(x.mtime, y.mtime, "{ctx}");
        assert_eq!(x.dev, y.dev, "{ctx}");
        assert_eq!(x.ino, y.ino, "{ctx}");
        // Directory link counts are not vended by getattrlistbulk on APFS; bulk reports 1.
        if !x.is_dir {
            assert_eq!(x.nlink, y.nlink, "{ctx}");
        }
    }
    let mut n = a.len();
    for e in a.iter().filter(|e| e.is_dir && !e.is_symlink) {
        n += assert_same(&e.path);
    }
    n
}

#[test]
fn bulk_matches_std() {
    let root = tmpdir();
    for (name, size) in [("empty", 0usize), ("one", 1), ("4k", 4096), ("4k1", 4097), ("big", 1 << 20)] {
        fs::File::create(root.join(name)).unwrap().write_all(&vec![7u8; size]).unwrap();
    }
    // Sparse file: allocated size well below logical size.
    let f = fs::File::create(root.join("sparse")).unwrap();
    f.set_len(64 << 20).unwrap();
    fs::write(root.join("with space.txt"), b"hello").unwrap();
    fs::write(root.join("ünïcødé-文件-🦀"), b"unicode").unwrap();
    fs::hard_link(root.join("big"), root.join("big-hardlink")).unwrap();
    std::os::unix::fs::symlink("big", root.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", root.join("dangling")).unwrap();
    std::os::unix::fs::symlink("a", root.join("dirlink")).unwrap();
    let deep = root.join("a/b/c d/ë");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("leaf"), vec![1u8; 10_000]).unwrap();
    fs::create_dir(root.join("emptydir")).unwrap();
    for i in 0..3000 {
        // Enough entries to need several getattrlistbulk calls.
        fs::write(root.join("a").join(format!("f{i:05}-{}", "x".repeat(i % 200))), b"x").unwrap();
    }

    let n = assert_same(&root);
    fs::remove_dir_all(&root).unwrap();
    if cfg!(target_os = "macos") {
        assert!(n > 3000, "compared {n} entries");
    }
}

#[test]
fn bulk_missing_dir_is_none() {
    assert!(read_entries_bulk(Path::new("/definitely/not/here")).is_none());
}

/// The lite read (no APFS private sizes, for walking structure) sees the same entries.
#[test]
fn lite_read_matches_full_read() {
    let d = std::env::temp_dir().join(format!("poo-bulk-lite-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("sub/deeper")).unwrap();
    fs::write(d.join("a.txt"), vec![7u8; 10_000]).unwrap();
    fs::write(d.join("sub/b.bin"), vec![1u8; 100_000]).unwrap();
    let _ = std::os::unix::fs::symlink("a.txt", d.join("link"));
    for dir in [d.clone(), d.join("sub")] {
        let full = sorted(poo::fsutil::read_entries(&dir));
        let lite = sorted(poo::fsutil::read_entries_lite(&dir));
        assert_eq!(full.len(), lite.len());
        for (x, y) in full.iter().zip(&lite) {
            assert_eq!((&x.name, &x.path, x.is_dir, x.is_symlink, x.alloc, x.mtime, x.dev, x.ino, x.nlink), (&y.name, &y.path, y.is_dir, y.is_symlink, y.alloc, y.mtime, y.dev, y.ino, y.nlink));
            assert_eq!(y.private, y.alloc, "lite reads report private = alloc");
        }
    }
    let _ = fs::remove_dir_all(&d);
}

/// Private sizes come from flags plus a per-file ask (or a re-read when most of a folder
/// may share blocks). They must match asking the bulk call for every file.
fn assert_private_exact(dir: &Path) {
    let (Some(a), Some(b)) = (poo::bulk::read_entries_bulk_exact(dir), read_entries_bulk(dir)) else {
        assert!(!cfg!(target_os = "macos"));
        return;
    };
    let (a, b) = (sorted(a), sorted(b));
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!((&x.name, x.alloc, x.private), (&y.name, y.alloc, y.private), "{}", x.path.display());
    }
}

#[test]
fn clones_report_shared_blocks() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let root = std::env::temp_dir().join(format!("poo-bulk-clone-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    // `one`: a single clone pair among plain files (asked file by file).
    // `many`: mostly clones (re-read with private sizes).
    for d in ["one", "many"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let data: Vec<u8> = (0..(1u32 << 20)).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    fs::write(root.join("one/orig"), &data).unwrap();
    for i in 0..20 {
        fs::write(root.join(format!("one/plain{i}")), &data[..4096 * (i + 1)]).unwrap();
    }
    let cp = |from: PathBuf, to: PathBuf| std::process::Command::new("/bin/cp").arg("-c").arg(from).arg(to).status().map_or(false, |s| s.success());
    if !cp(root.join("one/orig"), root.join("one/clone")) {
        eprintln!("skipped: this volume cannot clone");
        let _ = fs::remove_dir_all(&root);
        return;
    }
    fs::write(root.join("many/orig"), &data).unwrap();
    for i in 0..12 {
        assert!(cp(root.join("many/orig"), root.join(format!("many/clone{i}"))));
    }
    fs::write(root.join("many/plain"), &data[..8192]).unwrap();

    for d in ["one", "many"] {
        assert_private_exact(&root.join(d));
    }
    let one = read_entries_bulk(&root.join("one")).unwrap();
    let get = |n: &str| one.iter().find(|e| e.name == n).unwrap();
    for n in ["orig", "clone"] {
        let e = get(n);
        assert!(e.alloc >= 1 << 20, "{n}: alloc {}", e.alloc);
        assert!(e.private < e.alloc, "{n}: private {} of {}", e.private, e.alloc);
    }
    assert!(one.iter().filter(|e| e.name.starts_with("plain")).all(|e| e.private == e.alloc));
    let many = read_entries_bulk(&root.join("many")).unwrap();
    assert!(many.iter().filter(|e| e.name != "plain").all(|e| e.private < e.alloc));
    assert!(many.iter().filter(|e| e.name == "plain").all(|e| e.private == e.alloc));

    // What deleting the folder frees leaves out the blocks its clones share.
    let ctx = poo::fsutil::SizeCtx::default();
    let (s, _) = ctx.size_path(&root.join("many"), &Default::default()).unwrap();
    assert!(s.frees + (12u64 << 20) <= s.bytes, "frees {} of {}", s.frees, s.bytes);
    let _ = fs::remove_dir_all(&root);
}

/// Plain files: the fast read gives the same sizes as asking for every private size.
#[test]
fn private_sizes_match_exact_read() {
    let root = std::env::temp_dir().join(format!("poo-bulk-exact-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("sub")).unwrap();
    for i in 0..200 {
        fs::write(root.join(format!("f{i}")), vec![3u8; 1000 * i]).unwrap();
    }
    fs::write(root.join("sub/x"), vec![1u8; 70_000]).unwrap();
    fs::File::create(root.join("sparse")).unwrap().set_len(8 << 20).unwrap();
    std::os::unix::fs::symlink("f1", root.join("link")).unwrap();
    for d in [root.clone(), root.join("sub")] {
        assert_private_exact(&d);
        if let Some(v) = read_entries_bulk(&d) {
            assert!(v.iter().all(|e| e.private == e.alloc));
        }
    }
    let _ = fs::remove_dir_all(&root);
}
