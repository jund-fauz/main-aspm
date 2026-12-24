//! "Also delete folder on disk": moves a project folder to the Recycle Bin.

use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
};

/// Why `folder` must not be deleted, or `None` when it is safe to.
///
/// `keep` are folders that have to survive (other projects, the parent folder for new projects):
/// `folder` may be next to or inside them, but must not be or contain one.
pub fn blocked_reason(folder: &Path, keep: &[PathBuf]) -> Option<String> {
    if !folder.is_absolute() {
        return Some("The project path is not a full path.".into());
    }
    let Ok(meta) = std::fs::symlink_metadata(folder) else {
        return Some("The project folder does not exist on disk.".into());
    };
    if meta.file_type().is_symlink() {
        return Some("The project folder is a link to another folder.".into());
    }
    if !meta.is_dir() {
        return Some("The project path is not a folder.".into());
    }
    // Canonical paths, so letter case, "..", "/" and links can't hide an overlap
    let Ok(real) = folder.canonicalize() else {
        return Some("The project folder could not be read.".into());
    };
    if real.parent().is_none() {
        return Some("The project folder is a whole drive.".into());
    }
    let system = ["USERPROFILE", "SystemRoot", "ProgramFiles"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    keep.iter()
        .cloned()
        .chain(system)
        .find(|k| k.canonicalize().is_ok_and(|k| k.starts_with(&real)))
        .map(|k| format!("The folder is also used by, or contains: {}", k.display()))
}

/// Moves `folder` to the Recycle Bin. Windows asks first if it can only be deleted permanently.
pub fn move_to_recycle_bin(folder: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    // SHFileOperationW wants backslashes, no trailing separator, and a double NUL at the end of the list
    let plain: PathBuf = folder.components().collect();
    let from: Vec<u16> = plain.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        hwnd: null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT) as u16,
        ..Default::default()
    };
    // SAFETY: `op` and the list it points to outlive the call
    let code = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted != 0 {
        return Err("The deletion was cancelled.".into());
    }
    if code != 0 {
        return Err(format!("Windows could not move it to the Recycle Bin (error 0x{code:X}). A file may be in use."));
    }
    if folder.exists() {
        return Err("The folder is still there. A file may be in use.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("aspm-recycle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn blocks_unsafe_folders() {
        let root = temp("guard");
        let (a, inner) = (root.join("a"), root.join("a").join("inner"));
        let ab = root.join("ab");
        for dir in [&inner, &ab] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(root.join("file"), "x").unwrap();

        assert_eq!(blocked_reason(&a, &[]), None);
        // Siblings and parents of the folder survive its deletion
        assert_eq!(blocked_reason(&a, &[ab, root.clone()]), None);
        // Itself (another entry, other spelling) or something inside it doesn't
        assert!(blocked_reason(&a, &[root.join("A")]).is_some());
        assert!(blocked_reason(&a, &[inner]).is_some());
        assert!(blocked_reason(&root.join("missing"), &[]).is_some());
        assert!(blocked_reason(&root.join("file"), &[]).is_some());
        assert!(blocked_reason(Path::new("a"), &[]).is_some());
        assert!(blocked_reason(Path::new(""), &[]).is_some());
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(blocked_reason(&home, &[]).is_some());
        assert!(blocked_reason(home.ancestors().last().unwrap(), &[]).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moves_only_the_given_folder() {
        let root = temp("move");
        let target = root.join("a b'c");
        fs::create_dir_all(target.join("src")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        fs::write(target.join("src/Code.js"), "x").unwrap();
        // Forward and trailing slashes, as a hand-typed path may have
        let typed = format!("{}/", target.to_string_lossy().replace('\\', "/"));
        move_to_recycle_bin(Path::new(&typed)).unwrap();
        assert!(!target.exists());
        assert!(root.join("other").is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}
