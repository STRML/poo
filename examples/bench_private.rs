//! Times private-size reads (read-only): every file asked by the bulk call (`exact`) vs
//! flags first, then only files that may share blocks (`flagged`). Checks both agree.
//!
//! cargo run --release --example bench_private -- DIR [DIR ...]

use poo::fsutil::Entry;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default, Clone, Copy)]
struct Tot {
    files: u64,
    alloc: u64,
    private: u64,
}

fn walk(dir: &Path, dev: u64, read: &(dyn Fn(&Path) -> Option<Vec<Entry>> + Sync)) -> Tot {
    let es = read(dir).unwrap_or_default();
    let mut t = Tot::default();
    let mut dirs = vec![];
    for e in &es {
        if e.is_dir && !e.is_symlink {
            if e.dev == dev {
                dirs.push(e.path.clone());
            }
        } else {
            t.files += 1;
            t.alloc += e.alloc;
            t.private += e.private;
        }
    }
    for s in dirs.par_iter().map(|d| walk(d, dev, read)).collect::<Vec<_>>() {
        t.files += s.files;
        t.alloc += s.alloc;
        t.private += s.private;
    }
    t
}

/// Files whose private size differs between the two readers.
fn diff(dir: &Path, dev: u64) -> u64 {
    let (Some(mut a), Some(mut b)) = (poo::bulk::read_entries_bulk_exact(dir), poo::bulk::read_entries_bulk(dir)) else { return 0 };
    a.sort_by(|x, y| x.name.cmp(&y.name));
    b.sort_by(|x, y| x.name.cmp(&y.name));
    let mut n = 0;
    for (x, y) in a.iter().zip(&b) {
        if x.name == y.name && !x.is_dir && (x.private, x.alloc) != (y.private, y.alloc) {
            if n < 5 {
                eprintln!("  differs: {} exact {} / {} vs {} / {}", x.path.display(), x.private, x.alloc, y.private, y.alloc);
            }
            n += 1;
        }
    }
    let dirs: Vec<PathBuf> = a.iter().filter(|e| e.is_dir && !e.is_symlink && e.dev == dev).map(|e| e.path.clone()).collect();
    n + dirs.par_iter().map(|d| diff(d, dev)).sum::<u64>()
}

fn main() {
    use std::os::unix::fs::MetadataExt;
    for root in std::env::args().skip(1).map(PathBuf::from) {
        let dev = std::fs::symlink_metadata(&root).unwrap().dev();
        println!("{}", root.display());
        walk(&root, dev, &poo::bulk::read_entries_bulk_exact); // warm
        for _ in 0..2 {
            for (name, f) in [
                ("exact", &poo::bulk::read_entries_bulk_exact as &(dyn Fn(&Path) -> Option<Vec<Entry>> + Sync)),
                ("flagged", &poo::bulk::read_entries_bulk),
            ] {
                let t0 = Instant::now();
                let t = walk(&root, dev, f);
                println!(
                    "  {name:<8} {:>8} files {:>7.2}s  alloc {:>14}  private {:>14}",
                    t.files,
                    t0.elapsed().as_secs_f64(),
                    t.alloc,
                    t.private
                );
            }
        }
        println!("  files with differing private size: {}", diff(&root, dev));
    }
}
