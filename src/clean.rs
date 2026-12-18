//! Pull cleanup (formerly "Clone Ulang"): empty a project folder except the preserved paths.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

/// Like Python's normcase(normpath(entry)): backslashes, no "." segments, lower case.
pub fn normalize_entry(entry: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in entry.trim().split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() { ".".into() } else { parts.join("\\").to_lowercase() }
}

/// Deletes everything in `root` except `preserved` (paths relative to `root`).
/// Returns the relative paths kept and the (path, error) pairs that could not be deleted.
pub fn clean_project_folder(root: &Path, preserved: &[String]) -> io::Result<(Vec<String>, Vec<(String, String)>)> {
    let keep: HashSet<String> = preserved.iter().map(|e| normalize_entry(e)).collect();
    // Folders that hold a preserved path must be entered, not deleted whole
    let mut parents = HashSet::new();
    for entry in &keep {
        let mut parent = entry.as_str();
        while let Some(pos) = parent.rfind('\\') {
            parent = &parent[..pos];
            parents.insert(parent.to_string());
        }
    }

    let mut kept = Vec::new();
    let mut failed = Vec::new();
    clean_dir(root, "", &keep, &parents, &mut kept, &mut failed)?;
    Ok((kept, failed))
}

fn clean_dir(
    dir: &Path,
    rel: &str,
    keep: &HashSet<String>,
    parents: &HashSet<String>,
    kept: &mut Vec<String>,
    failed: &mut Vec<(String, String)>,
) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let item_rel = if rel.is_empty() { name } else { format!("{rel}\\{name}") };
        let key = item_rel.to_lowercase();
        if keep.contains(&key) {
            kept.push(item_rel);
            continue;
        }
        let result = (|| -> io::Result<()> {
            let kind = entry.file_type()?; // does not follow links/junctions
            if parents.contains(&key) && kind.is_dir() {
                clean_dir(&entry.path(), &item_rel, keep, parents, kept, failed)?;
                if fs::read_dir(entry.path())?.next().is_none() {
                    fs::remove_dir(entry.path())?;
                }
                Ok(())
            } else {
                remove_item(&entry.path(), kind)
            }
        })();
        if let Err(e) = result {
            failed.push((item_rel, e.to_string()));
        }
    }
    Ok(())
}

fn remove_item(path: &Path, kind: fs::FileType) -> io::Result<()> {
    if kind.is_symlink() {
        // Remove the link itself, never what it points to
        return fs::remove_file(path).or_else(|_| fs::remove_dir(path));
    }
    if kind.is_dir() {
        return fs::remove_dir_all(path);
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            // Read-only files can't be deleted on Windows until the flag is cleared
            let mut perms = fs::metadata(path)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;
            fs::remove_file(path)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn touch(root: &Path, rel: &str, readonly: bool) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"x").unwrap();
        if readonly {
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&p, perms).unwrap();
        }
    }

    fn tree(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                out.push(e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
                if e.file_type().unwrap().is_dir() {
                    walk(root, &e.path(), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_entry(" ./.IDEA/ "), ".idea");
        assert_eq!(normalize_entry("docs/notes.txt"), "docs\\notes.txt");
        assert_eq!(normalize_entry("a/b/../c"), "a\\c");
        assert_eq!(normalize_entry(""), ".");
    }

    #[test]
    fn keeps_preserved_and_removes_the_rest() {
        let root: PathBuf = std::env::temp_dir().join(format!("aspm-clean-{}", std::process::id())).join("a b'c");
        let _ = fs::remove_dir_all(root.parent().unwrap());
        for f in [".idea/workspace.xml", ".gitignore", "global.d.ts", "INDEX.D.TS", "tsconfig.json", ".clasp.json",
                  "appsscript.json", "Code.js", "old/x.js", "docs/notes.txt", "docs/junk.txt", "gone/y.js"] {
            touch(&root, f, false);
        }
        touch(&root, "readonly.js", true);
        touch(&root, "old/ro.js", true);

        let mut preserved: Vec<String> = crate::config::DEFAULT_PRESERVED.iter().map(|s| s.to_string()).collect();
        preserved.push("docs/notes.txt".into());
        preserved.push("gone/absent.txt".into());
        let (mut kept, failed) = clean_project_folder(&root, &preserved).unwrap();
        kept.sort();

        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(kept, [".gitignore", ".idea", "INDEX.D.TS", "docs\\notes.txt", "global.d.ts", "tsconfig.json"]);
        assert_eq!(tree(&root), [".gitignore", ".idea", ".idea/workspace.xml", "INDEX.D.TS", "docs", "docs/notes.txt",
                                 "global.d.ts", "tsconfig.json"]);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }
}
