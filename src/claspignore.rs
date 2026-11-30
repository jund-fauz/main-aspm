//! Reading and writing a project's `.claspignore`.

use std::io::{self, ErrorKind};
use std::path::Path;

pub const FILE_NAME: &str = ".claspignore";

/// What clasp 3.x applies when a project has no `.claspignore`; a file replaces all of these.
pub const DEFAULT_RULES: [&str; 8] = [
    "**/**",
    "!**/appsscript.json",
    "!**/*.gs",
    "!**/*.js",
    "!**/*.ts",
    "!**/*.html",
    ".git/**",
    "node_modules/**",
];

/// One rule per line, trimmed, blanks dropped. Order and repeats stay: later rules override
/// earlier ones.
pub fn clean_rules<I, S>(raw: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut rules = Vec::new();
    for item in raw {
        let lines = item.as_ref().split(['\r', '\n']);
        rules.extend(lines.map(str::trim).filter(|l| !l.is_empty()).map(String::from));
    }
    rules
}

/// The file's rules in order, or `None` when the project has no `.claspignore`.
pub fn read(root: &Path) -> io::Result<Option<Vec<String>>> {
    match std::fs::read_to_string(root.join(FILE_NAME)) {
        Ok(text) => Ok(Some(clean_rules([text.trim_start_matches('\u{feff}')]))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes the rules in order, keeping the file's line endings. An empty list removes the file so
/// clasp falls back to its defaults (an empty file would ignore nothing at all).
pub fn write(root: &Path, rules: &[String]) -> io::Result<()> {
    let file = root.join(FILE_NAME);
    if rules.is_empty() {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let crlf = std::fs::read(&file).is_ok_and(|b| b.windows(2).any(|w| w == b"\r\n"));
    let eol = if crlf { "\r\n" } else { "\n" };
    std::fs::write(file, rules.join(eol) + eol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aspm-ignore-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn clean_rules_keeps_order_repeats_and_comments() {
        let rules = clean_rules(["\r\n# note\r **/**  \n\n!a.js", "**/**", "   "]);
        assert_eq!(rules, vec!["# note", "**/**", "!a.js", "**/**"]);
    }

    #[test]
    fn read_write_round_trip_and_removal() {
        let root = temp_root("roundtrip");
        assert_eq!(read(&root).unwrap(), None);
        write(&root, &[]).unwrap(); // removing a missing file is fine

        let rules = vec!["**/.ua/**".to_string(), "!keep.js".to_string()];
        write(&root, &rules).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(FILE_NAME)).unwrap(), "**/.ua/**\n!keep.js\n");
        assert_eq!(read(&root).unwrap(), Some(rules));

        write(&root, &[]).unwrap();
        assert!(!root.join(FILE_NAME).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn write_keeps_crlf_and_read_strips_bom() {
        let root = temp_root("crlf");
        std::fs::write(root.join(FILE_NAME), "\u{feff}a\r\nb").unwrap();
        assert_eq!(read(&root).unwrap(), Some(vec!["a".to_string(), "b".to_string()]));
        write(&root, &["c".to_string(), "d".to_string()]).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(FILE_NAME)).unwrap(), "c\r\nd\r\n");
        std::fs::remove_dir_all(root).unwrap();
    }
}
