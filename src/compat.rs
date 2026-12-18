//! Version handshake between the app, the WebStorm plugin and the ASPM Bridge Chrome extension.
//!
//! The three ship separately, so any of them can be older than the others. Each side says which
//! version it is when it connects, and each warns when the other side (or itself) must be updated
//! for a feature. See `notes/compatibility.md` for the checklist when adding a feature.

/// This app's version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What this app offers to IDE plugins, sent in the `state` payload as `features`. A plugin
/// disables a button whose feature isn't listed and asks the user to update the app.
/// Add the name here when adding a peer command a plugin should check for.
pub const APP_FEATURES: &[&str] = &[
    "pull",        // 2.7.0: "pull" command ("clone" kept as an alias)
    "diff",        // 2.7.0: diff, merge, stash, stash_pop, stash_drop, discard
    "sync_prompt", // 2.7.0: Pull/Push questions (local changes, newer remote code)
    "stop",        // 2.4.0
    "claspignore", // 2.1.0
    "compat",      // 2.8.0: this handshake
    "merge_tool",  // 2.9.0: diff payload "merge" (3 sides per conflict), abort_merge, use_local, use_remote
];

/// Oldest WebStorm plugin that offers every app feature (Pull, Diff, the 3-way merge tool...).
/// Plugins before 1.8.0 don't send their version at all, so a missing version counts as older.
pub const MIN_PLUGIN_VERSION: &str = "1.9.0";

/// Oldest Chrome extension that understands every message this app sends (run, refresh, stop).
pub const MIN_EXTENSION_VERSION: &str = "1.2.0";

/// Header a plugin sends its version in, next to `x-aspm-client`.
pub const CLIENT_VERSION_HEADER: &str = "x-aspm-client-version";

/// "1.10.2" -> [1, 10, 2]; anything after a non-digit in a part is ignored ("2.0-beta" -> [2, 0]).
fn parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
        .collect()
}

/// True when `version` is older than `min`. A missing or empty version counts as older.
pub fn is_older(version: Option<&str>, min: &str) -> bool {
    let Some(v) = version.filter(|v| !v.trim().is_empty()) else {
        return true;
    };
    let (mut a, mut b) = (parts(v), parts(min));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a < b
}

/// The update warning for a connected plugin, if it is too old.
pub fn plugin_warning(version: Option<&str>) -> Option<String> {
    is_older(version, MIN_PLUGIN_VERSION).then(|| {
        let have = version.map_or("older than 1.8.0".to_string(), |v| format!("v{v}"));
        format!(
            "The ASPM WebStorm plugin ({have}) is older than this app needs (v{MIN_PLUGIN_VERSION}). \
             Update it in WebStorm (Settings > Plugins) to use Pull, Diff, Merge, the merge tool and Stash there."
        )
    })
}

/// The update warning for a connected Chrome extension, if it is too old.
pub fn extension_warning(version: Option<&str>) -> Option<String> {
    is_older(version, MIN_EXTENSION_VERSION).then(|| {
        let have = version.map_or("unknown version".to_string(), |v| format!("v{v}"));
        format!(
            "The ASPM Bridge Chrome extension ({have}) is older than this app needs (v{MIN_EXTENSION_VERSION}). \
             Update it in chrome://extensions so Run and Stop work."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically() {
        assert!(is_older(Some("1.9.9"), "1.10.0"));
        assert!(!is_older(Some("1.10.0"), "1.9.9"));
        assert!(!is_older(Some("1.8.0"), "1.8.0"));
        assert!(!is_older(Some("1.8"), "1.8.0"));
        assert!(is_older(Some("1.7"), "1.7.1"));
        assert!(!is_older(Some("v2.0-beta"), "2.0.0"));
        assert!(is_older(None, "0.0.1"));
        assert!(is_older(Some(" "), "0.0.1"));
    }

    #[test]
    fn warnings_only_for_old_clients() {
        assert!(plugin_warning(Some(MIN_PLUGIN_VERSION)).is_none());
        assert!(plugin_warning(None).unwrap().contains("older than 1.8.0"));
        assert!(plugin_warning(Some("1.8.0")).unwrap().contains("v1.8.0"));
        assert!(extension_warning(Some("1.3.0")).is_none());
        assert!(extension_warning(Some("1.1.3")).is_some());
        assert!(!is_older(Some(APP_VERSION), "2.9.0"), "merge_tool needs app 2.9.0");
    }
}
