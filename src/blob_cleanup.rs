use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Scan {
    pub targets: Vec<(PathBuf, u64)>,
    pub occupied: Vec<PathBuf>,
    pub empty: Vec<PathBuf>,
    pub show_prompt: bool,
    pub protected_paths: HashSet<PathBuf>,
    pub protected_bytes: u64,
    pub delete_report: Option<(u64, usize)>,
}

pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn canonical_or_absolute(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| absolute(path))
}

fn dir_size(path: &Path) -> u64 {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

pub fn scan(roots: Vec<PathBuf>, show_prompt: bool) -> Scan {
    scan_with_options(roots, show_prompt, 1024 * 1024, HashSet::new())
}

pub fn scan_with_options(
    roots: Vec<PathBuf>,
    show_prompt: bool,
    min_bytes: u64,
    protected: HashSet<PathBuf>,
) -> Scan {
    let mut result = Scan {
        show_prompt,
        protected_paths: protected
            .into_iter()
            .map(|path| canonical_or_absolute(&path))
            .collect(),
        ..Default::default()
    };
    for root in roots {
        // A failed read (for example an offline drive) must not prune history.
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        let mut occupied = false;
        let mut uncertain = false;
        for entry in entries {
            let Ok(entry) = entry else {
                uncertain = true;
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(".sendme-recv-") {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                uncertain = true;
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            occupied = true;
            if !show_prompt {
                continue;
            }
            let path = entry.path();
            let norm_path = canonical_or_absolute(&path);
            let size = dir_size(&path);
            if result.protected_paths.contains(&norm_path) {
                result.protected_bytes = result.protected_bytes.saturating_add(size);
            } else if size > min_bytes {
                result.targets.push((path, size));
            }
        }
        if occupied {
            result.occupied.push(root);
        } else if !uncertain {
            result.empty.push(root);
        }
    }
    result
}

pub fn delete_targets(
    targets: Vec<PathBuf>,
    roots: Vec<PathBuf>,
    protected: HashSet<PathBuf>,
) -> Scan {
    let protected_norm: HashSet<PathBuf> = protected
        .into_iter()
        .map(|path| canonical_or_absolute(&path))
        .collect();
    let mut freed = 0u64;
    let mut errors = 0usize;
    for path in targets {
        if protected_norm.contains(&canonical_or_absolute(&path)) {
            continue;
        }
        let size = dir_size(&path);
        match fs::remove_dir_all(&path) {
            Ok(()) => freed = freed.saturating_add(size),
            Err(_) => errors += 1,
        }
    }
    let mut result = scan(roots, false);
    result.delete_report = Some((freed, errors));
    result
}

pub fn clear_all_for_compat_break(roots: Vec<PathBuf>) {
    for root in roots {
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else { continue; };
            if (name_str.starts_with(".sendme-recv-") || name_str.starts_with(".sendme-send-"))
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

pub fn clear_expired(
    roots: Vec<PathBuf>,
    kept: &HashSet<String>,
    cutoff: std::time::SystemTime,
    cancel: &AtomicBool,
) {
    fn is_old(path: &Path, cutoff: std::time::SystemTime, cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else { return false; };
        if !metadata.modified().is_ok_and(|modified| modified <= cutoff) {
            return false;
        }
        !metadata.is_dir() || fs::read_dir(path).is_ok_and(|mut children| {
            children.all(|child| child.is_ok_and(|child| is_old(&child.path(), cutoff, cancel)))
        })
    }

    for root in roots {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let name = entry.file_name();
            let Some(hash) = name.to_str().and_then(|name| name.strip_prefix(".sendme-recv-")) else { continue; };
            if hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                && !kept.contains(hash) && entry.file_type().is_ok_and(|kind| kind.is_dir())
                && is_old(&entry.path(), cutoff, cancel) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_finds_partials_in_both_current_and_previous_locations() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("old");
        let current = temp.path().join("current");
        let hash = "a".repeat(64);
        for root in [&old, &current] {
            let cache = root.join(format!(".sendme-recv-{hash}"));
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("data"), vec![1; 1024 * 1024 + 1]).unwrap();
        }
        let result = scan(vec![old.clone(), current.clone()], true);
        assert_eq!(result.targets.len(), 2);
        assert_eq!(result.targets[0].0.parent(), Some(old.as_path()));
        assert_eq!(result.targets[1].0.parent(), Some(current.as_path()));
        assert_eq!(result.occupied, [old, current]);
    }

    #[test]
    fn only_readable_roots_without_blobs_are_pruned() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().join("empty");
        let tiny = temp.path().join("tiny");
        let unavailable = temp.path().join("unavailable");
        fs::create_dir(&empty).unwrap();
        fs::write(empty.join("keep.txt"), b"downloaded file").unwrap();
        let cache = tiny.join(".sendme-recv-small");
        fs::create_dir_all(&cache).unwrap();
        let result = scan(vec![empty.clone(), tiny.clone(), unavailable.clone()], true);
        assert_eq!(result.empty, [empty.clone()]);
        assert_eq!(result.occupied, [tiny.clone()]);
        assert!(result.targets.is_empty());
        fs::create_dir(&unavailable).unwrap();
        let reconnected = scan(vec![unavailable.clone()], false);
        assert_eq!(reconnected.empty, [unavailable]);
        fs::remove_dir(cache).unwrap();
        let result = scan(vec![tiny.clone()], false);
        assert_eq!(result.empty, [tiny]);
        assert_eq!(
            fs::read(empty.join("keep.txt")).unwrap(),
            b"downloaded file"
        );
    }

    #[test]
    fn scan_with_options_normalizes_relative_protected_paths() {
        let temp = tempfile::tempdir().unwrap();
        let rel_name = format!(
            "target/tmp-blob-norm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let rel_root = PathBuf::from(&rel_name);
        let rel_protected = rel_root.join(format!(".sendme-recv-{}", "b".repeat(64)));
        let rel_orphan = rel_root.join(format!(".sendme-recv-{}", "c".repeat(64)));
        let _ = temp;
        fs::create_dir_all(&rel_protected).unwrap();
        fs::create_dir_all(&rel_orphan).unwrap();
        fs::write(rel_protected.join("data"), vec![1; 2048]).unwrap();
        fs::write(rel_orphan.join("data"), vec![2; 1024]).unwrap();

        let protected = HashSet::from([rel_protected.clone()]);
        let res = scan_with_options(vec![rel_root.clone()], true, 0, protected);
        let _ = fs::remove_dir_all(&rel_root);

        assert_eq!(res.protected_bytes, 2048);
        assert_eq!(res.targets.len(), 1);
        assert_eq!(res.targets[0].0, rel_orphan);
    }

    #[test]
    fn delete_targets_skips_protected_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("blobs");
        let keep = root.join(format!(".sendme-recv-{}", "d".repeat(64)));
        let remove = root.join(format!(".sendme-recv-{}", "e".repeat(64)));
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&remove).unwrap();
        fs::write(keep.join("data"), vec![1; 1024]).unwrap();
        fs::write(remove.join("data"), vec![2; 2048]).unwrap();

        let res = delete_targets(
            vec![keep.clone(), remove.clone()],
            vec![root],
            HashSet::from([keep.clone()]),
        );
        assert_eq!(res.delete_report, Some((2048, 0)));
        assert!(keep.is_dir(), "protected path must be preserved at delete time");
        assert!(!remove.exists(), "unprotected path should be removed");
    }
}
