//! Declarative catalog of known reclaimable locations (CAT-001, CAT-002).
//!
//! A catalog is a list of [`Rule`]s loaded from TOML
//! ([ADR-0013](../../docs/decisions/0013-catalog-rule-format.md)). Built-in
//! rules ship embedded in the binary; user rules come from
//! `<config_dir>/catalog.toml` and may replace a built-in rule with the same
//! id (CAT-002). Rules are matched against a [`Snapshot`] only, so matching
//! never touches the filesystem (CAT-001).
//!
//! # Matching
//!
//! [`Catalog::matches`] walks the snapshot once in preorder. The first rule in
//! catalog order that matches a node wins; when that node is a directory its
//! subtree is skipped, so a matched directory is never matched again through a
//! nested rule. A rule with `sibling` requires a file of that name among the
//! node's children in the same parent.
//!
//! `name` and `sibling` compare entry names byte-exactly, so non-UTF-8 names
//! behave like any other name. `path_glob` uses
//! [globset](https://docs.rs/globset) syntax on the path as a lossy UTF-8
//! string; a non-UTF-8 name is matched through its replacement characters. An
//! absolute glob is matched against the full path, a relative one against the
//! path below the scan root. A leading `~` is not expanded: the catalog sees
//! the snapshot as the scanner produced it.
//!
//! # Hand-off
//!
//! A [`Action::Handoff`] carries an argv array. The only substitution is an
//! argument exactly equal to [`PATH_PLACEHOLDER`], replaced by the matched
//! path; the crate never builds a shell command and never executes one
//! (PKG-002, CLEAN-033). The caller shows the exact argv and confirms it before
//! running, then reports stdout and stderr.

mod error;
mod matches;
mod parse;
mod rule;

pub use error::CatalogError;
pub use matches::{Catalog, RuleMatch};
pub use parse::{BUILTIN, USER_FILE_NAME, user_path_in};
pub use rule::{Action, Handoff, Matcher, PATH_PLACEHOLDER, PathGlob, Risk, Rule, RuleKind};
