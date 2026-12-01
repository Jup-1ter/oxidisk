//! Names of a node relative to the scan root (ADR-0005 §8).

use std::ffi::{OsStr, OsString};

/// Names below the scan root; empty means the root itself.
///
/// The components are whole file names (no separators), stored as
/// `OsString`s because this type is part of the public API; inside the
/// snapshot the names live in a byte arena. Equality is component-wise and
/// byte-exact, so it is safe for `NodePath`-keyed maps and for hard-link
/// canonical-name decisions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodePath(Vec<OsString>);

impl NodePath {
    /// The root (no components).
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Builds a path from names below the root.
    #[must_use]
    pub fn from_components<I: IntoIterator<Item = OsString>>(components: I) -> Self {
        Self(components.into_iter().collect())
    }

    /// Components below the root, in order.
    pub fn components(&self) -> impl DoubleEndedIterator<Item = &OsStr> {
        self.0.iter().map(OsString::as_os_str)
    }

    /// Components as `OsString`s.
    #[must_use]
    pub fn as_os_strings(&self) -> &[OsString] {
        &self.0
    }

    /// Appends one component.
    pub fn push(&mut self, name: OsString) {
        self.0.push(name);
    }

    /// Number of components (0 for the root).
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether this path denotes the root.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_and_equality_are_byte_exact() {
        let path = NodePath::from_components([OsString::from("a"), OsString::from("ß ü")]);
        assert_eq!(path.len(), 2);
        assert!(!path.is_empty());
        assert_eq!(
            path.components().collect::<Vec<_>>(),
            [OsStr::new("a"), OsStr::new("ß ü")]
        );
        assert_eq!(path.as_os_strings().len(), 2);
        assert_eq!(
            path,
            NodePath::from_components(path.as_os_strings().to_vec())
        );
        assert!(NodePath::new().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_components_survive() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let name = OsString::from_vec(b"bad\xff\xfe".to_vec());
        let path = NodePath::from_components([name.clone()]);
        let first = path.components().next().unwrap();
        assert_eq!(first.as_bytes(), b"bad\xff\xfe");
        assert_eq!(path, NodePath::from_components([name]));
    }
}
