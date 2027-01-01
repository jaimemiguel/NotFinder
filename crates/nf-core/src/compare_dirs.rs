//! Side-by-side folder comparison (Beyond Compare style).
//!
//! Pure, blocking comparison of two local folders' immediate entries.
//! Entries are paired by name, sorted folders-first with natural ordering,
//! and classified as same, orphan (left/right only), newer/older (with a
//! 2-second FAT/SMB tolerance), or different size.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Tolerance when comparing modification times (matches FAT / SMB rounding).
const TIME_TOLERANCE: Duration = Duration::from_secs(2);

/// How a paired entry differs between left and right folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    DifferentSize,
}

impl DiffKind {
    pub fn is_diff(self) -> bool {
        self != DiffKind::Same
    }

    pub fn is_orphan(self) -> bool {
        matches!(self, DiffKind::LeftOnly | DiffKind::RightOnly)
    }
}

/// One side of a comparison row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareSide {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// One paired row in a folder comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareRow {
    pub name: String,
    pub is_dir: bool,
    pub left: Option<CompareSide>,
    pub right: Option<CompareSide>,
    pub diff: DiffKind,
}

/// Compare the immediate contents of `left` and `right`.
pub fn compare_dirs(left: &Path, right: &Path) -> io::Result<Vec<CompareRow>> {
    let left_map = read_dir_map(left)?;
    let right_map = read_dir_map(right)?;

    let mut names: BTreeMap<String, ()> = BTreeMap::new();
    for k in left_map.keys() {
        names.insert(k.clone(), ());
    }
    for k in right_map.keys() {
        names.insert(k.clone(), ());
    }

    let mut rows: Vec<CompareRow> = names
        .into_keys()
        .map(|name| {
            let l = left_map.get(&name).cloned();
            let r = right_map.get(&name).cloned();
            let is_dir = l.as_ref().is_some_and(|s| s.is_dir)
                || r.as_ref().is_some_and(|s| s.is_dir);
            let diff = classify(l.as_ref(), r.as_ref());
            CompareRow {
                name,
                is_dir,
                left: l,
                right: r,
                diff,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| crate::natural::natural_cmp(&a.name, &b.name))
    });
    Ok(rows)
}

fn read_dir_map(dir: &Path) -> io::Result<BTreeMap<String, CompareSide>> {
    let mut map = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".DS_Store" {
            continue;
        }
        let path = entry.path();
        let meta = match fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path)) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        map.insert(
            name,
            CompareSide {
                path,
                is_dir,
                size: if is_dir { None } else { Some(meta.len()) },
                modified: meta.modified().ok(),
            },
        );
    }
    Ok(map)
}

fn classify(left: Option<&CompareSide>, right: Option<&CompareSide>) -> DiffKind {
    match (left, right) {
        (Some(_), None) => DiffKind::LeftOnly,
        (None, Some(_)) => DiffKind::RightOnly,
        (None, None) => DiffKind::Same,
        (Some(l), Some(r)) => {
            if l.is_dir && r.is_dir {
                return DiffKind::Same;
            }
            if l.is_dir != r.is_dir {
                return DiffKind::DifferentSize;
            }
            match (l.modified, r.modified) {
                (Some(lt), Some(rt)) => {
                    if let Ok(d) = lt.duration_since(rt) {
                        if d > TIME_TOLERANCE {
                            return DiffKind::LeftNewer;
                        }
                    } else if let Ok(d) = rt.duration_since(lt) {
                        if d > TIME_TOLERANCE {
                            return DiffKind::RightNewer;
                        }
                    }
                    if l.size != r.size {
                        DiffKind::DifferentSize
                    } else {
                        DiffKind::Same
                    }
                }
                _ => {
                    if l.size != r.size {
                        DiffKind::DifferentSize
                    } else {
                        DiffKind::Same
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_same_orphans_and_size_diffs() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        fs::create_dir_all(left.join("sub")).unwrap();
        fs::create_dir_all(right.join("sub")).unwrap();
        fs::write(left.join("same.txt"), b"abc").unwrap();
        fs::write(right.join("same.txt"), b"abc").unwrap();
        fs::write(left.join("only_l.txt"), b"1").unwrap();
        fs::write(right.join("only_r.txt"), b"2").unwrap();
        fs::write(left.join("diff.txt"), b"short").unwrap();
        fs::write(right.join("diff.txt"), b"much longer").unwrap();

        let rows = compare_dirs(&left, &right).unwrap();
        let kind = |name: &str| rows.iter().find(|r| r.name == name).unwrap().diff;

        // Folders sort first.
        assert!(rows[0].is_dir && rows[0].name == "sub");
        assert_eq!(kind("sub"), DiffKind::Same);
        assert_eq!(kind("same.txt"), DiffKind::Same);
        assert_eq!(kind("only_l.txt"), DiffKind::LeftOnly);
        assert_eq!(kind("only_r.txt"), DiffKind::RightOnly);
        assert_eq!(kind("diff.txt"), DiffKind::DifferentSize);
    }

    #[test]
    fn detects_newer_side_with_tolerance() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let t1 = t0 + Duration::from_secs(1);
        let t10 = t0 + Duration::from_secs(10);
        let side = |size, modified| CompareSide {
            path: PathBuf::from("a"),
            is_dir: false,
            size: Some(size),
            modified: Some(modified),
        };
        assert_eq!(classify(Some(&side(5, t0)), Some(&side(5, t1))), DiffKind::Same);
        assert_eq!(
            classify(Some(&side(5, t10)), Some(&side(6, t0))),
            DiffKind::LeftNewer
        );
        assert_eq!(
            classify(Some(&side(5, t0)), Some(&side(6, t10))),
            DiffKind::RightNewer
        );
    }
}
