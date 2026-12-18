use sift_core::tree::flags;
use sift_core::{diff, scan, store, Kind, Progress, ScanOptions, ROOT};
use std::fs;

fn write(p: &std::path::Path, len: usize) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![7u8; len]).unwrap();
}

#[test]
fn scans_sorts_saves_and_diffs() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    write(&r.join("big/a.bin"), 300_000);
    write(&r.join("big/deep/b.bin"), 200_000);
    write(&r.join("small/c.txt"), 10);
    write(&r.join("top.txt"), 5_000);
    #[cfg(unix)]
    {
        fs::hard_link(r.join("big/a.bin"), r.join("small/a-link.bin")).unwrap();
        std::os::unix::fs::symlink(r.join("big"), r.join("link-to-big")).unwrap();
    }

    let opts = ScanOptions::default();
    let t = scan(r, &opts, &Progress::default()).unwrap();

    // Children are contiguous and largest first.
    let kids: Vec<_> = t.children(ROOT).map(|c| t.name_lossy(c).into_owned()).collect();
    assert_eq!(kids[0], "big");
    let sizes: Vec<_> = t.children(ROOT).map(|c| t.node(c).allocated).collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]));

    // Paths round-trip through find().
    let b = t.find(&r.join("big/deep/b.bin")).unwrap();
    assert_eq!(t.path(b), r.join("big/deep/b.bin"));
    assert_eq!(t.node(b).apparent, 200_000);

    // Totals: apparent sizes add up, hard link counted once, symlink not followed.
    let file_bytes = 300_000 + 200_000 + 10 + 5_000;
    let root = t.root();
    assert!(root.apparent >= file_bytes, "{} < {file_bytes}", root.apparent);
    #[cfg(unix)]
    {
        assert_eq!(t.meta.hardlink_dups, 1);
        let dup = t.children(ROOT).flat_map(|c| t.children(c)).filter(|&c| t.node(c).has(flags::HARDLINK_DUP)).count();
        assert_eq!(dup, 1);
        let l = t.find(&r.join("link-to-big")).unwrap();
        assert_eq!(t.node(l).kind, Kind::Symlink);
        assert_eq!(t.node(l).child_count, 0);
        // Directory totals never count the second link: big + small + top
        // file data, plus directory entries and the symlink itself.
        let dirs_and_links = root.apparent - file_bytes;
        assert!(dirs_and_links < 300_000, "hard link counted twice? extra = {dirs_and_links}");
    }
    assert_eq!(t.meta.entries, 1 + root.items);

    // Save and load.
    let f = r.join("scan.sift");
    store::save(&t, &f).unwrap();
    let back = store::load(&f).unwrap();
    assert_eq!(back.nodes.len(), t.nodes.len());
    assert_eq!(back.root().allocated, t.root().allocated);
    assert_eq!(store::load_meta(&f).unwrap().entries, t.meta.entries);
    fs::remove_file(&f).unwrap();

    // Grow one folder, remove another, and compare.
    write(&r.join("big/deep/new.bin"), 1_000_000);
    fs::remove_dir_all(r.join("small")).unwrap();
    let t2 = scan(r, &opts, &Progress::default()).unwrap();
    let ch = diff::diff(&t, &t2, 1, 5);
    let names: Vec<_> = ch.iter().map(|c| (c.depth, c.name.as_str(), c.status)).collect();
    assert!(names.contains(&(1, "big", diff::Status::Changed)), "{names:?}");
    assert!(names.contains(&(3, "new.bin", diff::Status::Added)), "{names:?}");
    assert!(names.contains(&(1, "small", diff::Status::Removed)), "{names:?}");
    // Biggest change first among the root's children.
    assert_eq!(ch[1].name, "big");
}

#[test]
fn unreadable_folder_is_flagged_not_fatal() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if unsafe_is_root() {
            return; // root can read anything
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        write(&locked.join("x"), 10);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let t = scan(dir.path(), &ScanOptions::default(), &Progress::default()).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let l = t.find(&locked).unwrap();
        assert!(t.node(l).has(flags::READ_ERROR));
        assert_eq!(t.meta.error_count, 1);
        assert_eq!(t.errors.len(), 1);
    }
}

#[cfg(unix)]
fn unsafe_is_root() -> bool {
    std::env::var("USER").map(|u| u == "root").unwrap_or(false)
}

#[test]
fn remove_takes_size_off_parents() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    write(&r.join("a/b/big.bin"), 400_000);
    write(&r.join("a/small.bin"), 1_000);
    let mut t = scan(r, &ScanOptions::default(), &Progress::default()).unwrap();
    let before = t.root().size();
    let a = t.find(&r.join("a")).unwrap();
    let b = t.find(&r.join("a/b")).unwrap();
    let b_size = t.node(b).size();
    let removed = t.remove(b).unwrap();
    assert_eq!(t.root().size(), before - b_size);
    assert_eq!(t.node(b).size(), 0);
    assert!(t.node(b).has(flags::REMOVED));
    assert!(t.node(a).size() < 100_000);
    assert!(t.remove(b).is_none()); // twice is harmless
    assert_eq!(t.root().size(), before - b_size);
    let items = t.root().items;
    t.restore(removed);
    assert_eq!(t.root().size(), before);
    assert_eq!(t.node(b).size(), b_size);
    assert!(t.root().items > items);
}
