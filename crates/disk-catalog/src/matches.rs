//! Catalog container and match results (ADR-0013 §3).

use std::path::PathBuf;

use disk_core::snapshot::NodeId;

use crate::rule::Rule;

/// An ordered set of catalog rules (ADR-0013 §1).
///
/// The order is the matching order. Built-in rules come first; a user rule
/// with the same id replaces its built-in in place, and other user rules are
/// appended. [`Self::matches`] reports at most one rule per node, the first in
/// this order that matches.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub(crate) rules: Vec<Rule>,
}

/// One rule matched one snapshot node (ADR-0013 §3).
#[derive(Debug, Clone)]
pub struct RuleMatch<'a> {
    /// The matching rule.
    pub rule: &'a Rule,
    /// Node in the snapshot, with the rule's kind and matcher satisfied.
    pub node: NodeId,
    /// Full path of the node, with non-UTF-8 bytes preserved.
    pub path: PathBuf,
}
