//! Exclusion patterns (spec SCAN-015).
//!
//! Patterns use a minimal glob syntax and are matched against the raw encoded
//! bytes of names (`OsStr::as_encoded_bytes`), so non-UTF-8 names are matched
//! without lossy conversion:
//!
//! - `*` matches any run of bytes (possibly empty) that contains no `/`;
//! - `?` matches exactly one byte other than `/`. It is byte-based: a
//!   non-ASCII UTF-8 character needs one `?` per encoded byte;
//! - every other byte matches itself. There is no escape syntax.
//!
//! Two kinds of patterns exist:
//!
//! - *name patterns* are matched against the file name of every entry;
//! - *path patterns* are matched against the whole path of the entry relative
//!   to the scan root, components joined with `/` (for example
//!   `target/debug` or `*/node_modules`). They are anchored at the root.

use std::ffi::OsStr;

/// One compiled glob token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Literal(u8),
    AnyByte,
    Star,
}

/// A compiled glob pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Glob(Vec<Token>);

impl Glob {
    fn compile(pattern: &[u8]) -> Self {
        let mut tokens: Vec<Token> = Vec::with_capacity(pattern.len());
        for &b in pattern {
            let token = match b {
                b'*' => Token::Star,
                b'?' => Token::AnyByte,
                other => Token::Literal(other),
            };
            // Collapse runs of `*`.
            if token == Token::Star && tokens.last() == Some(&Token::Star) {
                continue;
            }
            tokens.push(token);
        }
        Self(tokens)
    }

    /// Linear-time (in practice) matcher with single-star backtracking.
    fn matches(&self, text: &[u8]) -> bool {
        let pat = &self.0;
        let (mut p, mut t) = (0_usize, 0_usize);
        // Position of the last `*` in the pattern and the text index it
        // currently covers up to.
        let mut star: Option<(usize, usize)> = None;
        while t < text.len() {
            match pat.get(p) {
                Some(Token::Star) => {
                    star = Some((p, t));
                    p += 1;
                    continue;
                }
                Some(Token::AnyByte) if text[t] != b'/' => {
                    p += 1;
                    t += 1;
                    continue;
                }
                Some(Token::Literal(c)) if *c == text[t] => {
                    p += 1;
                    t += 1;
                    continue;
                }
                _ => {}
            }
            // Mismatch: let the last star swallow one more byte, if allowed.
            match star {
                Some((sp, st)) if text[st] != b'/' => {
                    star = Some((sp, st + 1));
                    p = sp + 1;
                    t = st + 1;
                }
                _ => return false,
            }
        }
        pat[p..].iter().all(|tok| *tok == Token::Star)
    }
}

/// A set of exclusion patterns. An entry is excluded when any pattern matches.
///
/// Excluded entries are not descended into and do not count towards any
/// total; they are recorded with the `EXCLUDED` node flag so a UI can show
/// them. See the [module documentation](self) for the pattern syntax.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exclusions {
    names: Vec<Glob>,
    paths: Vec<Glob>,
}

impl Exclusions {
    /// An empty set (nothing is excluded).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a pattern matched against the name of every entry.
    pub fn add_name_pattern(&mut self, pattern: impl AsRef<OsStr>) -> &mut Self {
        self.names
            .push(Glob::compile(pattern.as_ref().as_encoded_bytes()));
        self
    }

    /// Adds a pattern matched against the path relative to the scan root,
    /// components separated by `/`.
    pub fn add_path_pattern(&mut self, pattern: impl AsRef<OsStr>) -> &mut Self {
        self.paths
            .push(Glob::compile(pattern.as_ref().as_encoded_bytes()));
        self
    }

    /// Whether the set contains no pattern at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.names.is_empty() && self.paths.is_empty()
    }

    /// Whether any path pattern exists (the scanner builds relative paths only then).
    pub(crate) const fn has_path_patterns(&self) -> bool {
        !self.paths.is_empty()
    }

    /// Tests an entry. `relative_path` is only consulted when path patterns
    /// exist and must then be the `/`-joined path relative to the scan root.
    #[must_use]
    pub(crate) fn is_excluded(&self, name: &OsStr, relative_path: &[u8]) -> bool {
        let name = name.as_encoded_bytes();
        self.names.iter().any(|g| g.matches(name))
            || self.paths.iter().any(|g| g.matches(relative_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, text: &str) -> bool {
        Glob::compile(pattern.as_bytes()).matches(text.as_bytes())
    }

    // covers: SCAN-015
    #[test]
    fn glob_basics() {
        assert!(m("*.o", "main.o"));
        assert!(m("*.o", ".o"));
        assert!(!m("*.o", "main.c"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "ac"));
        assert!(!m("a?c", "abbc"));
        assert!(m("*", ""));
        assert!(m("", ""));
        assert!(!m("", "x"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(m("a*b*c", "abc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("**x", "yyx"));
        assert!(m("*a*a*a", "banana"));
        assert!(!m("*a*a*a*b", "banana"));
    }

    // covers: SCAN-015
    #[test]
    fn star_and_question_do_not_cross_separators() {
        assert!(m("*/node_modules", "pkg/node_modules"));
        assert!(!m("*/node_modules", "a/pkg/node_modules"));
        assert!(!m("a*c", "a/c"));
        assert!(!m("a?c", "a/c"));
        assert!(m("a/*/c", "a/b/c"));
        assert!(!m("a/*/c", "a/b/b/c"));
    }

    // covers: SCAN-015
    #[cfg(unix)]
    #[test]
    fn matches_raw_bytes_of_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(&[b'a', 0xff, b'.', b'o']);
        let mut ex = Exclusions::new();
        ex.add_name_pattern("a?.o");
        assert!(ex.is_excluded(name, b""));
        let mut ex = Exclusions::new();
        ex.add_name_pattern(OsStr::from_bytes(&[b'*', 0xff, b'*']));
        assert!(ex.is_excluded(name, b""));
    }

    // covers: SCAN-015
    #[test]
    fn name_and_path_patterns() {
        let mut ex = Exclusions::new();
        ex.add_name_pattern("*.tmp")
            .add_path_pattern("target/debug");
        assert!(ex.is_excluded(OsStr::new("x.tmp"), b"a/x.tmp"));
        assert!(ex.is_excluded(OsStr::new("debug"), b"target/debug"));
        assert!(!ex.is_excluded(OsStr::new("debug"), b"other/target/debug"));
        assert!(!ex.is_excluded(OsStr::new("debug"), b"debug"));
        assert!(ex.has_path_patterns());
    }
}
