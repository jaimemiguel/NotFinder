//! Read-only [`Vfs`] over archives (`.zip`, `.tar*`, `.7z`, `.rar`, `.iso`,
//! `.cpio`, `.cab`, `.xar`, `.jar`, `.whl`, `.cbz`, `.cbr`).
//!
//! Uses macOS's built-in `/usr/bin/tar` (`bsdtar`/libarchive) and falls back
//! to Homebrew's `7z`/`7zz` for `.7z` and `.rar` archives when installed.
//! The directory tree is parsed once and cached in memory so browsing
//! subfolders is instant.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::entry::display_name;
use crate::vfs::{self, Progress, Vfs, VfsEntry, VfsKind};

/// Lowercase suffixes supported for read-only archive browsing.
const BROWSABLE_SUFFIXES: &[&str] = &[
    ".tar.gz",
    ".tar.bz2",
    ".tar.xz",
    ".tgz",
    ".tbz2",
    ".tbz",
    ".txz",
    ".tar",
    ".zip",
    ".cbz",
    ".jar",
    ".whl",
    ".7z",
    ".rar",
    ".cbr",
    ".iso",
    ".cpio",
    ".cab",
    ".xar",
];

/// True when `name` has an extension supported by [`ArchiveVfs`].
pub fn is_browsable_archive(name: &str) -> bool {
    let lower = name.to_lowercase();
    BROWSABLE_SUFFIXES
        .iter()
        .any(|s| lower.ends_with(s) && lower.len() > s.len())
}

fn is_7z_family(path: &Path) -> bool {
    let lower = display_name(path).to_lowercase();
    lower.ends_with(".7z") || lower.ends_with(".rar") || lower.ends_with(".cbr")
}

fn seven_zip_bin() -> Option<PathBuf> {
    [
        "/opt/homebrew/bin/7z",
        "/opt/homebrew/bin/7zz",
        "/usr/local/bin/7z",
        "/usr/local/bin/7zz",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

/// Cached directory tree of an archive, keyed by parent path (`/`, `/src`, ...).
#[derive(Default)]
struct ArchiveTree {
    children: HashMap<String, Vec<VfsEntry>>,
}

impl ArchiveTree {
    fn from_paths(items: impl IntoIterator<Item = (String, bool, Option<u64>)>) -> Self {
        let mut dirs: BTreeMap<String, BTreeMap<String, VfsEntry>> = BTreeMap::new();
        dirs.entry("/".to_string()).or_default();

        for (raw, is_dir, size) in items {
            let trimmed = raw
                .trim_end_matches('\r')
                .trim_start_matches("./")
                .trim_start_matches('/')
                .trim_end_matches('/');
            if trimmed.is_empty()
                || trimmed == "."
                || trimmed == "__MACOSX"
                || trimmed.starts_with("__MACOSX/")
            {
                continue;
            }
            let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
            if parts.is_empty() {
                continue;
            }
            let mut parent = String::from("/");
            for (i, part) in parts.iter().enumerate() {
                let last = i + 1 == parts.len();
                let entry_is_dir = !last || is_dir;
                let entry_size = if entry_is_dir { None } else { size };
                let child_map = dirs.entry(parent.clone()).or_default();
                child_map
                    .entry((*part).to_string())
                    .and_modify(|existing| {
                        if entry_is_dir {
                            existing.is_dir = true;
                            existing.size = None;
                        } else if existing.size.is_none() {
                            existing.size = entry_size;
                        }
                    })
                    .or_insert_with(|| VfsEntry {
                        name: (*part).to_string(),
                        is_dir: entry_is_dir,
                        size: entry_size,
                        modified: None,
                    });
                parent = vfs::join(&parent, part);
                if entry_is_dir {
                    dirs.entry(parent.clone()).or_default();
                }
            }
        }

        let children = dirs
            .into_iter()
            .map(|(k, v)| (k, v.into_values().collect()))
            .collect();
        ArchiveTree { children }
    }
}

/// Parse `7z l -slt` output into `(relative_path, is_dir, size)` tuples.
pub fn parse_7z_slt(output: &str) -> Vec<(String, bool, Option<u64>)> {
    let mut items = Vec::new();
    let mut in_entries = false;
    let mut path: Option<String> = None;
    let mut is_dir = false;
    let mut size: Option<u64> = None;

    let flush = |items: &mut Vec<(String, bool, Option<u64>)>,
                 path: &mut Option<String>,
                 is_dir: &mut bool,
                 size: &mut Option<u64>| {
        if let Some(p) = path.take() {
            items.push((p, *is_dir, *size));
        }
        *is_dir = false;
        *size = None;
    };

    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if line == "----------" {
            in_entries = true;
            continue;
        }
        if !in_entries {
            continue;
        }
        if line.is_empty() {
            flush(&mut items, &mut path, &mut is_dir, &mut size);
            continue;
        }
        if let Some(val) = line.strip_prefix("Path = ") {
            path = Some(val.to_string());
        } else if let Some(val) = line.strip_prefix("Folder = ") {
            is_dir = val == "+";
        } else if let Some(val) = line.strip_prefix("Attributes = ") {
            if val.starts_with('D') {
                is_dir = true;
            }
        } else if let Some(val) = line.strip_prefix("Size = ") {
            size = val.parse::<u64>().ok();
        }
    }
    flush(&mut items, &mut path, &mut is_dir, &mut size);
    items
}

/// Read-only virtual filesystem backed by an archive file on disk.
pub struct ArchiveVfs {
    archive: PathBuf,
    name: String,
    cache: Mutex<Option<ArchiveTree>>,
}

impl ArchiveVfs {
    pub fn new(archive: PathBuf) -> Self {
        let name = display_name(&archive);
        ArchiveVfs {
            archive,
            name,
            cache: Mutex::new(None),
        }
    }

    pub fn archive_path(&self) -> &Path {
        &self.archive
    }

    fn load_tree(&self) -> io::Result<ArchiveTree> {
        // For .7z / .rar, prefer `7z l -slt` when installed (handles sizes & newer formats).
        if is_7z_family(&self.archive) {
            if let Some(bin) = seven_zip_bin() {
                if let Ok(output) = Command::new(&bin)
                    .args(["l", "-slt"])
                    .arg(&self.archive)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                {
                    if output.status.success() {
                        let text = String::from_utf8_lossy(&output.stdout);
                        return Ok(ArchiveTree::from_paths(parse_7z_slt(&text)));
                    }
                }
            }
        }

        // Fall back to macOS's built-in `bsdtar` (libarchive).
        let output = Command::new("/usr/bin/tar")
            .arg("-tf")
            .arg(&self.archive)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let msg = err.lines().last().unwrap_or("couldn't read archive").trim();
            return Err(io::Error::new(io::ErrorKind::InvalidData, msg.to_string()));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let items = text.lines().map(|line| {
            let trimmed = line.trim_end_matches('\r');
            let is_dir = trimmed.ends_with('/');
            (trimmed.to_string(), is_dir, None)
        });
        Ok(ArchiveTree::from_paths(items))
    }

    fn with_tree<T>(&self, f: impl FnOnce(&ArchiveTree) -> io::Result<T>) -> io::Result<T> {
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = Some(self.load_tree()?);
        }
        f(guard.as_ref().expect("tree loaded"))
    }

    fn normalize(path: &str) -> String {
        if path.is_empty() || path == "/" {
            "/".to_string()
        } else {
            let trimmed = path.trim_end_matches('/');
            if trimmed.starts_with('/') {
                trimmed.to_string()
            } else {
                format!("/{trimmed}")
            }
        }
    }
}

fn read_only() -> io::Error {
    io::Error::new(
        io::ErrorKind::ReadOnlyFilesystem,
        "Archives are read-only. Extract it to make changes.",
    )
}

impl Vfs for ArchiveVfs {
    fn kind(&self) -> VfsKind {
        VfsKind::Archive
    }

    fn display_name(&self) -> String {
        self.name.clone()
    }

    fn display_url(&self, path: &str) -> String {
        let norm = Self::normalize(path);
        if norm == "/" {
            format!("archive://{}", self.archive.display())
        } else {
            format!("archive://{}{}", self.archive.display(), norm)
        }
    }

    fn list(&self, path: &str) -> io::Result<Vec<VfsEntry>> {
        let norm = Self::normalize(path);
        self.with_tree(|tree| {
            tree.children
                .get(&norm)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("not in archive: {norm}")))
        })
    }

    fn stat(&self, path: &str) -> io::Result<VfsEntry> {
        let norm = Self::normalize(path);
        if norm == "/" {
            return Ok(VfsEntry {
                name: self.name.clone(),
                is_dir: true,
                size: None,
                modified: None,
            });
        }
        let parent = vfs::parent(&norm);
        let name = vfs::file_name(&norm);
        self.with_tree(|tree| {
            tree.children
                .get(parent)
                .and_then(|entries| entries.iter().find(|e| e.name == name).cloned())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("not in archive: {norm}")))
        })
    }

    fn download(
        &self,
        path: &str,
        local_dir: &Path,
        _progress: Progress<'_>,
    ) -> io::Result<PathBuf> {
        let norm = Self::normalize(path);
        let rel = norm.trim_start_matches('/');
        let name = vfs::file_name(&norm);
        let dest = local_dir.join(name);
        if dest.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", dest.display()),
            ));
        }

        // Extract into a temp directory under `local_dir` and move the requested item in.
        let staging = local_dir.join(crate::ops::naming::staging_name("archive-item"));
        std::fs::create_dir(&staging)?;

        let result = (|| -> io::Result<PathBuf> {
            if is_7z_family(&self.archive) {
                if let Some(bin) = seven_zip_bin() {
                    let mut cmd = Command::new(&bin);
                    cmd.arg("x").arg("-y").arg(format!("-o{}", staging.display())).arg(&self.archive);
                    if !rel.is_empty() {
                        cmd.arg(rel);
                    }
                    let status = cmd
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()?;
                    if !status.success() {
                        return Err(io::Error::other("7z extraction failed"));
                    }
                } else {
                    extract_with_tar(&self.archive, &staging, rel)?;
                }
            } else {
                extract_with_tar(&self.archive, &staging, rel)?;
            }

            let extracted = if rel.is_empty() {
                staging.clone()
            } else {
                staging.join(rel)
            };
            if !extracted.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{rel} wasn't found after extracting"),
                ));
            }
            if rel.is_empty() {
                return Ok(staging.clone());
            }
            std::fs::rename(&extracted, &dest)?;
            Ok(dest)
        })();

        if rel.is_empty() && result.is_ok() {
            return result;
        }
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    fn upload(&self, _: &Path, _: &str, _: Progress<'_>) -> io::Result<String> {
        Err(read_only())
    }

    fn create_dir(&self, _: &str, _: &str) -> io::Result<String> {
        Err(read_only())
    }

    fn create_file(&self, _: &str, _: &str) -> io::Result<String> {
        Err(read_only())
    }

    fn rename(&self, _: &str, _: &str) -> io::Result<String> {
        Err(read_only())
    }

    fn delete(&self, _: &str) -> io::Result<()> {
        Err(read_only())
    }
}

fn extract_with_tar(archive: &Path, into: &Path, rel: &str) -> io::Result<()> {
    let mut cmd = Command::new("/usr/bin/tar");
    cmd.arg("-xf").arg(archive).arg("-C").arg(into);
    if !rel.is_empty() {
        cmd.arg(rel);
    }
    let output = cmd.stdin(Stdio::null()).stderr(Stdio::piped()).output()?;
    if output.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        let msg = err.lines().last().unwrap_or("extraction failed").trim();
        Err(io::Error::other(msg.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_popular_archives() {
        for name in [
            "a.zip", "a.tar.gz", "a.tgz", "a.7z", "a.RAR", "a.iso", "a.jar", "a.whl", "a.cbz",
            "a.cbr", "a.xar", "a.cab", "a.cpio",
        ] {
            assert!(is_browsable_archive(name), "{name}");
        }
        for name in [".zip", "notes.txt", "README.md"] {
            assert!(!is_browsable_archive(name), "{name}");
        }
    }

    #[test]
    fn builds_nested_tree_and_hides_macosx() {
        let tree = ArchiveTree::from_paths(vec![
            ("src/main.rs".into(), false, Some(120)),
            ("src/lib/mod.rs".into(), false, Some(40)),
            ("__MACOSX/._src".into(), false, Some(10)),
            ("./README.md".into(), false, Some(50)),
        ]);
        let root = &tree.children["/"];
        assert_eq!(root.len(), 2);
        assert_eq!(root[0].name, "README.md");
        assert!(!root[0].is_dir);
        assert_eq!(root[1].name, "src");
        assert!(root[1].is_dir);

        let src = &tree.children["/src"];
        assert_eq!(src.len(), 2);
        assert_eq!(src[0].name, "lib");
        assert!(src[0].is_dir);
        assert_eq!(src[1].name, "main.rs");
        assert_eq!(src[1].size, Some(120));
    }

    #[test]
    fn parses_7z_slt_output() {
        let sample = "\
Path = archive.7z
Type = 7z

----------
Path = docs
Folder = +
Size = 0
Attributes = D

Path = docs/guide.txt
Folder = -
Size = 42
Attributes = A
";
        let items = parse_7z_slt(sample);
        assert_eq!(
            items,
            vec![
                ("docs".into(), true, Some(0)),
                ("docs/guide.txt".into(), false, Some(42)),
            ]
        );
    }

    #[test]
    fn browses_and_extracts_single_file_from_zip() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join("sub")).unwrap();
        std::fs::write(proj.join("sub/hello.txt"), b"hello archive").unwrap();
        let zip = dir.path().join("sample.zip");
        let status = Command::new("/usr/bin/zip")
            .current_dir(dir.path())
            .args(["-qr", "sample.zip", "proj"])
            .status()
            .unwrap();
        assert!(status.success());

        let vfs = ArchiveVfs::new(zip);
        assert_eq!(vfs.kind(), VfsKind::Archive);
        let root = vfs.list("/").unwrap();
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].name, "proj");
        assert!(root[0].is_dir);

        let sub = vfs.list("/proj/sub").unwrap();
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].name, "hello.txt");

        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let extracted = vfs.download("/proj/sub/hello.txt", &out, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&extracted).unwrap(), b"hello archive");
        assert!(vfs.delete("/proj").is_err());
    }
}
