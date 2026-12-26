//! Version handshake between the app, the WebStorm and OpenIDEA plugins and the ASPM Bridge Chrome extension.
//!
//! The three ship separately, so any of them can be older than the others. Each side says which
//! version it is when it connects, and each warns when the other side (or itself) must be updated
//! for a feature. See `notes/compatibility.md` for the checklist when adding a feature.
//!
//! Every side has two versions. The private (build) version is bumped on every change and is what
//! the sides compare. The public version is the one the store shows: it only moves when a build is
//! uploaded, so it never skips numbers. Only store builds carry one, and a warning about a store
//! build names public versions, so the user sees a number the store actually offers.

/// This app's private (build) version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// This app's public version, set only in the Microsoft Store build (`packaging/package.ps1`
/// passes `PUBLIC_VERSION` in ASPM_PUBLIC_VERSION). None in local and test builds.
pub const APP_PUBLIC_VERSION: Option<&str> = option_env!("ASPM_PUBLIC_VERSION");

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
    "openidea",    // 2.13.0: the "openidea" client, its binary frames, long messages in parts
    "merge_tool",  // 2.9.0: diff payload "merge" (3 sides per conflict), abort_merge, use_local, use_remote
    "manifest_diff", // 2.14.0: push/sync prompts carry "manifest" (both appsscript.json texts), answer "use_remote"
    "version_diff", // 2.19.0: script_versions, compare_versions (two versions of any script, such as a library)
];

/// Oldest WebStorm plugin that offers every app feature (Pull, Diff, the 3-way merge tool...).
/// Plugins before 1.8.0 don't send their version at all, so a missing version counts as older.
pub const MIN_PLUGIN_VERSION: &str = "1.9.0";

/// The first JetBrains Marketplace release that contains `MIN_PLUGIN_VERSION` (named in warnings
/// to Marketplace users). None until such a release is planned.
pub const MIN_PLUGIN_PUBLIC_VERSION: Option<&str> = Some("1.6.0");

/// Oldest OpenIDEA plugin that works with this app. It has its own version line and no store.
pub const MIN_OPENIDEA_PLUGIN_VERSION: &str = "0.2.0";

/// The IDE a plugin runs in, from its `x-aspm-client` header.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Ide {
    #[default]
    WebStorm,
    OpenIdea,
}

impl Ide {
    pub fn from_header(value: &str) -> Option<Self> {
        match value {
            "webstorm" => Some(Self::WebStorm),
            "openidea" => Some(Self::OpenIdea),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::WebStorm => "WebStorm",
            Self::OpenIdea => "OpenIDEA",
        }
    }
}

/// Oldest Chrome extension that understands every message this app sends (run, refresh, stop).
pub const MIN_EXTENSION_VERSION: &str = "1.2.0";

/// The first Chrome Web Store release that contains `MIN_EXTENSION_VERSION`.
pub const MIN_EXTENSION_PUBLIC_VERSION: Option<&str> = Some("1.2.0");

/// Header a plugin sends its private version in, next to `x-aspm-client`.
pub const CLIENT_VERSION_HEADER: &str = "x-aspm-client-version";

/// Header a Marketplace build of the plugin sends its public version in.
pub const CLIENT_PUBLIC_VERSION_HEADER: &str = "x-aspm-client-public-version";

/// What a plugin or extension says about itself: its private version (None: too old to say) and,
/// for a store build, its public version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientVersion {
    pub build: Option<String>,
    pub public: Option<String>,
}

impl ClientVersion {
    pub fn new(build: Option<&str>, public: Option<&str>) -> Self {
        let clean = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        Self { build: clean(build), public: clean(public) }
    }

    /// True when older than `min` (always by private version; a missing one counts as older).
    pub fn is_older(&self, min: &str) -> bool {
        is_older(self.build.as_deref(), min)
    }

    /// (installed, minimum) as the user should read them. A store build is named by public
    /// versions; a local build by private ones. A store build whose public minimum isn't known yet
    /// is told to get the latest release.
    fn describe(&self, min: &str, min_public: Option<&str>, unknown: &str) -> (String, String) {
        match &self.public {
            Some(public) => (
                format!("v{public}"),
                min_public.map_or("the latest release".to_string(), |m| format!("v{m}")),
            ),
            None => (
                self.build.as_ref().map_or(unknown.to_string(), |b| format!("v{b}")),
                // An old client that can't say what it is most likely came from the store
                match (&self.build, min_public) {
                    (None, Some(m)) => format!("v{m}"),
                    _ => format!("v{min}"),
                },
            ),
        }
    }
}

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
pub fn plugin_warning(ide: Ide, version: &ClientVersion) -> Option<String> {
    if ide == Ide::OpenIdea {
        return version.is_older(MIN_OPENIDEA_PLUGIN_VERSION).then(|| {
            let (have, min) = version.describe(MIN_OPENIDEA_PLUGIN_VERSION, None, "an older version");
            format!(
                "The ASPM OpenIDEA plugin ({have}) is older than this app needs ({min}). \
                 Install a newer build of it in OpenIDEA (Settings > Plugins)."
            )
        });
    }
    version.is_older(MIN_PLUGIN_VERSION).then(|| {
        let (have, min) = version.describe(MIN_PLUGIN_VERSION, MIN_PLUGIN_PUBLIC_VERSION, "an older version");
        format!(
            "The ASPM WebStorm plugin ({have}) is older than this app needs ({min}). \
             Update it in WebStorm (Settings > Plugins) to use Pull, Diff, Merge, the merge tool and Stash there."
        )
    })
}

/// The update warning for a connected Chrome extension, if it is too old.
pub fn extension_warning(version: &ClientVersion) -> Option<String> {
    version.is_older(MIN_EXTENSION_VERSION).then(|| {
        let (have, min) = version.describe(MIN_EXTENSION_VERSION, MIN_EXTENSION_PUBLIC_VERSION, "unknown version");
        format!(
            "The ASPM Bridge Chrome extension ({have}) is older than this app needs ({min}). \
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

    fn v(build: Option<&str>, public: Option<&str>) -> ClientVersion {
        ClientVersion::new(build, public)
    }

    #[test]
    fn warnings_only_for_old_clients() {
        assert!(plugin_warning(&v(Some(MIN_PLUGIN_VERSION), None)).is_none());
        assert!(plugin_warning(&v(None, None)).unwrap().contains("(an older version)"));
        assert!(plugin_warning(&v(Some("1.8.0"), None)).unwrap().contains("v1.8.0"));
        assert!(extension_warning(&v(Some("1.3.0"), None)).is_none());
        assert!(extension_warning(&v(Some("1.1.3"), None)).is_some());
        assert!(!is_older(Some(APP_VERSION), "2.9.0"), "merge_tool needs app 2.9.0");
    }

    #[test]
    fn openidea_has_its_own_minimum() {
        assert!(super::plugin_warning(Ide::OpenIdea, &v(Some(MIN_OPENIDEA_PLUGIN_VERSION), None)).is_none());
        let old = super::plugin_warning(Ide::OpenIdea, &v(Some("0.1.0"), None)).unwrap();
        assert!(old.contains("OpenIDEA plugin (v0.1.0)") && !old.contains("WebStorm"), "{old}");
        assert_eq!(Ide::from_header("vscode"), None);
    }

    fn plugin_warning(version: &ClientVersion) -> Option<String> {
        super::plugin_warning(Ide::WebStorm, version)
    }

    #[test]
    fn store_builds_are_told_public_versions() {
        // Compared by private version, named by public version
        let old = plugin_warning(&v(Some("1.8.1"), Some("1.4.0"))).unwrap();
        assert!(old.contains("(v1.4.0)") && old.contains("(v1.6.0)"), "{old}");
        assert!(plugin_warning(&v(Some(MIN_PLUGIN_VERSION), Some("1.6.0"))).is_none());
        // Local builds keep private versions
        let local = plugin_warning(&v(Some("1.8.1"), None)).unwrap();
        assert!(local.contains("(v1.8.1)") && local.contains(&format!("(v{MIN_PLUGIN_VERSION})")), "{local}");
        // Clients too old to report a version: most likely from the store
        assert!(plugin_warning(&v(None, None)).unwrap().contains("(v1.6.0)"));
        let ext = extension_warning(&v(Some("1.1.3"), Some("1.1.3"))).unwrap();
        assert!(ext.contains("(v1.1.3)") && ext.contains("(v1.2.0)"), "{ext}");
        // No public minimum known yet
        let (_, min) = v(Some("1.1.0"), Some("1.0.0")).describe("1.2.0", None, "unknown");
        assert_eq!(min, "the latest release");
        // Blank strings are no version
        assert_eq!(ClientVersion::new(Some(" "), Some("")), ClientVersion::default());
    }
}
