//! TOML parsing and built-in/user merging (ADR-0013 §1–§2).

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use disk_core::snapshot::Snapshot;
use serde::Deserialize;

use crate::error::CatalogError;
use crate::matches::{Catalog, RuleMatch};
use crate::rule::{Action, Matcher, PathGlob, Risk, Rule, RuleKind};

/// Built-in rules; embedded so a shipped binary never reads them from disk
/// (ADR-0013 §1).
pub const BUILTIN: &str = include_str!("../rules/builtin.toml");

/// File name of the user catalog below the configuration directory
/// (ADR-0013 §1).
pub const USER_FILE_NAME: &str = "catalog.toml";

/// Location of the user catalog for a configuration directory.
///
/// The platform supplies the directory through `disk-core`'s configuration
/// port; this crate never queries the environment.
#[must_use]
pub fn user_path_in(config_dir: &Path) -> PathBuf {
    config_dir.join(USER_FILE_NAME)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    #[serde(default)]
    rule: Vec<toml::Spanned<RawRule>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    id: toml::Spanned<String>,
    description: String,
    risk: Risk,
    #[serde(default)]
    kind: RuleKind,
    name: Option<String>,
    path_glob: Option<String>,
    sibling: Option<String>,
    action: Action,
}

impl Catalog {
    /// Loads the built-in catalog.
    ///
    /// # Errors
    /// Returns a parse error if the embedded catalog is malformed. That is a
    /// programming error, not a user error; it is still reported instead of
    /// panicking.
    pub fn builtin() -> Result<Self, CatalogError> {
        Self::parse(BUILTIN, Path::new("<built-in catalog>"))
    }

    /// Loads the built-in catalog and merges the user catalog from
    /// `<config_dir>/catalog.toml` (CAT-002).
    ///
    /// A missing user file keeps the built-in rules. A user rule with the id
    /// of a built-in rule replaces it in place; other user rules are appended
    /// in file order.
    ///
    /// # Errors
    /// Returns an error if either file cannot be read or parsed.
    pub fn load(config_dir: &Path) -> Result<Self, CatalogError> {
        let mut catalog = Self::builtin()?;
        let path = user_path_in(config_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let user = Self::parse(&text, &path)?;
                catalog.merge(user);
                Ok(catalog)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(catalog),
            Err(error) => Err(CatalogError::read(path, error)),
        }
    }

    /// Parses one catalog document. `source` labels the document in errors.
    ///
    /// # Errors
    /// Returns a positioned error for invalid TOML, an unknown key, a wrong
    /// value type, a rule that names both or neither of `name` and
    /// `path_glob`, a duplicate id or an invalid id or glob.
    pub fn parse(text: &str, source: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let source = source.into();
        let raw: RawCatalog =
            toml::from_str(text).map_err(|error| CatalogError::toml(&source, text, error))?;
        let mut rules = Vec::with_capacity(raw.rule.len());
        let mut ids = HashSet::with_capacity(raw.rule.len());
        for spanned in raw.rule {
            let span = spanned.span();
            let raw = spanned.into_inner();
            let id_span = raw.id.span();
            let id = raw.id.into_inner();
            validate_id(&id).map_err(|message| {
                CatalogError::rule(&source, text, id_span.clone(), &id, Some("id"), message)
            })?;
            if !ids.insert(id.clone()) {
                return Err(CatalogError::rule(
                    &source,
                    text,
                    id_span,
                    &id,
                    Some("id"),
                    "duplicate rule id",
                ));
            }
            let matcher = match (raw.name, raw.path_glob) {
                (Some(name), None) => Matcher::new_name(name),
                (None, Some(pattern)) => {
                    Matcher::PathGlob(PathGlob::compile(&pattern).map_err(|error| {
                        CatalogError::rule(
                            &source,
                            text,
                            span.clone(),
                            &id,
                            Some("path_glob"),
                            error.to_string(),
                        )
                    })?)
                }
                _ => {
                    return Err(CatalogError::rule(
                        &source,
                        text,
                        span,
                        &id,
                        Some("name/path_glob"),
                        "exactly one of `name` and `path_glob` is required",
                    ));
                }
            };
            rules.push(Rule::new(
                id,
                raw.description,
                raw.risk,
                raw.kind,
                matcher,
                raw.sibling.map(OsString::from),
                raw.action,
            ));
        }
        Ok(Self::from_rules(rules))
    }

    /// Merges `user` into this catalog (ADR-0013 §1).
    ///
    /// A user rule with the id of an existing rule replaces it in place; a new
    /// id is appended in `user` order. Duplicate ids within one document are
    /// rejected by [`Self::parse`], so the result stays unambiguous.
    pub fn merge(&mut self, user: Self) {
        for rule in user.rules {
            if let Some(existing) = self
                .rules
                .iter_mut()
                .find(|existing| existing.id() == rule.id())
            {
                *existing = rule;
            } else {
                self.rules.push(rule);
            }
        }
    }

    /// The rules in matching order.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// All matches in preorder (ADR-0013 §3).
    ///
    /// A matched directory's subtree is skipped, so nested candidates inside
    /// it are never reported. The first rule in catalog order that matches a
    /// node wins.
    #[must_use]
    pub fn matches(&self, snapshot: &Snapshot) -> Vec<RuleMatch<'_>> {
        let mut matches = Vec::new();
        let mut skip_until = 0_usize;
        for (id, node) in snapshot.nodes() {
            let index = id.index();
            if index < skip_until {
                continue;
            }
            let Some(rule) = self.rules.iter().find(|rule| rule.matches(snapshot, id)) else {
                continue;
            };
            let Some(path) = snapshot.path(id) else {
                continue;
            };
            matches.push(RuleMatch {
                rule,
                node: id,
                path,
            });
            if node.kind() == disk_core::snapshot::NodeKind::Dir {
                let subtree_len = usize::try_from(node.subtree_len()).unwrap_or(0);
                skip_until = index.saturating_add(subtree_len);
            }
        }
        matches
    }

    pub(crate) const fn from_rules(rules: Vec<Rule>) -> Self {
        Self { rules }
    }
}

/// Kebab-case identity: lowercase ASCII letters and digits separated by single
/// hyphens (ADR-0013 §2).
fn validate_id(id: &str) -> Result<(), &'static str> {
    let mut previous_hyphen = true;
    let mut any = false;
    for character in id.chars() {
        match character {
            'a'..='z' | '0'..='9' => {
                any = true;
                previous_hyphen = false;
            }
            '-' if !previous_hyphen => previous_hyphen = true,
            _ => return Err("rule id must be kebab-case"),
        }
    }
    if !any || previous_hyphen {
        return Err("rule id must be kebab-case");
    }
    Ok(())
}
