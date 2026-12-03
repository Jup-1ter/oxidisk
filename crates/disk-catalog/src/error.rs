//! Catalog loading errors with file, position, rule and key context
//! (ADR-0013 §2).

use std::error::Error;
use std::fmt;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Why a catalog could not be read or parsed.
///
/// Parse errors carry the file, the one-based line and column, and — when the
/// error belongs to one rule — the rule id and, for schema errors, the key.
/// Serde messages already name an unknown key; [`Self`] extracts it so the
/// display form always does too.
#[derive(Debug)]
pub struct CatalogError {
    kind: Box<Kind>,
}

#[derive(Debug)]
enum Kind {
    Read {
        path: PathBuf,
        error: io::Error,
    },
    Parse {
        path: PathBuf,
        line: Option<usize>,
        column: Option<usize>,
        rule: Option<String>,
        key: Option<String>,
        message: String,
        error: Option<toml::de::Error>,
    },
}

impl CatalogError {
    pub(crate) fn read(path: PathBuf, error: io::Error) -> Self {
        Self {
            kind: Box::new(Kind::Read { path, error }),
        }
    }

    /// Wraps a TOML error with the file position and, when possible, the rule
    /// id of the containing table.
    pub(crate) fn toml(path: &Path, text: &str, error: toml::de::Error) -> Self {
        let span = error.span();
        let (line, column) = span.as_ref().map_or((None, None), |span| {
            let (line, column) = position(text, span.start);
            (Some(line), Some(column))
        });
        let rule = span.as_ref().and_then(|span| rule_at_span(text, span));
        let message = error.message().to_owned();
        let key = key_from_message(&message);
        Self {
            kind: Box::new(Kind::Parse {
                path: path.to_path_buf(),
                line,
                column,
                rule,
                key,
                message,
                error: Some(error),
            }),
        }
    }

    /// A schema error at `span`, with the rule id and the offending key.
    pub(crate) fn rule(
        path: &Path,
        text: &str,
        span: Range<usize>,
        rule: &str,
        key: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        let (line, column) = position(text, span.start);
        Self {
            kind: Box::new(Kind::Parse {
                path: path.to_path_buf(),
                line: Some(line),
                column: Some(column),
                rule: Some(rule.to_owned()),
                key: key.map(str::to_owned),
                message: message.into(),
                error: None,
            }),
        }
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind.as_ref() {
            Kind::Read { path, error } => {
                write!(
                    formatter,
                    "cannot read catalog `{}`: {error}",
                    path.display()
                )
            }
            Kind::Parse {
                path,
                line,
                column,
                rule,
                key,
                message,
                ..
            } => {
                write!(formatter, "invalid catalog `{}`", path.display())?;
                if let Some(line) = line {
                    write!(formatter, " at line {line}")?;
                    if let Some(column) = column {
                        write!(formatter, ", column {column}")?;
                    }
                }
                if let Some(rule) = rule {
                    write!(formatter, ": rule `{rule}`")?;
                }
                if let Some(key) = key {
                    write!(formatter, ", key `{key}`")?;
                }
                write!(formatter, ": {message}")
            }
        }
    }
}

impl Error for CatalogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self.kind.as_ref() {
            Kind::Read { error, .. } => Some(error),
            Kind::Parse { error, .. } => error.as_ref().map(|error| error as _),
        }
    }
}

/// One-based line and column of a byte offset.
fn position(text: &str, index: usize) -> (usize, usize) {
    let index = index.min(text.len());
    let before = &text[..index];
    let line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |offset| offset + 1);
    let column = text[line_start..index].chars().count() + 1;
    (line, column)
}

/// Best-effort id of the rule table containing a serde error span.
///
/// The lenient parse ignores types, unknown keys and extra fields, so it works
/// for both unknown-key and wrong-type errors. A syntax error fails it and
/// leaves the rule id unknown.
fn rule_at_span(text: &str, error: &Range<usize>) -> Option<String> {
    let document: SpannedRules = toml::from_str(text).ok()?;
    let mut nearest = None;
    for rule in &document.rule {
        let span = rule.span();
        if span.start <= error.start && error.end <= span.end {
            return rule.get_ref().id.clone();
        }
        if span.start <= error.start {
            nearest = Some(rule);
        }
    }
    nearest.and_then(|rule| rule.get_ref().id.clone())
}

/// Extracts a key from serde's field-oriented messages.
fn key_from_message(message: &str) -> Option<String> {
    for prefix in ["unknown field `", "missing field `", "duplicate field `"] {
        if let Some(rest) = message.strip_prefix(prefix) {
            return rest.split('`').next().map(str::to_owned);
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct SpannedRules {
    #[serde(default)]
    rule: Vec<toml::Spanned<SpannedRule>>,
}

#[derive(Debug, Deserialize)]
struct SpannedRule {
    id: Option<String>,
}

use serde::Deserialize;
