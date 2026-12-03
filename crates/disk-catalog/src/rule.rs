//! Rule schema and per-node matching (ADR-0013 §2–§3).

use std::ffi::{OsStr, OsString};
use std::path::Path;

use disk_core::snapshot::{NodeId, NodeKind, Snapshot};
use serde::Deserialize;

/// Argument that is replaced by the matched path in a hand-off command.
///
/// The substitution is whole-argument only: an argument that merely contains
/// the placeholder is passed unchanged (ADR-0013 §4).
pub const PATH_PLACEHOLDER: &str = "{path}";

/// How dangerous reclaiming a match is (ADR-0013 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Risk {
    /// The content is produced again on demand, for example a build output.
    Regenerable,
    /// The content is a cache; losing it costs only a rebuild or download.
    Cache,
    /// The content is user data; the UI must warn before acting on it.
    UserData,
}

/// Kind of entry a rule matches (ADR-0013 §2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleKind {
    /// A directory (the default).
    #[default]
    Dir,
    /// A regular file.
    File,
    /// Any entry kind, including symlinks and special files.
    Any,
}

impl RuleKind {
    /// Whether an entry of `kind` is within this rule's kind.
    #[must_use]
    pub const fn accepts(self, kind: NodeKind) -> bool {
        match self {
            Self::Dir => matches!(kind, NodeKind::Dir),
            Self::File => matches!(kind, NodeKind::File),
            Self::Any => true,
        }
    }
}

/// What a rule matches (ADR-0013 §2): exactly one of an entry name and a path
/// glob.
#[derive(Debug, Clone)]
pub enum Matcher {
    /// An exact entry name, compared byte-exactly.
    Name(OsString),
    /// A glob over the full path or the path below the scan root.
    PathGlob(PathGlob),
}

impl Matcher {
    /// The exact entry name, if this is a name matcher.
    #[must_use]
    pub fn name(&self) -> Option<&OsStr> {
        match self {
            Self::Name(name) => Some(name),
            Self::PathGlob(_) => None,
        }
    }

    /// The path glob, if this is a glob matcher.
    #[must_use]
    pub const fn path_glob(&self) -> Option<&PathGlob> {
        match self {
            Self::Name(_) => None,
            Self::PathGlob(glob) => Some(glob),
        }
    }

    pub(crate) fn new_name(name: String) -> Self {
        Self::Name(OsString::from(name))
    }

    fn is_match(&self, snapshot: &Snapshot, id: NodeId) -> bool {
        match self {
            Self::Name(name) => snapshot.name(id) == Some(name.as_os_str()),
            Self::PathGlob(glob) => glob.is_match(snapshot, id),
        }
    }
}

/// A compiled glob over a path (ADR-0013 §2–§3).
///
/// A pattern that looks absolute (`/nix/store`) is matched against the full
/// path; every other pattern is matched against the path below the scan root.
/// Relative paths are joined with `/`, independent of the host separator. The
/// path is converted to a lossy UTF-8 string before matching, so a non-UTF-8
/// name is matched through its replacement characters.
#[derive(Debug, Clone)]
pub struct PathGlob {
    pattern: String,
    absolute: bool,
    matcher: globset::GlobMatcher,
}

impl PathGlob {
    /// Compiles a glob; the caller reports the error with the rule's position.
    pub(crate) fn compile(pattern: &str) -> Result<Self, globset::Error> {
        let glob = globset::Glob::new(pattern)?;
        Ok(Self {
            pattern: pattern.to_owned(),
            absolute: Path::new(pattern).is_absolute(),
            matcher: glob.compile_matcher(),
        })
    }

    /// The original pattern.
    #[must_use]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// Whether the pattern is matched against the full path rather than the
    /// path below the scan root.
    #[must_use]
    pub const fn is_absolute(&self) -> bool {
        self.absolute
    }

    fn is_match(&self, snapshot: &Snapshot, id: NodeId) -> bool {
        if self.absolute {
            return snapshot
                .path(id)
                .is_some_and(|path| self.matcher.is_match(path.to_string_lossy().as_ref()));
        }
        let Some(path) = snapshot.node_path(id) else {
            return false;
        };
        let mut text = String::new();
        for (index, component) in path.as_os_strings().iter().enumerate() {
            if index > 0 {
                text.push('/');
            }
            text.push_str(&component.to_string_lossy());
        }
        self.matcher.is_match(text.as_str())
    }
}

/// An external action offered for a match (ADR-0013 §2, PKG-002).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Offer the match for marking in the Review screen.
    Mark,
    /// Offer a package manager's own command as a confirmed hand-off.
    Handoff(Handoff),
}

/// A package manager command offered through confirmation (ADR-0013 §4,
/// PKG-002).
///
/// The command is an argv array and is never interpreted by a shell. The only
/// substitution is a whole argument equal to [`PATH_PLACEHOLDER`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    /// Package manager that owns the region, named in the UI.
    owner: String,
    /// argv array with an optional [`PATH_PLACEHOLDER`] argument.
    command: Vec<String>,
}

impl Handoff {
    /// Package manager that owns the region.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The configured argv array.
    #[must_use]
    pub fn command(&self) -> &[String] {
        &self.command
    }

    /// The argv to run for `path`, with whole-argument placeholder
    /// substitution (ADR-0013 §4).
    ///
    /// Arguments that contain the placeholder without being exactly equal to
    /// it are passed through unchanged.
    #[must_use]
    pub fn argv(&self, path: &Path) -> Vec<OsString> {
        self.command
            .iter()
            .map(|argument| {
                if argument == PATH_PLACEHOLDER {
                    path.as_os_str().to_os_string()
                } else {
                    OsString::from(argument)
                }
            })
            .collect()
    }
}

/// One catalog rule (ADR-0013 §2).
#[derive(Debug, Clone)]
pub struct Rule {
    id: String,
    description: String,
    risk: Risk,
    kind: RuleKind,
    matcher: Matcher,
    sibling: Option<OsString>,
    action: Action,
}

impl Rule {
    pub(crate) const fn new(
        id: String,
        description: String,
        risk: Risk,
        kind: RuleKind,
        matcher: Matcher,
        sibling: Option<OsString>,
        action: Action,
    ) -> Self {
        Self {
            id,
            description,
            risk,
            kind,
            matcher,
            sibling,
            action,
        }
    }

    /// Unique kebab-case identity (ADR-0013 §2).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Human-readable description shown in the catalog panel.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Regenerability or risk of the match.
    #[must_use]
    pub const fn risk(&self) -> Risk {
        self.risk
    }

    /// Kind of entry the rule matches.
    #[must_use]
    pub const fn kind(&self) -> RuleKind {
        self.kind
    }

    /// Exact name or path glob.
    #[must_use]
    pub const fn matcher(&self) -> &Matcher {
        &self.matcher
    }

    /// Optional sibling marker file in the same parent.
    #[must_use]
    pub fn sibling(&self) -> Option<&OsStr> {
        self.sibling.as_deref()
    }

    /// Action offered for a match.
    #[must_use]
    pub const fn action(&self) -> &Action {
        &self.action
    }

    /// Whether this rule matches `id` in `snapshot` (ADR-0013 §3).
    ///
    /// No filesystem access; the sibling marker is looked up among the
    /// snapshot's children.
    #[must_use]
    pub fn matches(&self, snapshot: &Snapshot, id: NodeId) -> bool {
        let Some(node) = snapshot.node(id) else {
            return false;
        };
        if !self.kind.accepts(node.kind()) || !self.matcher.is_match(snapshot, id) {
            return false;
        }
        let Some(sibling) = &self.sibling else {
            return true;
        };
        let Some(parent) = snapshot.parent(id) else {
            return false;
        };
        snapshot.children(parent).any(|child| {
            snapshot.name(child) == Some(sibling.as_os_str())
                && snapshot
                    .node(child)
                    .is_some_and(|node| node.kind() == NodeKind::File)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: PKG-002
    #[test]
    fn path_placeholder_is_substituted_only_as_a_whole_argument() {
        let handoff = Handoff {
            owner: "Nix".to_owned(),
            command: vec![
                "nix-collect-garbage".to_owned(),
                PATH_PLACEHOLDER.to_owned(),
                "prefix{path}".to_owned(),
                "{path}suffix".to_owned(),
                "{PATH}".to_owned(),
            ],
        };
        let argv = handoff.argv(Path::new("/nix/store"));
        assert_eq!(
            argv,
            [
                OsString::from("nix-collect-garbage"),
                OsString::from("/nix/store"),
                OsString::from("prefix{path}"),
                OsString::from("{path}suffix"),
                OsString::from("{PATH}"),
            ]
        );
    }
}
