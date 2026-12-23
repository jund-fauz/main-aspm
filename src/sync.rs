//! Git-like sync between a local clasp project and its Apps Script remote.
//!
//! - **base**: the remote files as they were at the last Pull, Push or Merge (like the commit both
//!   sides started from). Stored outside the project folder so clasp never pushes it.
//! - **local**: the files `clasp push` would send (`clasp status --json`).
//! - **remote**: a fresh clone of the script into a temp folder.
//!
//! Comparing the three tells what changed where, so ASPM can diff, merge (3-way, with conflict
//! markers), stash local changes, and refuse a push that would overwrite newer remote code.

use crate::clasp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Relative path (with `/`) -> text with `\n` line endings.
pub type Tree = BTreeMap<String, String>;

/// A file's content on one side; `None` means the file does not exist there.
pub type Side<'a> = Option<&'a String>;

pub const CONFLICT_START: &str = "<<<<<<< ";
pub const CONFLICT_MID: &str = "=======";
pub const CONFLICT_END: &str = ">>>>>>> ";

// ---- reading the two sides -------------------------------------------------------------------

fn normalize_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

fn normalize_rel(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string()
}

/// A path that stays inside the project folder (no `..`, no drive or root).
fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty() && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

/// The files `clasp push` would send, relative to `root`.
pub fn tracked_files(root: &Path) -> Result<Vec<String>, String> {
    if !root.join(".clasp.json").is_file() {
        return Err(format!("No .clasp.json in {}. Pull the project first.", root.display()));
    }
    let out = clasp::run("clasp status --json", Some(root)).map_err(|e| e.to_string())?;
    parse_status(&out.stdout).ok_or_else(|| {
        let msg = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
        format!("clasp status failed: {}", clasp::clean_text(msg))
    })
}

fn parse_status(stdout: &str) -> Option<Vec<String>> {
    let start = stdout.find('{')?;
    let value: serde_json::Value = serde_json::from_str(stdout[start..].trim()).ok()?;
    let files = value["filesToPush"].as_array()?;
    Some(files.iter().filter_map(|f| f.as_str()).map(normalize_rel).filter(|f| is_safe_rel(f)).collect())
}

/// Reads the tracked files of a local project.
pub fn read_local(root: &Path) -> Result<Tree, String> {
    let mut tree = Tree::new();
    for rel in tracked_files(root)? {
        match std::fs::read(root.join(&rel)) {
            Ok(bytes) => {
                tree.insert(rel, normalize_text(&bytes));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Could not read {rel}: {e}")),
        }
    }
    Ok(tree)
}

/// The script's files on Google (HEAD, or `version` when it isn't "latest"), plus the
/// `.clasp.json` clasp wrote for them.
pub struct Remote {
    pub tree: Tree,
    pub clasp_json: String,
}

/// Clones the script into a temp folder and reads it. `-P .` keeps clasp from picking up a
/// `.clasp.json` in a parent folder.
pub fn fetch_remote(script_id: &str, version: &str) -> Result<Remote, String> {
    let dir = std::env::temp_dir().join(format!("aspm-fetch-{}-{:x}", std::process::id(), unique()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let result = (|| {
        let mut command = format!("clasp clone \"{script_id}\"");
        if !version.is_empty() && version != "latest" {
            command.push_str(&format!(" {version}"));
        }
        command.push_str(" --rootDir . -P .");
        let out = clasp::run(&command, Some(&dir)).map_err(|e| e.to_string())?;
        let clasp_json = std::fs::read_to_string(dir.join(".clasp.json")).map_err(|_| {
            let text = clasp::clean_text(&format!("{}\n{}", out.stdout, out.stderr));
            if text.is_empty() { "clasp clone returned no files".to_string() } else { format!("clasp clone failed: {text}") }
        })?;
        let mut tree = Tree::new();
        read_dir_tree(&dir, &dir, &mut tree)?;
        tree.remove(".clasp.json");
        Ok(Remote { tree, clasp_json })
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn read_dir_tree(root: &Path, dir: &Path, tree: &mut Tree) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            read_dir_tree(root, &path, tree)?;
        } else if kind.is_file() {
            let rel = normalize_rel(&path.strip_prefix(root).unwrap_or(&path).to_string_lossy());
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            tree.insert(rel, normalize_text(&bytes));
        }
    }
    Ok(())
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    nanos ^ COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Writes (`Some`) or deletes (`None`) files under `root`.
pub fn apply_writes(root: &Path, writes: &BTreeMap<String, Option<String>>) -> Result<(), String> {
    for (rel, content) in writes {
        if !is_safe_rel(rel) {
            return Err(format!("Refusing to write outside the project: {rel}"));
        }
        let path = root.join(rel);
        match content {
            Some(text) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("{rel}: {e}"))?;
                }
                std::fs::write(&path, text).map_err(|e| format!("{rel}: {e}"))?;
            }
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("{rel}: {e}")),
                _ => {}
            },
        }
    }
    Ok(())
}

// ---- comparing -------------------------------------------------------------------------------

/// Same content, ignoring trailing whitespace at the end of the file and, for JSON, formatting
/// (Apps Script rewrites `appsscript.json` in its own style).
pub fn same_text(path: &str, a: &str, b: &str) -> bool {
    if a.trim_end() == b.trim_end() {
        return true;
    }
    if path.ends_with(".json") {
        if let (Ok(x), Ok(y)) = (serde_json::from_str::<serde_json::Value>(a), serde_json::from_str::<serde_json::Value>(b)) {
            return x == y;
        }
    }
    false
}

pub fn same(path: &str, a: Side, b: Side) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_text(path, a, b),
        _ => false,
    }
}

/// Paths whose content differs between two trees.
pub fn changed_paths(a: &Tree, b: &Tree) -> Vec<String> {
    let paths: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    paths.into_iter().filter(|p| !same(p, a.get(*p), b.get(*p))).cloned().collect()
}

pub fn has_conflict_markers(text: &str) -> bool {
    let mut stage = 0;
    for line in text.lines() {
        match stage {
            0 if line.starts_with(CONFLICT_START) => stage = 1,
            1 if line == CONFLICT_MID => stage = 2,
            2 if line.starts_with(CONFLICT_END) => return true,
            _ => {}
        }
    }
    false
}

/// Tracked files that still hold an unresolved merge conflict.
pub fn conflicted_files(tree: &Tree) -> Vec<String> {
    tree.iter().filter(|(_, text)| has_conflict_markers(text)).map(|(p, _)| p.clone()).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Modified,
    Deleted,
}

fn change(from: Side, to: Side) -> Option<Change> {
    match (from, to) {
        (None, Some(_)) => Some(Change::Added),
        (Some(_), None) => Some(Change::Deleted),
        (Some(_), Some(_)) => Some(Change::Modified),
        (None, None) => None,
    }
}

/// One file that differs between local and remote.
#[derive(Clone, Debug, Serialize)]
pub struct FileDiff {
    pub path: String,
    /// What the local side did since the base (None: unchanged, or no base known)
    pub local: Option<Change>,
    /// What the remote side did since the base
    pub remote: Option<Change>,
    pub local_text: Option<String>,
    pub remote_text: Option<String>,
    pub base_text: Option<String>,
}

impl FileDiff {
    pub fn summary(&self, has_base: bool) -> String {
        let word = |c: Change| match c {
            Change::Added => "added",
            Change::Modified => "modified",
            Change::Deleted => "deleted",
        };
        match (self.local, self.remote) {
            (Some(l), None) => format!("local {}", word(l)),
            (None, Some(r)) => format!("remote {}", word(r)),
            (Some(l), Some(r)) => format!("both changed (local {}, remote {})", word(l), word(r)),
            (None, None) if !has_base => match (&self.local_text, &self.remote_text) {
                (Some(_), None) => "only local".into(),
                (None, Some(_)) => "only remote".into(),
                _ => "differs".into(),
            },
            (None, None) => "differs".into(),
        }
    }
}

/// Local vs remote, with the base to tell which side changed.
pub fn compare(base: Option<&Tree>, local: &Tree, remote: &Tree) -> Vec<FileDiff> {
    let paths: BTreeSet<&String> = local.keys().chain(remote.keys()).chain(base.into_iter().flat_map(|b| b.keys())).collect();
    let mut out = Vec::new();
    for path in paths {
        let (l, r) = (local.get(path), remote.get(path));
        if same(path, l, r) {
            continue;
        }
        let b = base.and_then(|b| b.get(path));
        let (lc, rc) = match base {
            Some(_) => (
                if same(path, b, l) { None } else { change(b, l) },
                if same(path, b, r) { None } else { change(b, r) },
            ),
            None => (None, None),
        };
        out.push(FileDiff {
            path: path.clone(),
            local: lc,
            remote: rc,
            local_text: l.cloned(),
            remote_text: r.cloned(),
            base_text: b.cloned(),
        });
    }
    out
}

// ---- the manifest (appsscript.json) ----------------------------------------------------------

pub const MANIFEST: &str = "appsscript.json";

/// How the local `appsscript.json` differs from the one on Google, so a push question can show it.
#[derive(Clone, Debug)]
pub struct ManifestDiff {
    pub file: FileDiff,
    /// One line per setting that differs; empty when only the formatting differs or when either
    /// side isn't valid JSON (then only the text diff tells)
    pub changes: Vec<String>,
    pub valid_json: bool,
}

/// The manifest's path in a tree: at the root, or in the project's `rootDir`.
fn manifest_path(tree: &Tree) -> Option<&String> {
    tree.keys().find(|p| *p == MANIFEST).or_else(|| tree.keys().find(|p| p.ends_with("/appsscript.json")))
}

/// Local vs Google manifest, None when either side has none. Same texts still give a (formatting
/// only) diff: clasp also asks when just the line endings differ, which a `Tree` doesn't keep.
pub fn manifest_diff(base: Option<&Tree>, local: &Tree, remote: &Tree) -> Option<ManifestDiff> {
    let path = manifest_path(local)?;
    let ours = &local[path];
    let theirs = &remote[manifest_path(remote)?];
    let base_text = base.and_then(|b| manifest_path(b).map(|p| &b[p]));
    let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).ok();
    let mut changes = Vec::new();
    let mut valid_json = false;
    if let (Some(l), Some(r)) = (parse(ours), parse(theirs)) {
        valid_json = true;
        json_changes("", Some(&l), Some(&r), &mut changes);
    }
    let side = |text: &String| match base_text {
        Some(b) if !same_text(path, b, text) => Some(Change::Modified),
        _ => None,
    };
    Some(ManifestDiff {
        file: FileDiff {
            path: path.clone(),
            local: side(ours),
            remote: side(theirs),
            local_text: Some(ours.clone()),
            remote_text: Some(theirs.clone()),
            base_text: base_text.cloned(),
        },
        changes,
        valid_json,
    })
}

fn json_changes(field: &str, local: Option<&serde_json::Value>, remote: Option<&serde_json::Value>, out: &mut Vec<String>) {
    use serde_json::Value;
    if local == remote {
        return;
    }
    let join = |key: &str| if field.is_empty() { key.to_string() } else { format!("{field}.{key}") };
    match (local, remote) {
        (Some(Value::Object(l)), Some(Value::Object(r))) => {
            let keys: BTreeSet<&String> = l.keys().chain(r.keys()).collect();
            for key in keys {
                json_changes(&join(key), l.get(key), r.get(key), out);
            }
        }
        (Some(Value::Array(l)), Some(Value::Array(r))) => {
            // Services and libraries are matched by name, so one changed version isn't a new list
            let name = |v: &Value| v["userSymbol"].as_str().map(String::from);
            let names = |list: &[Value]| list.iter().map(name).collect::<Option<BTreeSet<String>>>().filter(|s| s.len() == list.len());
            if let (Some(ln), Some(rn)) = (names(l), names(r)) {
                let before = out.len();
                let find = |list: &'_ [Value], n: &str| list.iter().find(|v| v["userSymbol"] == n).cloned();
                for n in ln.union(&rn) {
                    json_changes(&format!("{field}[{n}]"), find(l, n).as_ref(), find(r, n).as_ref(), out);
                }
                if out.len() > before {
                    return;
                }
            } else {
                let before = out.len();
                out.extend(l.iter().filter(|v| !r.contains(v)).map(|v| format!("{field}: {v} is only in local")));
                out.extend(r.iter().filter(|v| !l.contains(v)).map(|v| format!("{field}: {v} is only on Google")));
                if out.len() > before {
                    return;
                }
            }
            out.push(format!("{field}: same entries, different order or count"));
        }
        (Some(l), Some(r)) => out.push(format!("{field}: {l} in local, {r} on Google")),
        (Some(l), None) => out.push(format!("{field}: {l} is only in local")),
        (None, Some(r)) => out.push(format!("{field}: {r} is only on Google")),
        (None, None) => {}
    }
}

// ---- line diff (Myers) -----------------------------------------------------------------------

/// `a[a_start..a_end]` is replaced by `b[b_start..b_end]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub a_start: usize,
    pub a_end: usize,
    pub b_start: usize,
    pub b_end: usize,
}

/// Past this many edits the diff stops looking for a minimal script and replaces the middle whole.
const MAX_EDIT_DISTANCE: usize = 4000;

/// The changed regions between two line lists, in order.
pub fn hunks<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Hunk> {
    // Common prefix and suffix are unchanged; the search only runs on the middle.
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    if am.is_empty() && bm.is_empty() {
        return Vec::new();
    }

    // matched[i] = Some(j) when am[i] == bm[j] is part of the common subsequence
    let pairs = myers_pairs(am, bm).unwrap_or_default();
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (pi, pj) in pairs.into_iter().chain(std::iter::once((am.len(), bm.len()))) {
        if pi > i || pj > j {
            out.push(Hunk { a_start: pre + i, a_end: pre + pi, b_start: pre + j, b_end: pre + pj });
        }
        i = pi + 1;
        j = pj + 1;
    }
    out
}

/// Matching (a index, b index) pairs of a shortest edit script, or None past the edit limit.
fn myers_pairs<T: PartialEq>(a: &[T], b: &[T]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let limit = max.min(MAX_EDIT_DISTANCE);
    let off = max as isize + 1;
    let mut v = vec![0isize; 2 * max + 3];
    // trace[d] holds v[-d..=d] as it was before step d
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = false;
    for d in 0..=limit as isize {
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let idx = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) { v[idx + 1] } else { v[idx - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                found = true;
                break;
            }
            k += 2;
        }
        if found {
            break;
        }
    }
    if !found {
        return None;
    }

    let mut pairs = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len() as isize).rev() {
        let prev = &trace[d as usize];
        let at = |k: isize| prev[(k + d) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) { k + 1 } else { k - 1 };
        let (prev_x, prev_y) = if d == 0 { (0, 0) } else { (at(prev_k), at(prev_k) - prev_k) };
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            pairs.push((x as usize, y as usize));
        }
        if d > 0 {
            if x == prev_x {
                y -= 1;
            } else {
                x -= 1;
            }
        }
    }
    pairs.reverse();
    Some(pairs)
}

/// Lines with their trailing `\n`, so joining them gives the text back exactly.
fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Header,
    Context,
    Removed,
    Added,
}

/// A unified diff of `old` -> `new` with `context` unchanged lines around each change.
pub fn unified(old: &str, new: &str, context: usize) -> Vec<(LineKind, String)> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let hs = hunks(&a, &b);
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < hs.len() {
        // Hunks closer than 2*context share one block
        let mut last = idx;
        while last + 1 < hs.len() && hs[last + 1].a_start - hs[last].a_end <= 2 * context {
            last += 1;
        }
        let first = hs[idx];
        let end = hs[last];
        let a_from = first.a_start.saturating_sub(context);
        let a_to = (end.a_end + context).min(a.len());
        let b_from = first.b_start - (first.a_start - a_from);
        let b_to = (end.b_end + (a_to - end.a_end)).min(b.len());
        out.push((LineKind::Header, format!("@@ -{},{} +{},{} @@", a_from + 1, a_to - a_from, b_from + 1, b_to - b_from)));
        let mut pos = a_from;
        for h in &hs[idx..=last] {
            out.extend(a[pos..h.a_start].iter().map(|l| (LineKind::Context, l.to_string())));
            out.extend(a[h.a_start..h.a_end].iter().map(|l| (LineKind::Removed, l.to_string())));
            out.extend(b[h.b_start..h.b_end].iter().map(|l| (LineKind::Added, l.to_string())));
            pos = h.a_end;
        }
        out.extend(a[pos..a_to].iter().map(|l| (LineKind::Context, l.to_string())));
        idx = last + 1;
    }
    out
}

// ---- 3-way merge -----------------------------------------------------------------------------

/// Labels written into conflict markers.
#[derive(Clone, Copy)]
pub struct Labels {
    pub ours: &'static str,
    pub theirs: &'static str,
}

pub const LOCAL_REMOTE: Labels = Labels { ours: "LOCAL", theirs: "REMOTE" };
pub const LOCAL_STASH: Labels = Labels { ours: "LOCAL", theirs: "STASH" };

/// Merges the changes `ours` and `theirs` made to `base`. Returns the text and the number of
/// conflicts (regions both sides changed differently, written between markers).
pub fn merge3(base: &str, ours: &str, theirs: &str, labels: Labels) -> (String, usize) {
    let b = split_lines(base);
    let o = split_lines(ours);
    let t = split_lines(theirs);
    let ho = hunks(&b, &o);
    let ht = hunks(&b, &t);

    // Text of one side for base[start..end), given that side's hunks inside the range.
    let side_text = |lines: &[&str], hs: &[Hunk], start: usize, end: usize| -> String {
        let mut s = String::new();
        let mut cur = start;
        for h in hs {
            s.extend(b[cur..h.a_start].iter().copied());
            s.extend(lines[h.b_start..h.b_end].iter().copied());
            cur = h.a_end;
        }
        s.extend(b[cur..end].iter().copied());
        s
    };

    let mut out = String::new();
    let mut conflicts = 0;
    let (mut i, mut j, mut pos) = (0, 0, 0);
    while i < ho.len() || j < ht.len() {
        let start = match (ho.get(i), ht.get(j)) {
            (Some(x), Some(y)) => x.a_start.min(y.a_start),
            (Some(x), None) => x.a_start,
            (None, Some(y)) => y.a_start,
            (None, None) => break,
        };
        let mut end = start;
        let (i0, j0) = (i, j);
        // Grow the region while a hunk from either side starts inside (or right at) its end.
        loop {
            let mut grew = false;
            while let Some(h) = ho.get(i).filter(|h| h.a_start <= end) {
                end = end.max(h.a_end);
                i += 1;
                grew = true;
            }
            while let Some(h) = ht.get(j).filter(|h| h.a_start <= end) {
                end = end.max(h.a_end);
                j += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
        out.extend(b[pos..start].iter().copied());
        let (co, ct) = (&ho[i0..i], &ht[j0..j]);
        if ct.is_empty() {
            out.push_str(&side_text(&o, co, start, end));
        } else if co.is_empty() {
            out.push_str(&side_text(&t, ct, start, end));
        } else {
            let so = side_text(&o, co, start, end);
            let st = side_text(&t, ct, start, end);
            if so == st {
                out.push_str(&so);
            } else {
                conflicts += 1;
                let close = |s: &str| if s.is_empty() || s.ends_with('\n') { s.to_string() } else { format!("{s}\n") };
                out.push_str(&format!("{CONFLICT_START}{}\n", labels.ours));
                out.push_str(&close(&so));
                out.push_str(&format!("{CONFLICT_MID}\n"));
                out.push_str(&close(&st));
                out.push_str(&format!("{CONFLICT_END}{}\n", labels.theirs));
            }
        }
        pos = end;
    }
    out.extend(b[pos..].iter().copied());
    (out, conflicts)
}

pub struct MergeOutcome {
    /// Files to write (`Some`) or delete (`None`) in the working folder
    pub writes: BTreeMap<String, Option<String>>,
    /// Files that need a manual fix, with the reason
    pub conflicts: Vec<String>,
    /// Files that took the other side's change cleanly
    pub updated: Vec<String>,
    /// Files written with conflict markers, with the three sides a merge tool needs
    pub text_conflicts: BTreeMap<String, MergeSides>,
}

/// Brings `theirs`' changes (relative to `base`) into `ours`, file by file. Only `paths` are
/// looked at when given.
pub fn merge_trees(
    base: &BTreeMap<String, Option<String>>,
    ours: &Tree,
    theirs: &BTreeMap<String, Option<String>>,
    paths: &BTreeSet<String>,
    labels: Labels,
) -> MergeOutcome {
    let mut outcome =
        MergeOutcome { writes: BTreeMap::new(), conflicts: Vec::new(), updated: Vec::new(), text_conflicts: BTreeMap::new() };
    for path in paths {
        let b = base.get(path).and_then(Option::as_ref);
        let o = ours.get(path);
        let t = theirs.get(path).and_then(Option::as_ref);
        if same(path, o, t) || same(path, b, t) {
            continue; // nothing new from their side
        }
        if same(path, b, o) {
            outcome.writes.insert(path.clone(), t.cloned());
            outcome.updated.push(path.clone());
            continue;
        }
        match (o, t) {
            (Some(o), Some(t)) => {
                let (merged, n) = merge3(b.map(String::as_str).unwrap_or(""), o, t, labels);
                if merged != *o {
                    outcome.writes.insert(path.clone(), Some(merged));
                }
                if n > 0 {
                    outcome.conflicts.push(format!("{path} ({n} conflict{})", if n == 1 { "" } else { "s" }));
                    outcome.text_conflicts.insert(
                        path.clone(),
                        MergeSides { base: b.cloned().unwrap_or_default(), ours: o.clone(), theirs: t.clone() },
                    );
                } else {
                    outcome.updated.push(path.clone());
                }
            }
            (Some(_), None) => outcome.conflicts.push(format!("{path} (deleted on {}, changed on {}: kept {})", labels.theirs, labels.ours, labels.ours)),
            (None, Some(t)) => {
                outcome.writes.insert(path.clone(), Some(t.clone()));
                outcome.conflicts.push(format!("{path} (deleted on {}, changed on {}: restored {})", labels.ours, labels.theirs, labels.theirs));
            }
            (None, None) => {}
        }
    }
    outcome
}

pub fn as_sides(tree: &Tree) -> BTreeMap<String, Option<String>> {
    tree.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect()
}

// ---- per-project storage (base + stash) ------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BaseFile {
    #[serde(default)]
    script_id: String,
    #[serde(default)]
    saved_at: i64,
    files: Tree,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StashEntry {
    pub created: i64,
    pub message: String,
    /// The base content of each stashed path (None: did not exist)
    pub base: BTreeMap<String, Option<String>>,
    /// The stashed local content of each path (None: deleted locally)
    pub files: BTreeMap<String, Option<String>>,
}

/// The three versions of a conflicted file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeSides {
    /// At the last sync ("" when the file did not exist)
    pub base: String,
    /// Local, before the merge
    pub ours: String,
    /// Google (Merge) or the stash (Stash Pop)
    pub theirs: String,
}

/// A Merge or Stash Pop that left conflicts, like git's MERGE_HEAD: what Abort Merge puts back
/// and what a 3-way merge tool shows. Cleared once no conflicted file has markers left.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeState {
    pub script_id: String,
    pub created: i64,
    /// Label of the other side in the markers: "REMOTE" or "STASH"
    pub theirs_label: String,
    /// The content each path had before the merge wrote it (None: did not exist)
    pub restore: BTreeMap<String, Option<String>>,
    /// The base before the merge, put back by Abort (None: the merge did not change it)
    pub prev_base: Option<Tree>,
    /// Files written with conflict markers
    pub files: BTreeMap<String, MergeSides>,
}

/// Where ASPM keeps one project's base and stash: `%USERPROFILE%\.aspm\sync\<folder>-<hash>`.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn for_project(project_path: &str) -> Self {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        Self::in_root(&home.join(".aspm").join("sync"), project_path)
    }

    pub fn in_root(root: &Path, project_path: &str) -> Self {
        let norm = project_path.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
        // FNV-1a: stable across runs and Rust versions
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in norm.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        let folder = crate::util::to_kebab_case(&crate::util::format_name_from_path(&norm));
        let folder = if folder.is_empty() { "project".to_string() } else { folder };
        Self { dir: root.join(format!("{folder}-{hash:016x}")) }
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn base_file(&self) -> PathBuf {
        self.dir.join("base.json")
    }

    fn stash_file(&self) -> PathBuf {
        self.dir.join("stash.json")
    }

    fn merge_file(&self) -> PathBuf {
        self.dir.join("merge.json")
    }

    pub fn load_merge(&self) -> Option<MergeState> {
        std::fs::read(self.merge_file()).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    pub fn save_merge(&self, state: &MergeState) -> Result<(), String> {
        self.write_json(&self.merge_file(), state)
    }

    /// Forgets an unfinished merge (after Pull, Push, Abort, or once it is resolved).
    pub fn clear_merge(&self) -> Result<(), String> {
        match std::fs::remove_file(self.merge_file()) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    pub fn load_base(&self) -> Option<Tree> {
        let bytes = std::fs::read(self.base_file()).ok()?;
        serde_json::from_slice::<BaseFile>(&bytes).ok().map(|b| b.files)
    }

    pub fn save_base(&self, script_id: &str, files: &Tree) -> Result<(), String> {
        let data = BaseFile { script_id: script_id.into(), saved_at: crate::util::now_unix(), files: files.clone() };
        self.write_json(&self.base_file(), &data)
    }

    pub fn stashes(&self) -> Vec<StashEntry> {
        std::fs::read(self.stash_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_stashes(&self, stashes: &[StashEntry]) -> Result<(), String> {
        if stashes.is_empty() {
            return match std::fs::remove_file(self.stash_file()) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        self.write_json(&self.stash_file(), &stashes)
    }

    fn write_json<T: Serialize>(&self, file: &Path, data: &T) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("Could not create {}: {e}", self.dir.display()))?;
        let json = serde_json::to_vec(data).map_err(|e| e.to_string())?;
        // Write then rename, so a crash never leaves half a base behind
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, file).map_err(|e| format!("Could not write {}: {e}", file.display()))
    }
}

// ---- operations on a project folder ------------------------------------------------------------

/// Local changes since the base: path -> (base content, local content).
pub fn local_changes(base: &Tree, local: &Tree) -> BTreeMap<String, (Option<String>, Option<String>)> {
    changed_paths(base, local)
        .into_iter()
        .map(|p| {
            let entry = (base.get(&p).cloned(), local.get(&p).cloned());
            (p, entry)
        })
        .collect()
}

/// Saves the local changes as a new stash entry and puts the base content back in the folder.
/// Returns the stashed paths.
pub fn stash(root: &Path, store: &Store, base: &Tree, local: &Tree, message: &str) -> Result<Vec<String>, String> {
    let changes = local_changes(base, local);
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    let entry = StashEntry {
        created: crate::util::now_unix(),
        message: message.to_string(),
        base: changes.iter().map(|(p, (b, _))| (p.clone(), b.clone())).collect(),
        files: changes.iter().map(|(p, (_, l))| (p.clone(), l.clone())).collect(),
    };
    let mut stashes = store.stashes();
    stashes.push(entry);
    store.save_stashes(&stashes)?;
    let restore: BTreeMap<String, Option<String>> = changes.iter().map(|(p, (b, _))| (p.clone(), b.clone())).collect();
    apply_writes(root, &restore)?;
    Ok(changes.into_keys().collect())
}

/// Applies the newest stash on top of the folder's current files. The entry is dropped when it
/// applied without conflicts, and kept otherwise.
pub fn stash_pop(root: &Path, store: &Store, local: &Tree) -> Result<Option<(StashEntry, MergeOutcome)>, String> {
    let mut stashes = store.stashes();
    let Some(entry) = stashes.last().cloned() else {
        return Ok(None);
    };
    let paths: BTreeSet<String> = entry.files.keys().cloned().collect();
    let outcome = merge_trees(&entry.base, local, &entry.files, &paths, LOCAL_STASH);
    apply_writes(root, &outcome.writes)?;
    // The base is untouched, so the script id (only needed to restore a base) can stay empty
    record_merge(store, "", LOCAL_STASH.theirs, None, local, &outcome)?;
    if outcome.conflicts.is_empty() {
        stashes.pop();
        store.save_stashes(&stashes)?;
    }
    Ok(Some((entry, outcome)))
}

/// Remembers a merge that left conflicts (or forgets the previous one when it left none).
/// `ours` is the local tree before `outcome.writes` were applied.
pub fn record_merge(
    store: &Store,
    script_id: &str,
    theirs_label: &str,
    prev_base: Option<Tree>,
    ours: &Tree,
    outcome: &MergeOutcome,
) -> Result<(), String> {
    if outcome.text_conflicts.is_empty() {
        return store.clear_merge();
    }
    store.save_merge(&MergeState {
        script_id: script_id.into(),
        created: crate::util::now_unix(),
        theirs_label: theirs_label.into(),
        restore: outcome.writes.keys().map(|p| (p.clone(), ours.get(p).cloned())).collect(),
        prev_base,
        files: outcome.text_conflicts.clone(),
    })
}

/// The unfinished merge and its files that still hold conflict markers. A merge with none left
/// is finished: it is forgotten and None returned.
pub fn active_merge(store: &Store, local: &Tree) -> Option<(MergeState, Vec<String>)> {
    let state = store.load_merge()?;
    let unresolved: Vec<String> =
        state.files.keys().filter(|p| local.get(*p).is_some_and(|t| has_conflict_markers(t))).cloned().collect();
    if unresolved.is_empty() {
        let _ = store.clear_merge();
        return None;
    }
    Some((state, unresolved))
}

/// Undoes the unfinished merge: every file it wrote gets its old content back, and the base
/// what it was before. Returns the restored paths, or None when no merge is in progress.
pub fn abort_merge(root: &Path, store: &Store) -> Result<Option<Vec<String>>, String> {
    let Some(state) = store.load_merge() else {
        return Ok(None);
    };
    apply_writes(root, &state.restore)?;
    if let Some(base) = &state.prev_base {
        store.save_base(&state.script_id, base)?;
    }
    store.clear_merge()?;
    Ok(Some(state.restore.into_keys().collect()))
}

/// Resolves one conflicted file by taking one side whole (`git checkout --ours/--theirs`).
pub fn take_side(root: &Path, store: &Store, path: &str, theirs: bool) -> Result<(), String> {
    let state = store.load_merge().ok_or("No merge is in progress.")?;
    let sides = state.files.get(path).ok_or_else(|| format!("{path} has no merge conflict."))?;
    let text = if theirs { &sides.theirs } else { &sides.ours };
    apply_writes(root, &BTreeMap::from([(path.to_string(), Some(text.clone()))]))
}

/// Puts the base content back for files changed or deleted locally. Files added locally are left
/// alone (like untracked files in git). Returns (restored, left alone).
pub fn discard(root: &Path, base: &Tree, local: &Tree) -> Result<(Vec<String>, Vec<String>), String> {
    let mut writes = BTreeMap::new();
    let mut added = Vec::new();
    for (path, (b, _)) in local_changes(base, local) {
        match b {
            Some(text) => {
                writes.insert(path, Some(text));
            }
            None => added.push(path),
        }
    }
    apply_writes(root, &writes)?;
    Ok((writes.into_keys().collect(), added))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(items: &[(&str, &str)]) -> Tree {
        items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn apply(a: &[&str], b: &[&str]) -> Vec<String> {
        // Rebuilding b from a and the hunks proves they are correct
        let mut out = Vec::new();
        let mut pos = 0;
        for h in hunks(a, b) {
            out.extend(a[pos..h.a_start].iter().map(|s| s.to_string()));
            out.extend(b[h.b_start..h.b_end].iter().map(|s| s.to_string()));
            pos = h.a_end;
        }
        out.extend(a[pos..].iter().map(|s| s.to_string()));
        out
    }

    #[test]
    fn hunks_rebuild_the_new_side() {
        let cases: Vec<(Vec<&str>, Vec<&str>)> = vec![
            (vec![], vec![]),
            (vec![], vec!["a"]),
            (vec!["a"], vec![]),
            (vec!["a", "b", "c"], vec!["a", "b", "c"]),
            (vec!["a", "b", "c", "a", "b", "b", "a"], vec!["c", "b", "a", "b", "a", "c"]),
            (vec!["x", "a", "b", "y"], vec!["a", "z", "b"]),
            (vec!["1", "2", "3", "4", "5"], vec!["1", "two", "3", "5", "6"]),
        ];
        for (a, b) in cases {
            assert_eq!(apply(&a, &b), b.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{a:?} -> {b:?}");
        }
        assert_eq!(hunks(&["a", "b", "c"], &["a", "x", "c"]), vec![Hunk { a_start: 1, a_end: 2, b_start: 1, b_end: 2 }]);
    }

    #[test]
    fn hunks_are_minimal() {
        let a = ["a", "b", "c", "a", "b", "b", "a"];
        let b = ["c", "b", "a", "b", "a", "c"];
        let edits: usize = hunks(&a, &b).iter().map(|h| (h.a_end - h.a_start) + (h.b_end - h.b_start)).sum();
        assert_eq!(edits, 5); // the classic Myers example: D = 5
    }

    #[test]
    fn unified_diff_shows_context_and_changes() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\nfour\n5\n6\n7\n8\n9\nten\n";
        let lines = unified(old, new, 1);
        let text: Vec<String> = lines
            .iter()
            .map(|(k, l)| match k {
                LineKind::Header => l.clone(),
                LineKind::Context => format!(" {l}"),
                LineKind::Removed => format!("-{l}"),
                LineKind::Added => format!("+{l}"),
            })
            .collect();
        assert_eq!(text, ["@@ -3,3 +3,3 @@", " 3", "-4", "+four", " 5", "@@ -9,1 +9,2 @@", " 9", "+ten"]);
    }

    #[test]
    fn merge3_combines_separate_changes() {
        let base = "a\nb\nc\nd\ne\n";
        let ours = "A\nb\nc\nd\ne\n";
        let theirs = "a\nb\nc\nd\nE\n";
        assert_eq!(merge3(base, ours, theirs, LOCAL_REMOTE), ("A\nb\nc\nd\nE\n".to_string(), 0));
        // Same change on both sides is not a conflict
        assert_eq!(merge3(base, ours, ours, LOCAL_REMOTE), (ours.to_string(), 0));
    }

    #[test]
    fn merge3_marks_conflicts() {
        let (text, n) = merge3("a\nb\nc\n", "a\nB1\nc\n", "a\nB2\nc\n", LOCAL_REMOTE);
        assert_eq!(n, 1);
        assert_eq!(text, "a\n<<<<<<< LOCAL\nB1\n=======\nB2\n>>>>>>> REMOTE\nc\n");
        assert!(has_conflict_markers(&text));
        assert!(!has_conflict_markers("a\n=======\nb\n"));
    }

    #[test]
    fn merge3_without_trailing_newline() {
        let (text, n) = merge3("a\nb", "a\nx", "a\ny", LOCAL_REMOTE);
        assert_eq!(n, 1);
        assert_eq!(text, "a\n<<<<<<< LOCAL\nx\n=======\ny\n>>>>>>> REMOTE\n");
    }

    #[test]
    fn same_text_ignores_json_formatting_and_trailing_space() {
        assert!(same_text("appsscript.json", "{\"a\":1,\"b\":[1]}", "{\n  \"b\": [1],\n  \"a\": 1\n}\n"));
        assert!(same_text("Code.js", "x\n", "x"));
        assert!(!same_text("Code.js", "x", "y"));
        assert!(!same_text("Code.js", "{\"a\":1}", "{ \"a\": 1 }"));
    }

    #[test]
    fn manifest_diff_names_the_settings_that_differ() {
        let local = tree(&[("src/appsscript.json", r#"{"timeZone":"Asia/Jakarta","oauthScopes":["a","b"],
            "dependencies":{"libraries":[{"userSymbol":"MASTER","version":"3"}]},"webapp":{"access":"ANYONE"}}"#)]);
        let remote = tree(&[("appsscript.json", r#"{"timeZone":"America/New_York","oauthScopes":["b","c"],
            "dependencies":{"libraries":[{"userSymbol":"MASTER","version":"4"}]},"runtimeVersion":"V8"}"#)]);
        let d = manifest_diff(None, &local, &remote).unwrap();
        assert_eq!(d.file.path, "src/appsscript.json");
        assert_eq!(d.changes, [
            r#"dependencies.libraries[MASTER].version: "3" in local, "4" on Google"#,
            r#"oauthScopes: "a" is only in local"#,
            r#"oauthScopes: "c" is only on Google"#,
            r#"runtimeVersion: "V8" is only on Google"#,
            r#"timeZone: "Asia/Jakarta" in local, "America/New_York" on Google"#,
            r#"webapp: {"access":"ANYONE"} is only in local"#,
        ]);
    }

    #[test]
    fn manifest_diff_handles_formatting_order_and_broken_json() {
        let m = |s: &str| tree(&[("appsscript.json", s)]);
        let d = manifest_diff(None, &m("{\"a\":1}"), &m("{\n  \"a\": 1\n}")).unwrap();
        assert!(d.valid_json && d.changes.is_empty());
        let d = manifest_diff(None, &m("{oops"), &m("{\"a\":1}")).unwrap();
        assert!(!d.valid_json && d.changes.is_empty());
        let d = manifest_diff(None, &m(r#"{"s":["a","b"]}"#), &m(r#"{"s":["b","a"]}"#)).unwrap();
        assert_eq!(d.changes, ["s: same entries, different order or count"]);
        // CRLF vs LF on disk: equal here, but clasp asks
        assert!(manifest_diff(None, &m("{}"), &m("{}")).unwrap().changes.is_empty());
        assert!(manifest_diff(None, &m("{}"), &tree(&[("A.js", "")])).is_none());
        // With a base, the diff tells which side changed
        let d = manifest_diff(Some(&m("{}")), &m("{}"), &m("{\"a\":1}")).unwrap();
        assert_eq!((d.file.local, d.file.remote), (None, Some(Change::Modified)));
    }

    #[test]
    fn compare_tells_which_side_changed() {
        let base = tree(&[("a.js", "1"), ("b.js", "1"), ("c.js", "1"), ("gone.js", "1")]);
        let local = tree(&[("a.js", "2"), ("b.js", "1"), ("c.js", "2"), ("new.js", "1"), ("gone.js", "1")]);
        let remote = tree(&[("a.js", "1"), ("b.js", "3"), ("c.js", "3")]);
        let diffs = compare(Some(&base), &local, &remote);
        let got: Vec<(String, Option<Change>, Option<Change>)> = diffs.iter().map(|d| (d.path.clone(), d.local, d.remote)).collect();
        assert_eq!(
            got,
            vec![
                ("a.js".into(), Some(Change::Modified), None),
                ("b.js".into(), None, Some(Change::Modified)),
                ("c.js".into(), Some(Change::Modified), Some(Change::Modified)),
                ("gone.js".into(), None, Some(Change::Deleted)),
                ("new.js".into(), Some(Change::Added), None),
            ]
        );
        assert_eq!(diffs[2].summary(true), "both changed (local modified, remote modified)");
    }

    #[test]
    fn merge_trees_handles_every_case() {
        let base = tree(&[("same.js", "1\n"), ("ours.js", "1\n"), ("theirs.js", "1\n"), ("both.js", "a\nb\nc\n"), ("del.js", "1\n"), ("mod_del.js", "1\n")]);
        let ours = tree(&[("same.js", "1\n"), ("ours.js", "2\n"), ("theirs.js", "1\n"), ("both.js", "A\nb\nc\n"), ("del.js", "1\n"), ("mod_del.js", "2\n")]);
        let theirs = tree(&[("same.js", "1\n"), ("ours.js", "1\n"), ("theirs.js", "3\n"), ("both.js", "a\nb\nC\n"), ("added.js", "new\n")]);
        let paths: BTreeSet<String> = base.keys().chain(ours.keys()).chain(theirs.keys()).cloned().collect();
        let out = merge_trees(&as_sides(&base), &ours, &as_sides(&theirs), &paths, LOCAL_REMOTE);
        let expected: BTreeMap<String, Option<String>> = [
            ("added.js", Some("new\n")),
            ("both.js", Some("A\nb\nC\n")),
            ("del.js", None),
            ("theirs.js", Some("3\n")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.map(String::from)))
        .collect();
        assert_eq!(out.writes, expected);
        assert_eq!(out.conflicts, vec!["mod_del.js (deleted on REMOTE, changed on LOCAL: kept LOCAL)"]);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aspm-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn store_round_trips_base_and_stash() {
        let root = temp_dir("store");
        let store = Store::in_root(&root, r"D:\Apps\My-Project\");
        assert_eq!(store.dir, Store::in_root(&root, "d:/apps/my-project").dir);
        assert!(store.dir.file_name().unwrap().to_string_lossy().starts_with("my-project-"));
        assert!(store.load_base().is_none());
        let base = tree(&[("Code.js", "x")]);
        store.save_base("id", &base).unwrap();
        assert_eq!(store.load_base(), Some(base));
        assert!(store.stashes().is_empty());
        store.save_stashes(&[]).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stash_then_pop_restores_local_changes() {
        let root = temp_dir("stash");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = Store::in_root(&root.join("store"), &project.to_string_lossy());
        let base = tree(&[("Code.js", "a\nb\nc\n"), ("Old.js", "old\n")]);
        let local = tree(&[("Code.js", "a\nB\nc\n"), ("New.js", "new\n")]);
        apply_writes(&project, &as_sides(&local)).unwrap();

        let stashed = stash(&project, &store, &base, &local, "test").unwrap();
        assert_eq!(stashed, ["Code.js", "New.js", "Old.js"]);
        assert_eq!(std::fs::read_to_string(project.join("Code.js")).unwrap(), "a\nb\nc\n");
        assert_eq!(std::fs::read_to_string(project.join("Old.js")).unwrap(), "old\n");
        assert!(!project.join("New.js").exists());
        assert_eq!(store.stashes().len(), 1);

        // Meanwhile a pull changed another line of Code.js
        let now = tree(&[("Code.js", "a\nb\nc\nd\n"), ("Old.js", "old\n")]);
        apply_writes(&project, &as_sides(&now)).unwrap();
        let (_, outcome) = stash_pop(&project, &store, &now).unwrap().unwrap();
        assert!(outcome.conflicts.is_empty(), "{:?}", outcome.conflicts);
        assert_eq!(std::fs::read_to_string(project.join("Code.js")).unwrap(), "a\nB\nc\nd\n");
        assert_eq!(std::fs::read_to_string(project.join("New.js")).unwrap(), "new\n");
        assert!(!project.join("Old.js").exists());
        assert!(store.stashes().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merge_state_abort_and_take_side() {
        let root = temp_dir("merge");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = Store::in_root(&root.join("store"), &project.to_string_lossy());
        let base = tree(&[("Code.js", "a\nb\nc\n"), ("Other.js", "o\n")]);
        let local = tree(&[("Code.js", "a\nLOCAL\nc\n"), ("Other.js", "o\n")]);
        let remote = tree(&[("Code.js", "a\nGOOGLE\nc\n"), ("Other.js", "o2\n"), ("Added.js", "x\n")]);
        apply_writes(&project, &as_sides(&local)).unwrap();
        store.save_base("S", &base).unwrap();

        // Merge the way the app does: write, move the base to Google, remember the merge
        let merge = |store: &Store| {
            let paths = base.keys().chain(local.keys()).chain(remote.keys()).cloned().collect();
            let outcome = merge_trees(&as_sides(&base), &local, &as_sides(&remote), &paths, LOCAL_REMOTE);
            apply_writes(&project, &outcome.writes).unwrap();
            store.save_base("S", &remote).unwrap();
            record_merge(store, "S", LOCAL_REMOTE.theirs, Some(base.clone()), &local, &outcome).unwrap();
            outcome
        };
        let outcome = merge(&store);
        assert_eq!(outcome.text_conflicts.keys().collect::<Vec<_>>(), ["Code.js"]);
        let sides = &outcome.text_conflicts["Code.js"];
        assert_eq!((sides.base.as_str(), sides.ours.as_str(), sides.theirs.as_str()), ("a\nb\nc\n", "a\nLOCAL\nc\n", "a\nGOOGLE\nc\n"));
        let now = read_tree(&project);
        let (_, unresolved) = active_merge(&store, &now).expect("merge in progress");
        assert_eq!(unresolved, ["Code.js"]);

        // Abort: every written file and the base go back
        assert_eq!(abort_merge(&project, &store).unwrap().unwrap(), ["Added.js", "Code.js", "Other.js"]);
        assert_eq!(read_tree(&project), local);
        assert_eq!(store.load_base().unwrap(), base);
        assert!(store.load_merge().is_none());
        assert!(abort_merge(&project, &store).unwrap().is_none());

        // Merge again, take Google's side: the merge is finished
        merge(&store);
        take_side(&project, &store, "Code.js", true).unwrap();
        assert_eq!(std::fs::read_to_string(project.join("Code.js")).unwrap(), "a\nGOOGLE\nc\n");
        assert!(active_merge(&store, &read_tree(&project)).is_none());
        assert!(store.load_merge().is_none(), "a resolved merge is forgotten");

        // A clean merge leaves no state behind
        let clean = merge_trees(&as_sides(&base), &base, &as_sides(&remote), &BTreeSet::new(), LOCAL_REMOTE);
        record_merge(&store, "S", "REMOTE", None, &base, &clean).unwrap();
        assert!(store.load_merge().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stash_pop_conflict_can_be_aborted() {
        let root = temp_dir("stashmerge");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = Store::in_root(&root.join("store"), &project.to_string_lossy());
        let base = tree(&[("Code.js", "a\nb\n")]);
        let local = tree(&[("Code.js", "a\nSTASHED\n")]);
        apply_writes(&project, &as_sides(&local)).unwrap();
        stash(&project, &store, &base, &local, "s").unwrap();
        let now = tree(&[("Code.js", "a\nPULLED\n")]);
        apply_writes(&project, &as_sides(&now)).unwrap();
        let (_, outcome) = stash_pop(&project, &store, &now).unwrap().unwrap();
        assert_eq!(outcome.conflicts.len(), 1);
        let state = store.load_merge().unwrap();
        assert_eq!(state.theirs_label, "STASH");
        abort_merge(&project, &store).unwrap().unwrap();
        assert_eq!(read_tree(&project), now);
        assert_eq!(store.stashes().len(), 1, "the stash survives an aborted pop");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn read_tree(dir: &Path) -> Tree {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap()))
            .collect()
    }

    #[test]
    fn discard_restores_but_keeps_added_files() {
        let root = temp_dir("discard");
        let base = tree(&[("Code.js", "a\n"), ("Gone.js", "g\n")]);
        let local = tree(&[("Code.js", "changed\n"), ("New.js", "n\n")]);
        apply_writes(&root, &as_sides(&local)).unwrap();
        let (restored, kept) = discard(&root, &base, &local).unwrap();
        assert_eq!(restored, ["Code.js", "Gone.js"]);
        assert_eq!(kept, ["New.js"]);
        assert_eq!(std::fs::read_to_string(root.join("Code.js")).unwrap(), "a\n");
        assert!(root.join("New.js").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_parsing_and_path_safety() {
        let out = "noise\n{\"filesToPush\":[\"Code.js\",\"lib\\\\util.js\",\"..\\\\evil.js\"],\"untrackedFiles\":[]}";
        assert_eq!(parse_status(out).unwrap(), ["Code.js", "lib/util.js"]);
        assert!(apply_writes(Path::new("."), &[("../x.js".to_string(), None)].into_iter().collect()).is_err());
    }
}
