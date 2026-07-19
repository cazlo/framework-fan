//! Configuration parsing and semantic validation (design §15).
//!
//! Parsing and semantic validation are two separate stages with two separate
//! structured error types, mirroring the module boundary design.md §8
//! describes for `config`:
//!
//! - [`parse`] turns configuration text into a [`Document`]: a generic,
//!   typed tree of tables and scalar values. It reports only [`SyntaxError`]
//!   -- lexical and structural problems with the text itself -- with the
//!   1-based source line the problem was found on. It performs no schema
//!   checks at all; `parse` succeeds on any document built entirely from
//!   this module's supported TOML subset, whether or not its keys or shape
//!   mean anything to this program.
//! - [`validate`] walks an already-parsed [`Document`] against this
//!   program's schema and a platform [`ProfilePolicy`], and reports every
//!   violated [`SemanticViolation`] together as a [`SemanticViolations`]
//!   rather than stopping at the first one, mirroring
//!   [`crate::profile::ProfileRejection`]'s collect-everything shape.
//!
//! # Supported TOML subset
//!
//! This module implements a compact local parser for exactly the subset the
//! current configuration schema needs, rather than adding an external TOML
//! dependency. See `docs/impl-log/README.md`'s dependency decision table for
//! the recorded rationale. Supported:
//!
//! - `#` line comments (to end of line, outside strings) and blank lines.
//! - Bare `key = value` assignments, one per line. Bare keys are non-empty
//!   ASCII letters, digits, `_`, and `-`.
//! - `[table.sub.tables]` headers with dotted paths of bare keys (optional
//!   whitespace around each `.`). Implicit intermediate tables are created
//!   as needed; explicitly redeclaring the same table path, or using a path
//!   already used as a plain key, is a syntax error.
//! - Signed decimal integers (`i64` range) and simple decimal floats
//!   (`-?digits.digits`, no exponents, no `inf`/`nan`).
//! - Double-quoted strings with `\"`, `\\`, `\n`, `\t`, and `\r` escapes.
//!
//! Everything else -- booleans, arrays, inline tables, array-of-tables
//! (`[[...]]`), multi-line/literal strings, quoted keys, numeric
//! underscores/exponents -- is outside the subset and is rejected as a
//! [`SyntaxError`] rather than silently accepted or skipped. None of the
//! schema this slice implements needs them; if a later phase does, the
//! dependency decision should be revisited rather than growing this parser
//! ad hoc.
//!
//! # Recognized keys, unknown-key policy, and `[policy]`/`stop_behavior`
//!
//! Semantic validation recognizes exactly these top-level keys: `version`,
//! `baseline_profile`, `stop_behavior`, `profiles`, and `policy`. Any other
//! top-level key is an unknown-key [`SemanticViolation`]. Within
//! `[profiles.NAME]`, only a nested `apu` table is recognized (the initial
//! direct-APU-only restriction, design §15); any other key is reported as
//! [`SemanticViolation::UnsupportedProfileSensor`]. Within
//! `[profiles.NAME.apu]`, only `fan_off_c` and `fan_max_c` are recognized;
//! any other key is an unknown-key violation.
//!
//! `stop_behavior` and the `[policy]` table (design §15, Phase 4 Slice 4.1)
//! are **optional at whole-item granularity**: a configuration omitting
//! either keeps validating exactly as it did before this slice, and
//! [`Configuration::stop_behavior`]/[`Configuration::policy`] simply return
//! `None`. When present, both are fully validated: `stop_behavior` must be
//! the single supported string `"baseline"`
//! ([`SemanticViolation::UnsupportedStopBehavior`] otherwise), and every one
//! of `[policy]`'s nine fields (`sample_interval_ms`, `enter_cpu_percent`,
//! `enter_apu_rise_c_per_second`, `minimum_boost_seconds`,
//! `exit_cpu_percent`, `exit_apu_below_c`, `exit_valid_samples`,
//! `recovery_valid_samples`, and `boost_profile`) is required and
//! independently validated -- there is no compiled-in fallback for design
//! §15's candidate default numbers. Cross-field checks additionally require
//! `exit_cpu_percent` strictly below `enter_cpu_percent`, and
//! `exit_apu_below_c` strictly below the resolved `boost_profile`'s
//! `fan_max_c`. `boost_profile` (a design §15 amendment this slice adds; see
//! `docs/design.md` §15 and
//! `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.1 completion evidence)
//! names the profile applied while boosting, resolved against `profiles`
//! exactly like `baseline_profile`, and is subject to the same
//! [`Profile::is_at_least_as_aggressive_as`] baseline invariant every
//! non-baseline profile already satisfies. `recovery_valid_samples` (a
//! design §15 amendment made during Phase 4 Slice 4.5's implementation, see
//! `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.5 completion evidence)
//! is the number of consecutive fully valid samples the reducer requires
//! before `Degraded` recovers to `Responsive`; it is deliberately a
//! separate field from `exit_valid_samples` (`Boost`'s low-load dwell
//! count) rather than reusing it, since the two numbers govern unrelated
//! transitions and conflating them would make either untunable
//! independently of the other.
//!
//! # Reuse of the profile domain
//!
//! Semantic validation does not duplicate the ordering, bounds, or
//! aggressiveness logic [`crate::profile`] and [`crate::platform`] already
//! implement. Each `[profiles.NAME.apu]` table's `fan_off_c`/`fan_max_c`
//! becomes a [`crate::profile::Profile`] through [`Profile::new`] itself
//! (reusing its `fan_off < fan_max` ordering check verbatim), platform
//! bounds are checked by calling
//! [`Profile::validate_against_policy`] itself (reusing its sensor and
//! bounds checks verbatim), and the baseline-aggressiveness invariant is
//! checked with [`Profile::is_at_least_as_aggressive_as`] verbatim. Static
//! configuration validation has no live EC reading, so it cannot supply the
//! real live host-warning threshold `validate_against_policy` also checks;
//! it supplies `Celsius::new(i32::MAX)` as a permissive sentinel so that
//! component of the shared check is always satisfied at this layer by
//! construction. The true `fan_max < live host_warning` invariant is
//! Slice 2.3's live thermal safety validator's responsibility.
//!
//! # Profile-name uniqueness
//!
//! This TOML subset only allows a profile to be defined by declaring its
//! `[profiles.NAME.apu]` table header; the parser's duplicate-table
//! detection (a [`SyntaxError`]) therefore already makes two profiles
//! sharing one name structurally unreachable before semantic validation
//! ever runs. No separate semantic uniqueness check exists because none is
//! needed; this is exercised directly by a test asserting the exact
//! [`SyntaxErrorKind::DuplicateTable`] produced by two `[profiles.x.apu]`
//! headers.

use std::error::Error;
use std::fmt::{self, Write as _};
use std::io::{self, Write};
use std::time::Duration;

use crate::cpu::{CpuUtilization, CpuUtilizationError};
use crate::platform::ProfilePolicy;
use crate::profile::{AggressivenessOrder, Profile, ProfileError, ProfileRejection};
use crate::status::ExitCode;
use crate::thermal::{Celsius, TemperatureError};

/// The only schema version this program currently understands.
pub const SUPPORTED_SCHEMA_VERSION: i64 = 1;

/// A 1-based source line within configuration text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// 1-based line number.
    pub line: usize,
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}", self.line)
    }
}

/// A parsed scalar value in the supported TOML subset.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A signed decimal integer.
    Integer(i64),
    /// A simple decimal float (no exponents).
    Float(f64),
    /// A double-quoted string with escapes already resolved.
    String(String),
}

/// The stable machine-readable kind of a [`Value`] or [`Node`], used in
/// "expected X, found Y" diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// [`Value::Integer`].
    Integer,
    /// [`Value::Float`].
    Float,
    /// [`Value::String`].
    String,
    /// [`Node::Table`].
    Table,
}

impl fmt::Display for ValueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Integer => "integer",
            Self::Float => "float",
            Self::String => "string",
            Self::Table => "table",
        })
    }
}

impl Value {
    #[must_use]
    const fn kind(&self) -> ValueKind {
        match self {
            Self::Integer(_) => ValueKind::Integer,
            Self::Float(_) => ValueKind::Float,
            Self::String(_) => ValueKind::String,
        }
    }
}

/// One entry in a [`Table`]: either a scalar [`Value`] or a nested [`Table`].
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// A scalar value assigned with `key = value`.
    Value(Value),
    /// A table, declared by a `[header]` (or an implicit ancestor of one).
    Table(Table),
}

impl Node {
    #[must_use]
    const fn kind(&self) -> ValueKind {
        match self {
            Self::Value(value) => value.kind(),
            Self::Table(_) => ValueKind::Table,
        }
    }

    /// Returns this node as a table, or `None` if it is a scalar value.
    #[must_use]
    pub const fn as_table(&self) -> Option<&Table> {
        match self {
            Self::Table(table) => Some(table),
            Self::Value(_) => None,
        }
    }
}

/// A parsed table: an ordered, duplicate-free sequence of key/[`Node`]
/// entries.
///
/// Entries preserve source (insertion) order so semantic diagnostics and
/// presentation stay deterministic without a separate sort step.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    entries: Vec<(String, Node)>,
    explicit: bool,
}

impl Table {
    /// Returns the node for `key`, if present.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries
            .iter()
            .find(|(entry_key, _)| entry_key == key)
            .map(|(_, node)| node)
    }

    /// Returns the sub-table for `key`, if present and if it is a table.
    #[must_use]
    pub fn get_table(&self, key: &str) -> Option<&Self> {
        self.get(key).and_then(Node::as_table)
    }

    /// Returns every entry in source order.
    #[must_use]
    pub fn entries(&self) -> &[(String, Node)] {
        &self.entries
    }
}

/// A fully parsed configuration document: syntax-valid, schema-agnostic.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    root: Table,
}

impl Document {
    /// Returns the document's top-level table.
    #[must_use]
    pub const fn root(&self) -> &Table {
        &self.root
    }
}

/// A lexical or structural problem with configuration text.
///
/// Distinct from [`SemanticViolations`]: a document can be syntactically
/// perfect TOML-subset text and still fail every semantic check, or contain
/// a single stray character and never reach semantic validation at all.
#[derive(Debug, Clone, PartialEq)]
pub struct SyntaxError {
    /// The line the problem was found on.
    pub location: Location,
    /// The exact problem.
    pub kind: SyntaxErrorKind,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.location, self.kind)
    }
}

impl Error for SyntaxError {}

/// The exact kind of lexical or structural problem found.
#[derive(Debug, Clone, PartialEq)]
pub enum SyntaxErrorKind {
    /// A value began with a character outside the supported subset (for
    /// example a bare word, which would be a TOML boolean/date/bare literal
    /// this parser does not support).
    UnexpectedCharacter(char),
    /// A double-quoted string was never closed before the line ended.
    UnterminatedString,
    /// A backslash was followed by a character outside the supported escape
    /// set.
    InvalidEscape(char),
    /// Text that looked like it should be a number did not fit this
    /// parser's strict integer/float grammar (including `i64` overflow).
    InvalidNumber(String),
    /// A key/value line had no `=`.
    ExpectedEquals,
    /// A key or table-header segment was empty.
    ExpectedKey,
    /// A key or table-header segment contained characters outside the
    /// supported bare-key set.
    InvalidKey(String),
    /// A key/value line had nothing after `=`.
    ExpectedValue,
    /// A `[` line never reached a closing `]`.
    UnclosedTableHeader,
    /// A `[[...]]` array-of-tables header was used; this subset does not
    /// support arrays of tables.
    ArrayOfTablesNotSupported,
    /// The same key was assigned twice within one table.
    DuplicateKey(String),
    /// The same table path was declared with its own `[header]` twice.
    DuplicateTable(String),
    /// A table header path reused a name already assigned as a plain key.
    TableConflictsWithKey(String),
    /// A value was followed by more text on the same line.
    TrailingContent(String),
}

impl fmt::Display for SyntaxErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedCharacter(character) => {
                write!(formatter, "unexpected character `{character}`")
            }
            Self::UnterminatedString => formatter.write_str("unterminated string"),
            Self::InvalidEscape(character) => {
                write!(formatter, "invalid escape `\\{character}`")
            }
            Self::InvalidNumber(text) => write!(formatter, "invalid number `{text}`"),
            Self::ExpectedEquals => formatter.write_str("expected `=` after key"),
            Self::ExpectedKey => formatter.write_str("expected a key"),
            Self::InvalidKey(text) => write!(formatter, "invalid key `{text}`"),
            Self::ExpectedValue => formatter.write_str("expected a value after `=`"),
            Self::UnclosedTableHeader => {
                formatter.write_str("table header must end with `]` on the same line")
            }
            Self::ArrayOfTablesNotSupported => {
                formatter.write_str("array-of-tables headers (`[[...]]`) are not supported")
            }
            Self::DuplicateKey(key) => write!(formatter, "duplicate key `{key}`"),
            Self::DuplicateTable(path) => write!(formatter, "duplicate table `[{path}]`"),
            Self::TableConflictsWithKey(key) => {
                write!(
                    formatter,
                    "table path `{key}` conflicts with an existing key"
                )
            }
            Self::TrailingContent(text) => {
                write!(
                    formatter,
                    "unexpected trailing content `{text}` after value"
                )
            }
        }
    }
}

/// Parses configuration text into a syntax-valid [`Document`].
///
/// This performs no schema validation; see [`validate`].
///
/// # Errors
///
/// Returns the first [`SyntaxError`] encountered, in line order.
pub fn parse(source: &str) -> Result<Document, SyntaxError> {
    let mut document = Document::default();
    let mut current_path: Vec<String> = Vec::new();

    for (index, raw_line) in source.lines().enumerate() {
        parse_line(&mut document, &mut current_path, raw_line, index + 1)?;
    }

    Ok(document)
}

fn is_bare_key_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_' || character == '-'
}

fn parse_key(text: &str) -> Result<String, SyntaxErrorKind> {
    if text.is_empty() {
        return Err(SyntaxErrorKind::ExpectedKey);
    }
    if !text.chars().all(is_bare_key_char) {
        return Err(SyntaxErrorKind::InvalidKey(text.to_owned()));
    }
    Ok(text.to_owned())
}

/// Finds the byte index of the first unescaped, unquoted occurrence of
/// `target` in `text`.
fn find_unquoted(text: &str, target: char) -> Option<usize> {
    let mut in_string = false;
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else if character == '"' {
            in_string = true;
        } else if character == target {
            return Some(index);
        }
    }
    None
}

fn strip_comment(raw_line: &str) -> &str {
    find_unquoted(raw_line, '#').map_or(raw_line, |index| &raw_line[..index])
}

fn parse_number(text: &str) -> Result<Value, SyntaxErrorKind> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned.is_empty() {
        return Err(SyntaxErrorKind::InvalidNumber(text.to_owned()));
    }

    if let Some(dot_index) = unsigned.find('.') {
        let (integer_part, fractional_with_dot) = unsigned.split_at(dot_index);
        let fractional_part = &fractional_with_dot[1..];
        let is_valid = !integer_part.is_empty()
            && !fractional_part.is_empty()
            && integer_part.bytes().all(|byte| byte.is_ascii_digit())
            && fractional_part.bytes().all(|byte| byte.is_ascii_digit());
        if !is_valid {
            return Err(SyntaxErrorKind::InvalidNumber(text.to_owned()));
        }
        text.parse::<f64>()
            .map(Value::Float)
            .map_err(|_| SyntaxErrorKind::InvalidNumber(text.to_owned()))
    } else {
        if !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(SyntaxErrorKind::InvalidNumber(text.to_owned()));
        }
        text.parse::<i64>()
            .map(Value::Integer)
            .map_err(|_| SyntaxErrorKind::InvalidNumber(text.to_owned()))
    }
}

fn parse_string(text: &str) -> Result<Value, SyntaxErrorKind> {
    debug_assert!(text.starts_with('"'));
    let mut characters = text[1..].chars();
    let mut result = String::new();

    loop {
        match characters.next() {
            None => return Err(SyntaxErrorKind::UnterminatedString),
            Some('"') => {
                let remainder = characters.as_str().trim();
                if remainder.is_empty() {
                    return Ok(Value::String(result));
                }
                return Err(SyntaxErrorKind::TrailingContent(remainder.to_owned()));
            }
            Some('\\') => match characters.next() {
                None => return Err(SyntaxErrorKind::UnterminatedString),
                Some('"') => result.push('"'),
                Some('\\') => result.push('\\'),
                Some('n') => result.push('\n'),
                Some('t') => result.push('\t'),
                Some('r') => result.push('\r'),
                Some(other) => return Err(SyntaxErrorKind::InvalidEscape(other)),
            },
            Some(character) => result.push(character),
        }
    }
}

fn parse_value(text: &str) -> Result<Value, SyntaxErrorKind> {
    match text.chars().next() {
        None => Err(SyntaxErrorKind::ExpectedValue),
        Some('"') => parse_string(text),
        Some(character) if character.is_ascii_digit() || character == '-' || character == '+' => {
            parse_number(text)
        }
        Some(character) => Err(SyntaxErrorKind::UnexpectedCharacter(character)),
    }
}

/// Walks `path` under `table`, creating missing intermediate tables as
/// (implicit) [`Table`]s, and returns the table the full path resolves to.
///
/// This is the single shared tree-walker both [`declare_table`] (for a
/// `[header]`'s parent segments) and [`insert_entry`] (for a `key = value`
/// line's enclosing table) use, so a path segment that collides with an
/// already-assigned plain key is reported identically -- and exercised by
/// tests -- from either caller.
///
/// # Errors
///
/// Returns [`SyntaxErrorKind::TableConflictsWithKey`] if a path segment
/// already names a [`Node::Value`] rather than a table.
fn walk_or_create_table<'a>(
    table: &'a mut Table,
    path: &[String],
    location: Location,
) -> Result<&'a mut Table, SyntaxError> {
    let Some((segment, rest)) = path.split_first() else {
        return Ok(table);
    };
    let position = table
        .entries
        .iter()
        .position(|(key, _)| key == segment)
        .unwrap_or_else(|| {
            table
                .entries
                .push((segment.clone(), Node::Table(Table::default())));
            table.entries.len() - 1
        });
    match &mut table.entries[position].1 {
        Node::Table(sub_table) => walk_or_create_table(sub_table, rest, location),
        Node::Value(_) => Err(SyntaxError {
            location,
            kind: SyntaxErrorKind::TableConflictsWithKey(segment.clone()),
        }),
    }
}

fn declare_table(
    root: &mut Table,
    path: &[String],
    full_path: &str,
    location: Location,
) -> Result<(), SyntaxError> {
    let (last, parent_path) = path.split_last().expect("path is never empty");
    let parent = walk_or_create_table(root, parent_path, location)?;

    match parent.entries.iter_mut().find(|(key, _)| key == last) {
        Some((_, Node::Table(sub_table))) => {
            if sub_table.explicit {
                return Err(SyntaxError {
                    location,
                    kind: SyntaxErrorKind::DuplicateTable(full_path.to_owned()),
                });
            }
            sub_table.explicit = true;
        }
        Some((_, Node::Value(_))) => {
            return Err(SyntaxError {
                location,
                kind: SyntaxErrorKind::TableConflictsWithKey(last.clone()),
            });
        }
        None => parent.entries.push((
            last.clone(),
            Node::Table(Table {
                entries: Vec::new(),
                explicit: true,
            }),
        )),
    }
    Ok(())
}

fn insert_entry(
    document: &mut Document,
    path: &[String],
    key: String,
    value: Value,
    location: Location,
) -> Result<(), SyntaxError> {
    let table = walk_or_create_table(&mut document.root, path, location)?;
    if table.entries.iter().any(|(entry_key, _)| entry_key == &key) {
        return Err(SyntaxError {
            location,
            kind: SyntaxErrorKind::DuplicateKey(key),
        });
    }
    table.entries.push((key, Node::Value(value)));
    Ok(())
}

fn parse_line(
    document: &mut Document,
    current_path: &mut Vec<String>,
    raw_line: &str,
    line_number: usize,
) -> Result<(), SyntaxError> {
    let line = strip_comment(raw_line);
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let location = Location { line: line_number };

    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        if after_bracket.starts_with('[') {
            return Err(SyntaxError {
                location,
                kind: SyntaxErrorKind::ArrayOfTablesNotSupported,
            });
        }
        let Some(header) = after_bracket.strip_suffix(']') else {
            return Err(SyntaxError {
                location,
                kind: SyntaxErrorKind::UnclosedTableHeader,
            });
        };
        let mut path = Vec::new();
        for segment in header.split('.') {
            let key = parse_key(segment.trim()).map_err(|kind| SyntaxError { location, kind })?;
            path.push(key);
        }
        let full_path = path.join(".");
        declare_table(&mut document.root, &path, &full_path, location)?;
        *current_path = path;
        return Ok(());
    }

    let Some(equals_index) = find_unquoted(trimmed, '=') else {
        return Err(SyntaxError {
            location,
            kind: SyntaxErrorKind::ExpectedEquals,
        });
    };
    let key_text = trimmed[..equals_index].trim();
    let value_text = trimmed[equals_index + 1..].trim();
    let key = parse_key(key_text).map_err(|kind| SyntaxError { location, kind })?;
    let value = parse_value(value_text).map_err(|kind| SyntaxError { location, kind })?;
    insert_entry(document, current_path, key, value, location)
}

/// One violated schema, structural, or platform-policy rule found during
/// semantic validation.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticViolation {
    /// A required key was absent.
    MissingKey {
        /// Path of the table containing the missing key (empty for
        /// top-level).
        path: Vec<String>,
        /// The missing key.
        key: String,
    },
    /// A key outside the recognized schema was present.
    UnknownKey {
        /// Path of the table containing the unknown key (empty for
        /// top-level).
        path: Vec<String>,
        /// The unrecognized key.
        key: String,
    },
    /// A recognized key held a value of the wrong kind.
    WrongType {
        /// Path of the table containing the key (empty for top-level).
        path: Vec<String>,
        /// The key with the wrong value kind.
        key: String,
        /// The kind this schema requires.
        expected: ValueKind,
        /// The kind actually found.
        found: ValueKind,
    },
    /// `version` was a supported type but not a supported value.
    UnsupportedSchemaVersion {
        /// The unsupported version found.
        found: i64,
        /// The only version this program currently supports.
        supported: i64,
    },
    /// A profile declared a sub-table other than the supported `apu`
    /// sensor (the initial direct-APU-only restriction).
    UnsupportedProfileSensor {
        /// The profile name.
        profile: String,
        /// The unsupported sensor key.
        sensor: String,
    },
    /// An endpoint's integer literal does not fit the platform's integer
    /// temperature representation.
    IntegerOverflow {
        /// The profile name.
        profile: String,
        /// The endpoint field name (`fan_off_c` or `fan_max_c`).
        field: &'static str,
        /// The out-of-range value as parsed.
        value: i64,
    },
    /// An endpoint's value could not become a valid [`Celsius`] temperature.
    InvalidCelsius {
        /// The profile name.
        profile: String,
        /// The endpoint field name (`fan_off_c` or `fan_max_c`).
        field: &'static str,
        /// The exact conversion failure.
        error: TemperatureError,
    },
    /// A profile's endpoints violated [`Profile::new`]'s ordering
    /// invariant.
    EndpointsNotOrdered {
        /// The profile name.
        profile: String,
        /// The exact ordering failure.
        error: ProfileError,
    },
    /// A profile violated platform policy bounds.
    PolicyRejection {
        /// The profile name.
        profile: String,
        /// The exact platform-policy rejection.
        rejection: ProfileRejection,
    },
    /// `profiles` was present but declared no profiles at all.
    NoProfilesDefined,
    /// `baseline_profile` did not name a declared profile.
    UnknownBaselineProfile {
        /// The unresolved baseline name.
        name: String,
    },
    /// A profile was less aggressive than, or incomparable to, the
    /// configured baseline.
    LessAggressiveThanBaseline {
        /// The profile name.
        profile: String,
        /// The exact aggressiveness comparison against the baseline.
        order: AggressivenessOrder,
    },
    /// `stop_behavior` was a supported type but not a supported value.
    ///
    /// `"baseline"` is the only value this release supports (design §15).
    UnsupportedStopBehavior {
        /// The unsupported value found.
        found: String,
    },
    /// `policy.boost_profile` did not name a declared profile.
    UnknownBoostProfile {
        /// The unresolved boost-profile name.
        name: String,
    },
    /// A `[policy]` integer field was not strictly positive.
    PolicyNonPositiveValue {
        /// The policy field name.
        field: &'static str,
        /// The non-positive value found.
        value: i64,
    },
    /// A `[policy]` integer field did not fit the narrower integer range it
    /// requires (`u32` for `exit_valid_samples`/`recovery_valid_samples`,
    /// `i32` for `exit_apu_below_c`'s [`Celsius`] representation).
    PolicyIntegerOverflow {
        /// The policy field name.
        field: &'static str,
        /// The out-of-range value as parsed.
        value: i64,
    },
    /// A `[policy]` duration field (`sample_interval_ms` or
    /// `minimum_boost_seconds`) is positive and correctly typed but cannot
    /// be represented in the sampler's `u64` nanosecond arithmetic (see
    /// [`crate::sampler::elapsed_interval`]'s identical overflow check).
    PolicyDurationOverflow {
        /// The policy field name.
        field: &'static str,
    },
    /// `policy.exit_apu_below_c` could not become a valid [`Celsius`].
    PolicyInvalidCelsius {
        /// The policy field name.
        field: &'static str,
        /// The exact conversion failure.
        error: TemperatureError,
    },
    /// `policy.enter_cpu_percent` or `policy.exit_cpu_percent` was invalid.
    PolicyInvalidPercent {
        /// The policy field name.
        field: &'static str,
        /// The exact conversion failure.
        error: CpuUtilizationError,
    },
    /// `policy.enter_apu_rise_c_per_second` was not finite.
    ///
    /// This module's TOML-subset parser has no `nan`/`inf` literal spelling
    /// (module doc), but a sufficiently large plain decimal literal is
    /// syntactically valid and overflows `f64::from_str` to infinity, so
    /// this check is reachable even though the value's *spelling* was never
    /// `"inf"`.
    PolicyRiseThresholdNotFinite {
        /// The non-finite value found.
        value: f64,
    },
    /// `policy.enter_apu_rise_c_per_second` was finite but not strictly
    /// positive (zero or negative).
    PolicyRiseThresholdNotPositive {
        /// The non-positive value found.
        value: f64,
    },
    /// `policy.enter_apu_rise_c_per_second` was finite and strictly
    /// positive, but `value * 1000` is not an exact whole number of
    /// millidegrees per second (e.g. `0.0001` -> `0.1`), or overflows `i64`.
    /// The reducer (Phase 4 Slice 4.3) compares this threshold against
    /// [`crate::sampler::ApuTemperatureRise`]'s raw
    /// millidegree/nanosecond fields with exact integer widening
    /// arithmetic, never a float-rounded comparison, so the configured
    /// threshold itself must already be an exact integer number of
    /// millidegrees per second.
    PolicyRiseThresholdNotWholeMillidegrees {
        /// The value found, whose `* 1000` was not an exact integer.
        value: f64,
    },
    /// `policy.exit_cpu_percent` was not strictly below
    /// `policy.enter_cpu_percent`.
    PolicyExitCpuPercentNotBelowEnter {
        /// The configured exit threshold.
        exit: CpuUtilization,
        /// The configured enter threshold.
        enter: CpuUtilization,
    },
    /// `policy.exit_apu_below_c` was not strictly below the resolved
    /// `policy.boost_profile`'s `fan_max_c`.
    PolicyExitApuBelowNotBelowBoostFanMax {
        /// The configured exit ceiling.
        exit_apu_below_c: Celsius,
        /// The boost profile's `fan_max_c`.
        boost_fan_max: Celsius,
    },
}

fn joined_path(path: &[String], key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{}.{key}", path.join("."))
    }
}

impl fmt::Display for SemanticViolation {
    #[expect(
        clippy::too_many_lines,
        reason = "one focused match arm per violation kind is clearer than splitting the impl"
    )]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey { path, key } => {
                write!(
                    formatter,
                    "missing required key `{}`",
                    joined_path(path, key)
                )
            }
            Self::UnknownKey { path, key } => {
                write!(formatter, "unknown key `{}`", joined_path(path, key))
            }
            Self::WrongType {
                path,
                key,
                expected,
                found,
            } => write!(
                formatter,
                "key `{}` must be a {expected}, found a {found}",
                joined_path(path, key)
            ),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                formatter,
                "unsupported schema version {found} (supported: {supported})"
            ),
            Self::UnsupportedProfileSensor { profile, sensor } => write!(
                formatter,
                "profile `{profile}` targets unsupported sensor `{sensor}` \
                 (only `apu` is supported)"
            ),
            Self::IntegerOverflow {
                profile,
                field,
                value,
            } => write!(
                formatter,
                "profile `{profile}` field `{field}` value {value} does not fit \
                 the platform's integer temperature range"
            ),
            Self::InvalidCelsius {
                profile,
                field,
                error,
            } => write!(
                formatter,
                "profile `{profile}` field `{field}` is invalid: {error}"
            ),
            Self::EndpointsNotOrdered { profile, error } => {
                write!(formatter, "profile `{profile}` is invalid: {error}")
            }
            Self::PolicyRejection { profile, rejection } => write!(
                formatter,
                "profile `{profile}` violates platform policy: {rejection}"
            ),
            Self::NoProfilesDefined => formatter.write_str("no profiles are defined"),
            Self::UnknownBaselineProfile { name } => write!(
                formatter,
                "baseline_profile `{name}` does not name a defined profile"
            ),
            Self::LessAggressiveThanBaseline { profile, order } => write!(
                formatter,
                "profile `{profile}` is not at least as aggressive as the baseline ({order:?})"
            ),
            Self::UnsupportedStopBehavior { found } => write!(
                formatter,
                "unsupported stop_behavior `{found}` (supported: `baseline`)"
            ),
            Self::UnknownBoostProfile { name } => write!(
                formatter,
                "policy.boost_profile `{name}` does not name a defined profile"
            ),
            Self::PolicyNonPositiveValue { field, value } => write!(
                formatter,
                "policy field `{field}` value {value} must be strictly positive"
            ),
            Self::PolicyIntegerOverflow { field, value } => write!(
                formatter,
                "policy field `{field}` value {value} does not fit its required range"
            ),
            Self::PolicyDurationOverflow { field } => write!(
                formatter,
                "policy field `{field}` cannot be represented in the sampler's nanosecond \
                 arithmetic"
            ),
            Self::PolicyInvalidCelsius { field, error } => {
                write!(formatter, "policy field `{field}` is invalid: {error}")
            }
            Self::PolicyInvalidPercent { field, error } => {
                write!(formatter, "policy field `{field}` is invalid: {error}")
            }
            Self::PolicyRiseThresholdNotFinite { value } => write!(
                formatter,
                "policy.enter_apu_rise_c_per_second {value} must be finite"
            ),
            Self::PolicyRiseThresholdNotPositive { value } => write!(
                formatter,
                "policy.enter_apu_rise_c_per_second {value} must be strictly positive"
            ),
            Self::PolicyRiseThresholdNotWholeMillidegrees { value } => write!(
                formatter,
                "policy.enter_apu_rise_c_per_second {value} must convert to a whole number of \
                 millidegrees per second (value * 1000 must be an exact integer)"
            ),
            Self::PolicyExitCpuPercentNotBelowEnter { exit, enter } => write!(
                formatter,
                "policy.exit_cpu_percent {exit} must be strictly below policy.enter_cpu_percent {enter}"
            ),
            Self::PolicyExitApuBelowNotBelowBoostFanMax {
                exit_apu_below_c,
                boost_fan_max,
            } => write!(
                formatter,
                "policy.exit_apu_below_c {exit_apu_below_c} must be strictly below the boost \
                 profile's fan_max {boost_fan_max}"
            ),
        }
    }
}

impl Error for SemanticViolation {}

/// The complete, stable set of reasons a document failed semantic
/// validation, in evaluation order.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticViolations {
    violations: Vec<SemanticViolation>,
}

impl SemanticViolations {
    /// Returns every violated reason in evaluation order.
    #[must_use]
    pub fn violations(&self) -> &[SemanticViolation] {
        &self.violations
    }
}

impl fmt::Display for SemanticViolations {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid configuration: ")?;
        for (position, violation) in self.violations.iter().enumerate() {
            if position != 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{violation}")?;
        }
        Ok(())
    }
}

impl Error for SemanticViolations {}

/// The only value `stop_behavior` currently supports (design §15): propose
/// or apply the baseline profile when the daemon stops.
///
/// A closed enum, rather than accepting any string, keeps the door open for
/// a later supported value without ever having silently accepted it first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopBehavior {
    /// Return to `baseline_profile` on stop.
    Baseline,
}

impl StopBehavior {
    /// Returns the exact TOML string value this variant round-trips from.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
        }
    }
}

impl fmt::Display for StopBehavior {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A fully validated `[policy]` table (design §15), consumed by the pure
/// policy reducer and runtime once implemented (Phase 4 slices 4.2+).
///
/// Within a present `[policy]` table every field is required: there is no
/// compiled-in fallback for any of design §15's candidate default numbers.
/// Those numbers are documented starting hypotheses for observe-mode
/// tuning (design §14), not silent defaults this type would ever fill in.
///
/// `enter_apu_rise_c_per_second` is kept as the finite, strictly positive
/// degrees-Celsius-per-second value design §15 documents (and is still what
/// [`crate::trace::ConfigurationDigest`] folds in, unchanged since Slice
/// 4.1); `enter_apu_rise_millidegrees_per_second` is its exact derived
/// integer form (Phase 4 Slice 4.3), validated at parse time to convert
/// exactly (`value * 1000`, no rounding) so the reducer can compare it
/// against [`crate::sampler::ApuTemperatureRise`]'s raw
/// millidegree/nanosecond fields with the same integer widening arithmetic
/// that type's own `is_at_least_millidegrees_per_second` uses, never a
/// float-rounded comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyConfig {
    sample_interval: Duration,
    enter_cpu_percent: CpuUtilization,
    enter_apu_rise_c_per_second: f64,
    enter_apu_rise_millidegrees_per_second: i64,
    minimum_boost: Duration,
    exit_cpu_percent: CpuUtilization,
    exit_apu_below_c: Celsius,
    exit_valid_samples: u32,
    recovery_valid_samples: u32,
    boost_profile: String,
    baseline_profile: String,
}

impl PolicyConfig {
    /// Returns the configured sampling interval.
    #[must_use]
    pub const fn sample_interval(&self) -> Duration {
        self.sample_interval
    }

    /// Returns the configured CPU-utilization boost-entry threshold.
    #[must_use]
    pub const fn enter_cpu_percent(&self) -> CpuUtilization {
        self.enter_cpu_percent
    }

    /// Returns the configured APU-rise boost-entry threshold in degrees
    /// Celsius per second.
    #[must_use]
    pub const fn enter_apu_rise_c_per_second(&self) -> f64 {
        self.enter_apu_rise_c_per_second
    }

    /// Returns the exact millidegree-Celsius-per-second derivation of
    /// `enter_apu_rise_c_per_second` (`value * 1000`), validated exact at
    /// parse time (Phase 4 Slice 4.3) so the reducer never has to re-derive
    /// or float-round it.
    #[must_use]
    pub const fn enter_apu_rise_millidegrees_per_second(&self) -> i64 {
        self.enter_apu_rise_millidegrees_per_second
    }

    /// Returns the configured minimum boost duration.
    #[must_use]
    pub const fn minimum_boost(&self) -> Duration {
        self.minimum_boost
    }

    /// Returns the configured CPU-utilization boost-exit threshold.
    #[must_use]
    pub const fn exit_cpu_percent(&self) -> CpuUtilization {
        self.exit_cpu_percent
    }

    /// Returns the configured maximum APU temperature to exit boost.
    #[must_use]
    pub const fn exit_apu_below_c(&self) -> Celsius {
        self.exit_apu_below_c
    }

    /// Returns the configured number of consecutive low-load samples
    /// required to exit boost.
    #[must_use]
    pub const fn exit_valid_samples(&self) -> u32 {
        self.exit_valid_samples
    }

    /// Returns the configured number of consecutive fully valid samples
    /// required for `Degraded` to recover to `Responsive` (Phase 4 Slice
    /// 4.5). Deliberately a distinct field from [`Self::exit_valid_samples`]
    /// (see this type's own doc comment).
    #[must_use]
    pub const fn recovery_valid_samples(&self) -> u32 {
        self.recovery_valid_samples
    }

    /// Returns the name of the profile applied while boosting.
    #[must_use]
    pub fn boost_profile_name(&self) -> &str {
        &self.boost_profile
    }

    /// Returns the name of the profile the reducer applies while
    /// `Responsive` (Phase 4 Slice 4.3) -- the same name as the top-level
    /// `baseline_profile`, resolved once at validation time so the reducer
    /// never has to re-resolve it through [`Configuration`].
    #[must_use]
    pub fn baseline_profile_name(&self) -> &str {
        &self.baseline_profile
    }
}

/// A fully validated configuration: every profile is a live
/// [`crate::profile::Profile`] and the baseline is proven to exist.
#[derive(Debug, Clone, PartialEq)]
pub struct Configuration {
    version: u32,
    baseline_profile: String,
    profiles: Vec<(String, Profile)>,
    stop_behavior: Option<StopBehavior>,
    policy: Option<PolicyConfig>,
}

impl Configuration {
    /// Returns the configuration's schema version.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// Returns the configured baseline profile's name.
    #[must_use]
    pub fn baseline_profile_name(&self) -> &str {
        &self.baseline_profile
    }

    /// Returns every profile in source order, including the baseline.
    #[must_use]
    pub fn profiles(&self) -> &[(String, Profile)] {
        &self.profiles
    }

    /// Returns the configured baseline profile.
    ///
    /// # Panics
    ///
    /// Never panics: [`validate`] never returns a [`Configuration`] whose
    /// `baseline_profile` does not name one of its `profiles`.
    #[must_use]
    pub fn baseline_profile(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|(name, _)| name == &self.baseline_profile)
            .map(|(_, profile)| profile)
            .expect("validate() never returns an unresolved baseline")
    }

    /// Returns the configured stop behavior, or `None` if `stop_behavior`
    /// was absent (Slice 4.1's adjudicated whole-item-optional design).
    #[must_use]
    pub const fn stop_behavior(&self) -> Option<StopBehavior> {
        self.stop_behavior
    }

    /// Returns the validated `[policy]` table, or `None` if it was absent
    /// (Slice 4.1's adjudicated whole-item-optional design).
    #[must_use]
    pub const fn policy(&self) -> Option<&PolicyConfig> {
        self.policy.as_ref()
    }
}

const TOP_LEVEL_KEYS: [&str; 5] = [
    "version",
    "baseline_profile",
    "stop_behavior",
    "profiles",
    "policy",
];
const APU_KEYS: [&str; 2] = ["fan_off_c", "fan_max_c"];
const POLICY_KEYS: [&str; 9] = [
    "sample_interval_ms",
    "enter_cpu_percent",
    "enter_apu_rise_c_per_second",
    "minimum_boost_seconds",
    "exit_cpu_percent",
    "exit_apu_below_c",
    "exit_valid_samples",
    "recovery_valid_samples",
    "boost_profile",
];

/// Sentinel host-warning threshold used to reuse
/// [`Profile::validate_against_policy`] wholesale during static
/// configuration validation, where no live telemetry-derived host-warning
/// threshold exists. It is permissive by construction: `i32::MAX` is far
/// above every realistic `fan_max`, so the shared check's
/// `fan_max < host_warning` component is always satisfied here, and only
/// its sensor and bounds components have any effect at this layer.
const SENTINEL_HOST_WARNING: Celsius = match Celsius::new(i32::MAX) {
    Ok(value) => value,
    Err(_) => panic!("i32::MAX is always a valid Celsius sentinel"),
};

/// Validates a parsed [`Document`] against this program's schema and
/// `policy`.
///
/// # Errors
///
/// Returns every violated [`SemanticViolation`], in a stable evaluation
/// order, rather than stopping at the first one.
///
/// # Panics
///
/// Never panics: the final [`Configuration`] is only constructed once every
/// violation-producing check above it (including the `version` and
/// `baseline_profile` presence/type checks) has already found nothing to
/// report.
pub fn validate(
    document: &Document,
    policy: &ProfilePolicy,
) -> Result<Configuration, SemanticViolations> {
    let mut violations = Vec::new();
    let root = document.root();

    let version = validate_version(root, &mut violations);
    let baseline_name = validate_baseline_profile_key(root, &mut violations);
    let stop_behavior = validate_stop_behavior(root, &mut violations);
    validate_policy_top_level_type(root, &mut violations);
    validate_unknown_top_level_keys(root, &mut violations);
    let profiles = validate_profiles_table(root, policy, &mut violations);
    validate_baseline_relationships(baseline_name.as_deref(), &profiles, &mut violations);
    let policy_config = match root.get("policy") {
        Some(Node::Table(table)) => {
            validate_policy_fields(table, baseline_name.as_deref(), &profiles, &mut violations)
        }
        _ => None,
    };

    if violations.is_empty() {
        Ok(Configuration {
            version: u32::try_from(
                version.expect("no MissingKey violation means version is present"),
            )
            .expect("SUPPORTED_SCHEMA_VERSION checks already ruled out any other value"),
            baseline_profile: baseline_name
                .expect("no MissingKey violation means baseline is present"),
            profiles,
            stop_behavior,
            policy: policy_config,
        })
    } else {
        Err(SemanticViolations { violations })
    }
}

fn validate_version(root: &Table, violations: &mut Vec<SemanticViolation>) -> Option<i64> {
    match root.get("version") {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec![],
                key: "version".to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Integer(value))) => {
            if *value != SUPPORTED_SCHEMA_VERSION {
                violations.push(SemanticViolation::UnsupportedSchemaVersion {
                    found: *value,
                    supported: SUPPORTED_SCHEMA_VERSION,
                });
            }
            Some(*value)
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec![],
                key: "version".to_owned(),
                expected: ValueKind::Integer,
                found: node.kind(),
            });
            None
        }
    }
}

fn validate_baseline_profile_key(
    root: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<String> {
    match root.get("baseline_profile") {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec![],
                key: "baseline_profile".to_owned(),
            });
            None
        }
        Some(Node::Value(Value::String(name))) => Some(name.clone()),
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec![],
                key: "baseline_profile".to_owned(),
                expected: ValueKind::String,
                found: node.kind(),
            });
            None
        }
    }
}

/// Validates `stop_behavior`'s type and, if present, its value against the
/// single value this release supports (design §15).
fn validate_stop_behavior(
    root: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<StopBehavior> {
    match root.get("stop_behavior") {
        None => None,
        Some(Node::Value(Value::String(text))) => {
            if text == StopBehavior::Baseline.as_str() {
                Some(StopBehavior::Baseline)
            } else {
                violations.push(SemanticViolation::UnsupportedStopBehavior {
                    found: text.clone(),
                });
                None
            }
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec![],
                key: "stop_behavior".to_owned(),
                expected: ValueKind::String,
                found: node.kind(),
            });
            None
        }
    }
}

/// Type-checks `[policy]` itself (must be a table if present); its field
/// contents are validated separately by [`validate_policy_fields`] once
/// `profiles`/`baseline_profile` are resolved, since `boost_profile` and the
/// `exit_apu_below_c`-vs-boost-`fan_max_c` cross-check both need them.
fn validate_policy_top_level_type(root: &Table, violations: &mut Vec<SemanticViolation>) {
    if let Some(node) = root.get("policy") {
        if !matches!(node, Node::Table(_)) {
            violations.push(SemanticViolation::WrongType {
                path: vec![],
                key: "policy".to_owned(),
                expected: ValueKind::Table,
                found: node.kind(),
            });
        }
    }
}

fn validate_unknown_top_level_keys(root: &Table, violations: &mut Vec<SemanticViolation>) {
    for (key, _) in root.entries() {
        if !TOP_LEVEL_KEYS.contains(&key.as_str()) {
            violations.push(SemanticViolation::UnknownKey {
                path: vec![],
                key: key.clone(),
            });
        }
    }
}

fn validate_profiles_table(
    root: &Table,
    policy: &ProfilePolicy,
    violations: &mut Vec<SemanticViolation>,
) -> Vec<(String, Profile)> {
    let mut profiles: Vec<(String, Profile)> = Vec::new();
    match root.get("profiles") {
        None => violations.push(SemanticViolation::MissingKey {
            path: vec![],
            key: "profiles".to_owned(),
        }),
        Some(Node::Table(declared_profiles)) => {
            if declared_profiles.entries().is_empty() {
                violations.push(SemanticViolation::NoProfilesDefined);
            }
            for (name, node) in declared_profiles.entries() {
                match node {
                    Node::Table(profile_table) => {
                        if let Some(profile) =
                            validate_profile(name, profile_table, policy, violations)
                        {
                            profiles.push((name.clone(), profile));
                        }
                    }
                    Node::Value(_) => violations.push(SemanticViolation::WrongType {
                        path: vec!["profiles".to_owned()],
                        key: name.clone(),
                        expected: ValueKind::Table,
                        found: node.kind(),
                    }),
                }
            }
        }
        Some(node) => violations.push(SemanticViolation::WrongType {
            path: vec![],
            key: "profiles".to_owned(),
            expected: ValueKind::Table,
            found: node.kind(),
        }),
    }
    profiles
}

fn validate_baseline_relationships(
    baseline_name: Option<&str>,
    profiles: &[(String, Profile)],
    violations: &mut Vec<SemanticViolation>,
) {
    let Some(name) = baseline_name else {
        return;
    };
    let Some((_, baseline)) = profiles
        .iter()
        .find(|(profile_name, _)| profile_name == name)
    else {
        violations.push(SemanticViolation::UnknownBaselineProfile {
            name: name.to_owned(),
        });
        return;
    };
    let baseline = *baseline;
    for (profile_name, profile) in profiles {
        if profile_name == name {
            continue;
        }
        if !profile.is_at_least_as_aggressive_as(&baseline) {
            violations.push(SemanticViolation::LessAggressiveThanBaseline {
                profile: profile_name.clone(),
                order: profile.aggressiveness_order(&baseline),
            });
        }
    }
}

/// Validates every `[policy]` field, its cross-field relationships, and
/// returns the resulting [`PolicyConfig`] once every field succeeds.
///
/// Mirrors [`validate_profile`]'s shape: read every field first (each
/// pushing its own violation and yielding `None` on failure), scan for
/// unknown keys, run cross-field checks against whichever fields did
/// resolve, then use `?` to bail out only once every field is confirmed
/// present so the caller still sees every other violation collected above.
///
/// `baseline_name` is the already-validated top-level `baseline_profile`
/// (Phase 4 Slice 4.3): its resolution against `profiles` was already
/// proven, or already reported as [`SemanticViolation::UnknownBaselineProfile`],
/// by [`validate_baseline_relationships`], so this function only re-resolves
/// the name against `profiles` -- it never pushes a new violation for an
/// unresolved baseline.
fn validate_policy_fields(
    table: &Table,
    baseline_name: Option<&str>,
    profiles: &[(String, Profile)],
    violations: &mut Vec<SemanticViolation>,
) -> Option<PolicyConfig> {
    let sample_interval = read_policy_positive_duration(
        "sample_interval_ms",
        table,
        Duration::from_millis,
        violations,
    );
    let enter_cpu_percent = read_policy_percent("enter_cpu_percent", table, violations);
    let enter_apu_rise = read_policy_rise("enter_apu_rise_c_per_second", table, violations);
    let minimum_boost = read_policy_positive_duration(
        "minimum_boost_seconds",
        table,
        Duration::from_secs,
        violations,
    );
    let exit_cpu_percent = read_policy_percent("exit_cpu_percent", table, violations);
    let exit_apu_below_c = read_policy_celsius("exit_apu_below_c", table, violations);
    let exit_valid_samples = read_policy_positive_count("exit_valid_samples", table, violations);
    let recovery_valid_samples =
        read_policy_positive_count("recovery_valid_samples", table, violations);
    let boost_profile = read_boost_profile(table, profiles, violations);
    let baseline_profile_name = baseline_name.and_then(|name| {
        profiles
            .iter()
            .find(|(profile_name, _)| profile_name == name)
            .map(|(profile_name, _)| profile_name.clone())
    });

    for (key, _) in table.entries() {
        if !POLICY_KEYS.contains(&key.as_str()) {
            violations.push(SemanticViolation::UnknownKey {
                path: vec!["policy".to_owned()],
                key: key.clone(),
            });
        }
    }

    if let (Some(exit), Some(enter)) = (exit_cpu_percent, enter_cpu_percent) {
        if exit.get() >= enter.get() {
            violations.push(SemanticViolation::PolicyExitCpuPercentNotBelowEnter { exit, enter });
        }
    }
    if let (Some(exit_below), Some((_, boost))) = (exit_apu_below_c, &boost_profile) {
        if exit_below >= boost.fan_max() {
            violations.push(SemanticViolation::PolicyExitApuBelowNotBelowBoostFanMax {
                exit_apu_below_c: exit_below,
                boost_fan_max: boost.fan_max(),
            });
        }
    }

    Some(PolicyConfig {
        sample_interval: sample_interval?,
        enter_cpu_percent: enter_cpu_percent?,
        enter_apu_rise_c_per_second: enter_apu_rise.map(|(raw, _)| raw)?,
        enter_apu_rise_millidegrees_per_second: enter_apu_rise
            .map(|(_, millidegrees)| millidegrees)?,
        minimum_boost: minimum_boost?,
        exit_cpu_percent: exit_cpu_percent?,
        exit_apu_below_c: exit_apu_below_c?,
        exit_valid_samples: exit_valid_samples?,
        recovery_valid_samples: recovery_valid_samples?,
        boost_profile: boost_profile?.0,
        baseline_profile: baseline_profile_name?,
    })
}

/// Reads a strictly positive `[policy]` integer field and converts it to a
/// [`Duration`] via `to_duration`, rejecting a value that cannot be
/// represented in the sampler's `u64` nanosecond arithmetic (mirroring
/// [`crate::sampler::elapsed_interval`]'s identical overflow check).
fn read_policy_positive_duration(
    field: &'static str,
    table: &Table,
    to_duration: impl Fn(u64) -> Duration,
    violations: &mut Vec<SemanticViolation>,
) -> Option<Duration> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Integer(raw))) => {
            if *raw <= 0 {
                violations.push(SemanticViolation::PolicyNonPositiveValue { field, value: *raw });
                return None;
            }
            let value = u64::try_from(*raw).expect("value already checked strictly positive");
            let duration = to_duration(value);
            if u64::try_from(duration.as_nanos()).is_err() {
                violations.push(SemanticViolation::PolicyDurationOverflow { field });
                return None;
            }
            Some(duration)
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Integer,
                found: node.kind(),
            });
            None
        }
    }
}

/// Reads a strictly positive `[policy]` integer field as a `u32` count.
fn read_policy_positive_count(
    field: &'static str,
    table: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<u32> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Integer(raw))) => {
            if *raw <= 0 {
                violations.push(SemanticViolation::PolicyNonPositiveValue { field, value: *raw });
                return None;
            }
            let Ok(value) = u32::try_from(*raw) else {
                violations.push(SemanticViolation::PolicyIntegerOverflow { field, value: *raw });
                return None;
            };
            Some(value)
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Integer,
                found: node.kind(),
            });
            None
        }
    }
}

/// Reads a `[policy]` percentage field, reusing [`CpuUtilization`]'s
/// finite/`0..=100` validity check verbatim rather than duplicating it.
fn read_policy_percent(
    field: &'static str,
    table: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<CpuUtilization> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Float(raw))) => match CpuUtilization::new(*raw) {
            Ok(value) => Some(value),
            Err(error) => {
                violations.push(SemanticViolation::PolicyInvalidPercent { field, error });
                None
            }
        },
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Float,
                found: node.kind(),
            });
            None
        }
    }
}

/// Reads `policy.enter_apu_rise_c_per_second`: a finite, strictly positive
/// degrees-Celsius-per-second threshold that must also convert to an exact
/// whole number of millidegrees per second (`value * 1000`, Phase 4 Slice
/// 4.3 -- see [`SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees`]).
/// Returns both the original degrees-per-second value (still what
/// [`crate::trace::ConfigurationDigest`] folds in, unchanged) and the exact
/// derived millidegrees-per-second integer.
fn read_policy_rise(
    field: &'static str,
    table: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<(f64, i64)> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Float(raw))) => {
            if !raw.is_finite() {
                violations.push(SemanticViolation::PolicyRiseThresholdNotFinite { value: *raw });
                None
            } else if *raw <= 0.0 {
                violations.push(SemanticViolation::PolicyRiseThresholdNotPositive { value: *raw });
                None
            } else if let Some(millidegrees) = exact_millidegrees_per_second(*raw) {
                Some((*raw, millidegrees))
            } else {
                violations.push(SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees {
                    value: *raw,
                });
                None
            }
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Float,
                found: node.kind(),
            });
            None
        }
    }
}

/// Converts a finite, strictly positive degrees-Celsius-per-second value to
/// an exact millidegrees-per-second integer, or `None` if `value * 1000` is
/// not exactly representable as an integer (e.g. `0.0001` -> `0.1`, or a
/// non-exact spelling like `4.001` -> `4001.0000000000005`) or does not fit
/// `i64`.
///
/// The only check performed is the round-trip `integer as f64 == scaled`
/// comparison, deliberately without a separate `is_finite()`/`.fract() ==
/// 0.0` guard in front of it -- that guard would be redundant
/// (`cargo mutants` proved its `||` can be flipped to `&&` without any test
/// noticing), because the round-trip alone already rejects every case it
/// would have caught:
///
/// - A non-integer `scaled` (e.g. `0.1` or `4001.0000000000005`) truncates
///   towards zero on the `as i64` cast, so the truncated integer's `f64`
///   round-trip cannot equal the fractional original.
/// - `+/-inf` saturates the `as i64` cast to `i64::MAX`/`i64::MIN` (Rust's
///   float-to-int cast is saturating), and neither bound's `f64` round-trip
///   equals infinity.
/// - `NaN` casts to `0`, and `0.0 != NaN` under IEEE 754 comparison (`NaN`
///   is unequal to everything, including itself).
///
/// `NaN` and `+/-inf` are additionally unreachable in practice here: callers
/// (see [`read_policy_rise`]) only invoke this after already checking
/// `value.is_finite()`, and a finite `value * 1000` cannot itself become
/// non-finite except by overflowing to `+/-inf`, which the round-trip check
/// above still catches.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    reason = "the exactness of this conversion is what is being checked -- the round-trip \
              comparison against the original f64 is the correctness proof, not a place \
              where silent precision loss or float rounding could go unnoticed"
)]
fn exact_millidegrees_per_second(value: f64) -> Option<i64> {
    let scaled = value * 1_000.0;
    let integer = scaled as i64;
    (integer as f64 == scaled).then_some(integer)
}

/// Reads `policy.exit_apu_below_c`, reusing [`Celsius::new`] verbatim like
/// [`read_endpoint`] does for profile endpoints.
fn read_policy_celsius(
    field: &'static str,
    table: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<Celsius> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Integer(raw))) => {
            let Ok(value) = i32::try_from(*raw) else {
                violations.push(SemanticViolation::PolicyIntegerOverflow { field, value: *raw });
                return None;
            };
            match Celsius::new(value) {
                Ok(celsius) => Some(celsius),
                Err(error) => {
                    violations.push(SemanticViolation::PolicyInvalidCelsius { field, error });
                    None
                }
            }
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Integer,
                found: node.kind(),
            });
            None
        }
    }
}

/// Reads `policy.boost_profile`, resolving it against already-validated
/// `profiles` the same way [`validate_baseline_relationships`] resolves
/// `baseline_profile`.
fn read_boost_profile(
    table: &Table,
    profiles: &[(String, Profile)],
    violations: &mut Vec<SemanticViolation>,
) -> Option<(String, Profile)> {
    match table.get("boost_profile") {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["policy".to_owned()],
                key: "boost_profile".to_owned(),
            });
            None
        }
        Some(Node::Value(Value::String(name))) => {
            let Some((profile_name, profile)) = profiles
                .iter()
                .find(|(profile_name, _)| profile_name == name)
            else {
                violations.push(SemanticViolation::UnknownBoostProfile { name: name.clone() });
                return None;
            };
            Some((profile_name.clone(), *profile))
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["policy".to_owned()],
                key: "boost_profile".to_owned(),
                expected: ValueKind::String,
                found: node.kind(),
            });
            None
        }
    }
}

fn validate_profile(
    name: &str,
    table: &Table,
    policy: &ProfilePolicy,
    violations: &mut Vec<SemanticViolation>,
) -> Option<Profile> {
    let mut apu_table: Option<&Table> = None;
    for (key, node) in table.entries() {
        if key == "apu" {
            match node {
                Node::Table(sub_table) => apu_table = Some(sub_table),
                Node::Value(_) => violations.push(SemanticViolation::WrongType {
                    path: vec!["profiles".to_owned(), name.to_owned()],
                    key: "apu".to_owned(),
                    expected: ValueKind::Table,
                    found: node.kind(),
                }),
            }
        } else {
            violations.push(SemanticViolation::UnsupportedProfileSensor {
                profile: name.to_owned(),
                sensor: key.clone(),
            });
        }
    }

    let apu_table = apu_table.or_else(|| {
        violations.push(SemanticViolation::MissingKey {
            path: vec!["profiles".to_owned(), name.to_owned()],
            key: "apu".to_owned(),
        });
        None
    })?;

    let fan_off = read_endpoint(name, "fan_off_c", apu_table, violations);
    let fan_max = read_endpoint(name, "fan_max_c", apu_table, violations);

    for (key, _) in apu_table.entries() {
        if !APU_KEYS.contains(&key.as_str()) {
            violations.push(SemanticViolation::UnknownKey {
                path: vec!["profiles".to_owned(), name.to_owned(), "apu".to_owned()],
                key: key.clone(),
            });
        }
    }

    let (fan_off, fan_max) = (fan_off?, fan_max?);

    let profile = match Profile::new(policy.sensor(), fan_off, fan_max) {
        Ok(profile) => profile,
        Err(error) => {
            violations.push(SemanticViolation::EndpointsNotOrdered {
                profile: name.to_owned(),
                error,
            });
            return None;
        }
    };

    if let Err(rejection) = profile.validate_against_policy(policy, SENTINEL_HOST_WARNING) {
        violations.push(SemanticViolation::PolicyRejection {
            profile: name.to_owned(),
            rejection,
        });
    }

    Some(profile)
}

fn read_endpoint(
    profile: &str,
    field: &'static str,
    table: &Table,
    violations: &mut Vec<SemanticViolation>,
) -> Option<Celsius> {
    match table.get(field) {
        None => {
            violations.push(SemanticViolation::MissingKey {
                path: vec!["profiles".to_owned(), profile.to_owned(), "apu".to_owned()],
                key: field.to_owned(),
            });
            None
        }
        Some(Node::Value(Value::Integer(raw))) => {
            let Ok(value) = i32::try_from(*raw) else {
                violations.push(SemanticViolation::IntegerOverflow {
                    profile: profile.to_owned(),
                    field,
                    value: *raw,
                });
                return None;
            };
            match Celsius::new(value) {
                Ok(celsius) => Some(celsius),
                Err(error) => {
                    violations.push(SemanticViolation::InvalidCelsius {
                        profile: profile.to_owned(),
                        field,
                        error,
                    });
                    None
                }
            }
        }
        Some(node) => {
            violations.push(SemanticViolation::WrongType {
                path: vec!["profiles".to_owned(), profile.to_owned(), "apu".to_owned()],
                key: field.to_owned(),
                expected: ValueKind::Integer,
                found: node.kind(),
            });
            None
        }
    }
}

/// Combined syntax-or-semantic configuration failure, used by [`run_cli`]'s
/// stable exit-code mapping.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigError {
    /// Configuration text was not valid TOML-subset syntax.
    Syntax(SyntaxError),
    /// Configuration text parsed but failed schema/platform validation.
    Semantic(SemanticViolations),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(error) => write!(formatter, "syntax error at {error}"),
            Self::Semantic(errors) => write!(formatter, "{errors}"),
        }
    }
}

impl Error for ConfigError {}

/// Parses and validates configuration text in one step.
///
/// # Errors
///
/// Returns [`ConfigError::Syntax`] or [`ConfigError::Semantic`] as
/// appropriate.
pub fn load(source: &str, policy: &ProfilePolicy) -> Result<Configuration, ConfigError> {
    let document = parse(source).map_err(ConfigError::Syntax)?;
    validate(&document, policy).map_err(ConfigError::Semantic)
}

fn write_all_or_exit(output: &mut impl Write, text: &str, code_if_written: ExitCode) -> ExitCode {
    match output.write_all(text.as_bytes()) {
        Ok(()) => code_if_written,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::Success,
        Err(_) => ExitCode::Presentation,
    }
}

fn usage_error(output: &mut impl Write) -> ExitCode {
    write_all_or_exit(
        output,
        "usage: framework-fanctl profiles --config FILE\n       \
         framework-fanctl validate --config FILE\n",
        ExitCode::Usage,
    )
}

fn io_error_code(error: &io::Error) -> ExitCode {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ExitCode::Permission
    } else {
        ExitCode::Transport
    }
}

/// `pub(crate)`: shared with [`crate::transaction`]'s Slice 2.8 `apply` CLI,
/// which loads and validates configuration the identical way `run_cli`
/// itself does to resolve a named profile, rather than duplicating this
/// "unsupported schema version takes priority" dispatch a second time.
pub(crate) fn semantic_error_code(errors: &SemanticViolations) -> ExitCode {
    let has_unsupported_schema = errors.violations().iter().any(|violation| {
        matches!(
            violation,
            SemanticViolation::UnsupportedSchemaVersion { .. }
        )
    });
    if has_unsupported_schema {
        ExitCode::UnsupportedConfigSchema
    } else {
        ExitCode::InvalidConfigSemantics
    }
}

/// Validates exact CLI arguments and reads configuration only after argument
/// validation succeeds.
///
/// `read_config` is the injected configuration source: production code
/// supplies `std::fs::read_to_string`, and unit tests supply an in-memory
/// reader so the ordinary test suite never opens a real file, following the
/// same seam pattern as [`crate::status::run_cli`]'s injected `StatusHost`
/// and `open_ec`.
pub fn run_cli<A, S, R, W>(
    arguments: A,
    read_config: R,
    policy: &ProfilePolicy,
    output: &mut W,
) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
    R: FnOnce(&str) -> io::Result<String>,
    W: Write,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let (command, config_path) = match arguments.as_slice() {
        [command, flag, path]
            if (command.as_ref() == "profiles" || command.as_ref() == "validate")
                && flag.as_ref() == "--config" =>
        {
            (command.as_ref().to_owned(), path.as_ref().to_owned())
        }
        _ => return usage_error(output),
    };

    let source = match read_config(&config_path) {
        Ok(source) => source,
        Err(error) => {
            let code = io_error_code(&error);
            return write_all_or_exit(
                output,
                &format!("error: failed to read configuration: {error}\n"),
                code,
            );
        }
    };

    let document = match parse(&source) {
        Ok(document) => document,
        Err(error) => {
            return write_all_or_exit(
                output,
                &format!("error: invalid configuration syntax at {error}\n"),
                ExitCode::InvalidConfigSyntax,
            );
        }
    };

    let configuration = match validate(&document, policy) {
        Ok(configuration) => configuration,
        Err(errors) => {
            let code = semantic_error_code(&errors);
            let mut text = String::from("error: invalid configuration:\n");
            for violation in errors.violations() {
                writeln!(text, "  - {violation}").expect("string write");
            }
            return write_all_or_exit(output, &text, code);
        }
    };

    if command == "profiles" {
        write_profiles(output, &configuration)
    } else {
        write_validate_success(output, &configuration)
    }
}

fn write_validate_success(output: &mut impl Write, configuration: &Configuration) -> ExitCode {
    write_all_or_exit(
        output,
        &format!(
            "configuration is valid: schema version {}, {} profile(s), baseline `{}`\n",
            configuration.version(),
            configuration.profiles().len(),
            configuration.baseline_profile_name()
        ),
        ExitCode::Success,
    )
}

fn write_profiles(output: &mut impl Write, configuration: &Configuration) -> ExitCode {
    let mut text = String::new();
    for (name, profile) in configuration.profiles() {
        let marker = if name == configuration.baseline_profile_name() {
            " (baseline)"
        } else {
            ""
        };
        writeln!(text, "{name}{marker}: {profile}").expect("string write");
    }
    write_all_or_exit(output, &text, ExitCode::Success)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{EndpointBounds, direct_apu_profile_policy};
    use crate::profile::RejectionReason;
    use crate::thermal::SensorIndex;

    fn celsius(value: i32) -> Celsius {
        Celsius::new(value).expect("fixture values are valid")
    }

    fn policy() -> ProfilePolicy {
        direct_apu_profile_policy()
    }

    // ---- Syntax tests ----------------------------------------------------

    #[test]
    fn parse_accepts_every_supported_value_kind_and_nesting() {
        let source = "\
# leading comment
version = 1
name = \"hello \\\"world\\\"\\n\"

[profiles.responsive.apu]
fan_off_c = 55
fan_max_c = 85

[policy]
enter_cpu_percent = 20.0
";
        let document = parse(source).unwrap();
        let root = document.root();
        assert_eq!(root.get("version"), Some(&Node::Value(Value::Integer(1))));
        assert_eq!(
            root.get("name"),
            Some(&Node::Value(Value::String("hello \"world\"\n".to_owned())))
        );
        let profiles = root.get_table("profiles").unwrap();
        let responsive = profiles.get_table("responsive").unwrap();
        let apu = responsive.get_table("apu").unwrap();
        assert_eq!(apu.get("fan_off_c"), Some(&Node::Value(Value::Integer(55))));
        assert_eq!(apu.get("fan_max_c"), Some(&Node::Value(Value::Integer(85))));
        let policy_table = root.get_table("policy").unwrap();
        assert_eq!(
            policy_table.get("enter_cpu_percent"),
            Some(&Node::Value(Value::Float(20.0)))
        );
    }

    #[test]
    fn node_as_table_and_table_get_table_distinguish_scalars_from_tables() {
        assert_eq!(Node::Value(Value::Integer(1)).as_table(), None);
        let document = parse("x = 1\n[t]\ny = 2\n").unwrap();
        assert!(document.root().get_table("t").is_some());
        assert_eq!(document.root().get_table("x"), None);
        assert_eq!(document.root().get_table("missing"), None);
    }

    #[test]
    fn parse_ignores_blank_lines_and_hash_comments_outside_strings() {
        let document = parse("\n  \n# just a comment\nversion = 1 # trailing\n").unwrap();
        assert_eq!(
            document.root().get("version"),
            Some(&Node::Value(Value::Integer(1)))
        );
    }

    #[test]
    fn parse_does_not_treat_hash_inside_a_string_as_a_comment() {
        let document = parse("baseline_profile = \"resp#onsive\"\n").unwrap();
        assert_eq!(
            document.root().get("baseline_profile"),
            Some(&Node::Value(Value::String("resp#onsive".to_owned())))
        );
    }

    #[test]
    fn parse_table_headers_allow_whitespace_around_dots() {
        let document = parse("[ profiles . responsive . apu ]\nfan_off_c = 1\n").unwrap();
        let profiles = document.root().get_table("profiles").unwrap();
        let responsive = profiles.get_table("responsive").unwrap();
        assert!(responsive.get("apu").is_some());
    }

    #[test]
    fn parse_rejects_a_bare_word_value_as_unexpected_character() {
        let error = parse("stop_behavior = baseline\n").unwrap_err();
        assert_eq!(error.location, Location { line: 1 });
        assert_eq!(error.kind, SyntaxErrorKind::UnexpectedCharacter('b'));
    }

    #[test]
    fn parse_rejects_an_unterminated_string() {
        let error = parse("baseline_profile = \"resp\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::UnterminatedString);
    }

    #[test]
    fn parse_rejects_an_unsupported_escape() {
        let error = parse("baseline_profile = \"a\\qb\"\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::InvalidEscape('q'));
    }

    #[test]
    fn parse_rejects_malformed_numbers() {
        for text in ["12abc", "1.2.3", "1.", "1e10", "-", "-.5", "1a.5"] {
            let source = format!("fan_off_c = {text}\n");
            let error = parse(&source).unwrap_err();
            assert_eq!(
                error.kind,
                SyntaxErrorKind::InvalidNumber(text.to_owned()),
                "text {text} should be rejected"
            );
        }
    }

    #[test]
    fn parse_accepts_a_leading_plus_sign_on_integers_and_floats() {
        let document = parse("a = +5\nb = +5.5\n").unwrap();
        assert_eq!(
            document.root().get("a"),
            Some(&Node::Value(Value::Integer(5)))
        );
        assert_eq!(
            document.root().get("b"),
            Some(&Node::Value(Value::Float(5.5)))
        );
    }

    #[test]
    fn parse_rejects_a_leading_dot_float_as_an_unsupported_value_start() {
        // A leading-dot float (`.5`) is outside the supported subset: value
        // dispatch only recognizes digits/`+`/`-` as the start of a number,
        // matching TOML's own requirement for a digit before the dot.
        let error = parse("fan_off_c = .5\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::UnexpectedCharacter('.'));
    }

    #[test]
    fn parse_rejects_an_integer_literal_too_large_for_i64() {
        let error = parse("fan_off_c = 99999999999999999999\n").unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::InvalidNumber("99999999999999999999".to_owned())
        );
    }

    #[test]
    fn parse_rejects_a_line_with_no_equals() {
        let error = parse("version\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::ExpectedEquals);
    }

    #[test]
    fn parse_rejects_an_empty_key() {
        let error = parse(" = 1\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::ExpectedKey);
    }

    #[test]
    fn parse_rejects_an_empty_value() {
        let error = parse("version = \n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::ExpectedValue);
    }

    #[test]
    fn parse_rejects_invalid_key_characters() {
        let error = parse("bad key = 1\n").unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::InvalidKey("bad key".to_owned())
        );
    }

    #[test]
    fn parse_rejects_a_duplicate_key_reporting_the_second_lines_location() {
        let error = parse("version = 1\nversion = 2\n").unwrap_err();
        assert_eq!(error.location, Location { line: 2 });
        assert_eq!(
            error.kind,
            SyntaxErrorKind::DuplicateKey("version".to_owned())
        );
    }

    #[test]
    fn parse_rejects_a_duplicate_table_header_reporting_the_second_lines_location() {
        let source = "[profiles.responsive.apu]\nfan_off_c = 1\nfan_max_c = 2\n\
                       [profiles.responsive.apu]\nfan_off_c = 3\nfan_max_c = 4\n";
        let error = parse(source).unwrap_err();
        assert_eq!(error.location, Location { line: 4 });
        assert_eq!(
            error.kind,
            SyntaxErrorKind::DuplicateTable("profiles.responsive.apu".to_owned())
        );
    }

    #[test]
    fn profile_name_uniqueness_is_enforced_at_the_syntax_layer_via_duplicate_tables() {
        // The TOML subset only allows declaring a profile via its
        // `[profiles.NAME.apu]` header, so two profiles sharing a name are
        // already structurally unreachable by the time semantic validation
        // would otherwise need its own uniqueness check; see the module
        // documentation.
        let source = "[profiles.boost.apu]\nfan_off_c = 1\nfan_max_c = 2\n\
                       [profiles.boost.apu]\nfan_off_c = 3\nfan_max_c = 4\n";
        let error = parse(source).unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::DuplicateTable("profiles.boost.apu".to_owned())
        );
    }

    #[test]
    fn parse_rejects_an_array_of_tables_header() {
        let error = parse("[[profiles]]\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::ArrayOfTablesNotSupported);
    }

    #[test]
    fn parse_rejects_an_unclosed_table_header() {
        let error = parse("[profiles.responsive.apu\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::UnclosedTableHeader);
    }

    #[test]
    fn parse_rejects_a_table_path_conflicting_with_an_existing_key() {
        let error = parse("foo = 1\n[foo]\nbar = 2\n").unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::TableConflictsWithKey("foo".to_owned())
        );
    }

    #[test]
    fn parse_rejects_an_intermediate_header_segment_conflicting_with_an_existing_key() {
        // Distinct from the single-segment case above: this exercises the
        // shared `walk_or_create_table` parent-path walker (used by both
        // headers and key/value lines) rather than `declare_table`'s own
        // final-segment check.
        let error = parse("foo = 1\n[foo.bar.baz]\n").unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::TableConflictsWithKey("foo".to_owned())
        );
    }

    #[test]
    fn parse_allows_explicitly_redeclaring_a_table_that_was_only_implicitly_created() {
        let document = parse("[a.b]\nx = 1\n[a]\ny = 2\n").unwrap();
        let a = document.root().get_table("a").unwrap();
        assert_eq!(a.get("y"), Some(&Node::Value(Value::Integer(2))));
        assert_eq!(
            a.get_table("b").unwrap().get("x"),
            Some(&Node::Value(Value::Integer(1)))
        );
    }

    #[test]
    fn parse_accepts_every_supported_string_escape() {
        let document = parse("s = \"a\\\\b\\tc\\rd\\\"e\\nf\"\n").unwrap();
        assert_eq!(
            document.root().get("s"),
            Some(&Node::Value(Value::String("a\\b\tc\rd\"e\nf".to_owned())))
        );
    }

    #[test]
    fn parse_rejects_a_string_ending_right_after_a_backslash() {
        let error = parse("s = \"abc\\\n").unwrap_err();
        assert_eq!(error.kind, SyntaxErrorKind::UnterminatedString);
    }

    #[test]
    fn find_unquoted_treats_only_a_literal_backslash_as_an_escape_introducer() {
        // `"\\"=`: a string holding one escaped backslash, then an
        // unquoted `=`. The escaped backslash must close the string at the
        // second `"` so the `=` outside is found; only a literal backslash
        // may introduce that escape.
        let text = "\"\\\\\"=";
        assert_eq!(find_unquoted(text, '='), Some(4));
    }

    #[test]
    fn parse_rejects_trailing_content_after_a_string_value() {
        let error = parse("baseline_profile = \"resp\" garbage\n").unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::TrailingContent("garbage".to_owned())
        );
    }

    #[test]
    fn syntax_errors_have_stable_display_messages() {
        let cases = [
            (
                SyntaxErrorKind::UnexpectedCharacter('x'),
                "unexpected character `x`",
            ),
            (SyntaxErrorKind::UnterminatedString, "unterminated string"),
            (SyntaxErrorKind::InvalidEscape('q'), "invalid escape `\\q`"),
            (
                SyntaxErrorKind::InvalidNumber("1e10".to_owned()),
                "invalid number `1e10`",
            ),
            (SyntaxErrorKind::ExpectedEquals, "expected `=` after key"),
            (SyntaxErrorKind::ExpectedKey, "expected a key"),
            (
                SyntaxErrorKind::InvalidKey("a b".to_owned()),
                "invalid key `a b`",
            ),
            (SyntaxErrorKind::ExpectedValue, "expected a value after `=`"),
            (
                SyntaxErrorKind::UnclosedTableHeader,
                "table header must end with `]` on the same line",
            ),
            (
                SyntaxErrorKind::ArrayOfTablesNotSupported,
                "array-of-tables headers (`[[...]]`) are not supported",
            ),
            (
                SyntaxErrorKind::DuplicateKey("k".to_owned()),
                "duplicate key `k`",
            ),
            (
                SyntaxErrorKind::DuplicateTable("a.b".to_owned()),
                "duplicate table `[a.b]`",
            ),
            (
                SyntaxErrorKind::TableConflictsWithKey("a".to_owned()),
                "table path `a` conflicts with an existing key",
            ),
            (
                SyntaxErrorKind::TrailingContent("x".to_owned()),
                "unexpected trailing content `x` after value",
            ),
        ];
        for (kind, expected) in cases {
            assert_eq!(kind.to_string(), expected);
        }
        let error = SyntaxError {
            location: Location { line: 5 },
            kind: SyntaxErrorKind::ExpectedEquals,
        };
        assert_eq!(error.to_string(), "line 5: expected `=` after key");
    }

    // ---- Semantic tests ----------------------------------------------------

    fn minimal_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n"
    }

    #[test]
    fn minimal_valid_configuration_validates() {
        let document = parse(minimal_source()).unwrap();
        let configuration = validate(&document, &policy()).unwrap();

        assert_eq!(configuration.version(), 1);
        assert_eq!(configuration.baseline_profile_name(), "responsive");
        assert_eq!(configuration.profiles().len(), 1);
        assert_eq!(
            configuration.baseline_profile(),
            &Profile::new(policy().sensor(), celsius(55), celsius(85)).unwrap()
        );
    }

    /// Verbatim design.md §15 example, including the deferred
    /// `stop_behavior` and `[policy]` fields.
    fn responsive_boost_example_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         stop_behavior = \"baseline\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n\
         \n\
         [profiles.boost.apu]\n\
         fan_off_c = 50\n\
         fan_max_c = 80\n\
         \n\
         [policy]\n\
         sample_interval_ms = 1000\n\
         enter_cpu_percent = 20.0\n\
         enter_apu_rise_c_per_second = 4.0\n\
         minimum_boost_seconds = 5\n\
         exit_cpu_percent = 10.0\n\
         exit_apu_below_c = 65\n\
         exit_valid_samples = 3\n\
         recovery_valid_samples = 2\n\
         boost_profile = \"boost\"\n"
    }

    #[test]
    fn documented_responsive_boost_example_validates() {
        let document = parse(responsive_boost_example_source()).unwrap();
        let configuration = validate(&document, &policy()).unwrap();

        assert_eq!(configuration.baseline_profile_name(), "responsive");
        assert_eq!(
            configuration
                .profiles()
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["responsive", "boost"]
        );
        let (_, boost) = &configuration.profiles()[1];
        assert!(boost.is_at_least_as_aggressive_as(configuration.baseline_profile()));

        assert_eq!(configuration.stop_behavior(), Some(StopBehavior::Baseline));
        let policy_config = configuration.policy().expect("policy table is present");
        assert_eq!(policy_config.sample_interval(), Duration::from_secs(1));
        assert_eq!(
            policy_config.enter_cpu_percent().get().to_bits(),
            20.0_f64.to_bits()
        );
        assert_eq!(
            policy_config.enter_apu_rise_c_per_second().to_bits(),
            4.0_f64.to_bits()
        );
        assert_eq!(policy_config.minimum_boost(), Duration::from_secs(5));
        assert_eq!(
            policy_config.exit_cpu_percent().get().to_bits(),
            10.0_f64.to_bits()
        );
        assert_eq!(policy_config.exit_apu_below_c(), celsius(65));
        assert_eq!(policy_config.exit_valid_samples(), 3);
        assert_eq!(policy_config.recovery_valid_samples(), 2);
        assert_eq!(policy_config.boost_profile_name(), "boost");
        assert_eq!(policy_config.baseline_profile_name(), "responsive");
        assert_eq!(
            policy_config.enter_apu_rise_millidegrees_per_second(),
            4_000
        );
    }

    #[test]
    fn stop_behavior_display_matches_its_toml_spelling() {
        // Golden string, not just `as_str` equality: a mutation run showed
        // an empty `Display` output would otherwise survive.
        assert_eq!(StopBehavior::Baseline.to_string(), "baseline");
        assert_eq!(StopBehavior::Baseline.as_str(), "baseline");
    }

    #[test]
    fn policy_absent_configuration_has_no_policy_or_stop_behavior() {
        // Slice 4.1's adjudicated design decision: `[policy]`/`stop_behavior`
        // are optional at whole-item granularity, and their absence never
        // synthesizes design §15's candidate-default numbers -- those are
        // documented hypotheses for observe-mode tuning, not hidden compiled
        // fallback values.
        let document = parse(minimal_source()).unwrap();
        let configuration = validate(&document, &policy()).unwrap();
        assert_eq!(configuration.stop_behavior(), None);
        assert!(configuration.policy().is_none());
    }

    #[test]
    fn stop_behavior_now_rejects_unsupported_values_and_policy_now_rejects_unknown_fields() {
        // Before this slice, `stop_behavior` and `[policy]` were recognized
        // but deferred: any string/table content was accepted. This slice
        // implements the real semantics design §15 always specified, so a
        // previously-accepted arbitrary value/extra field is now reported.
        let mut source = "version = 1\nbaseline_profile = \"responsive\"\n\
                           stop_behavior = \"not_a_real_enum_value\"\n\
                           [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
                           [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n\
                           [policy]\n"
            .to_owned();
        for (_, line) in policy_field_lines() {
            source.push_str(line);
            source.push('\n');
        }
        source.push_str("whatever_field_phase_4_might_add = 1\n");

        let document = parse(&source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::UnsupportedStopBehavior {
                    found: "not_a_real_enum_value".to_owned(),
                })
        );
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::UnknownKey {
                    path: vec!["policy".to_owned()],
                    key: "whatever_field_phase_4_might_add".to_owned(),
                })
        );
    }

    #[test]
    fn missing_version_and_baseline_profile_are_reported() {
        let document =
            parse("[profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n").unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::MissingKey {
                    path: vec![],
                    key: "version".to_owned(),
                },
                SemanticViolation::MissingKey {
                    path: vec![],
                    key: "baseline_profile".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn version_wrong_type_is_reported() {
        let document = parse(
            "version = \"one\"\nbaseline_profile = \"responsive\"\n\
                               [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::WrongType {
                    path: vec![],
                    key: "version".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::String,
                })
        );
    }

    #[test]
    fn unsupported_schema_version_is_reported() {
        let document = parse(
            "version = 2\nbaseline_profile = \"responsive\"\n\
                               [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::UnsupportedSchemaVersion {
                found: 2,
                supported: 1,
            }]
        );
    }

    #[test]
    fn unknown_top_level_key_is_reported() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\nmystery = 1\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n";
        let document = parse(source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::UnknownKey {
                path: vec![],
                key: "mystery".to_owned(),
            }]
        );
    }

    #[test]
    fn stop_behavior_and_policy_wrong_type_are_reported() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\nstop_behavior = 5\npolicy = 1\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n";
        let document = parse(source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::WrongType {
                    path: vec![],
                    key: "stop_behavior".to_owned(),
                    expected: ValueKind::String,
                    found: ValueKind::Integer,
                },
                SemanticViolation::WrongType {
                    path: vec![],
                    key: "policy".to_owned(),
                    expected: ValueKind::Table,
                    found: ValueKind::Integer,
                },
            ]
        );
    }

    #[test]
    fn missing_profiles_table_is_reported() {
        let document = parse("version = 1\nbaseline_profile = \"responsive\"\n").unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::MissingKey {
                    path: vec![],
                    key: "profiles".to_owned(),
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                }
            ]
        );
    }

    #[test]
    fn profiles_wrong_type_is_reported() {
        let document =
            parse("version = 1\nbaseline_profile = \"responsive\"\nprofiles = 5\n").unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::WrongType {
                    path: vec![],
                    key: "profiles".to_owned(),
                    expected: ValueKind::Table,
                    found: ValueKind::Integer,
                })
        );
    }

    #[test]
    fn a_profiles_entry_that_is_a_plain_value_is_reported() {
        let document =
            parse("version = 1\nbaseline_profile = \"responsive\"\n[profiles]\nresponsive = 5\n")
                .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::WrongType {
                    path: vec!["profiles".to_owned()],
                    key: "responsive".to_owned(),
                    expected: ValueKind::Table,
                    found: ValueKind::Integer,
                })
        );
    }

    #[test]
    fn empty_profiles_table_is_reported() {
        let document =
            parse("version = 1\nbaseline_profile = \"responsive\"\n[profiles]\n").unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::NoProfilesDefined,
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                }
            ]
        );
    }

    #[test]
    fn direct_apu_only_shape_rejects_other_profile_sensors() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
             [profiles.responsive.gpu]\nfan_off_c = 10\nfan_max_c = 20\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::UnsupportedProfileSensor {
                profile: "responsive".to_owned(),
                sensor: "gpu".to_owned(),
            }]
        );
    }

    #[test]
    fn profile_with_no_apu_table_reports_missing_key() {
        let document =
            parse("version = 1\nbaseline_profile = \"responsive\"\n[profiles.responsive]\n")
                .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::MissingKey {
                    path: vec!["profiles".to_owned(), "responsive".to_owned()],
                    key: "apu".to_owned(),
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                }
            ]
        );
    }

    #[test]
    fn apu_shape_is_type_checked() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive]\napu = 5\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(violations.violations().iter().any(|violation| matches!(
            violation,
            SemanticViolation::WrongType { key, expected: ValueKind::Table, found: ValueKind::Integer, .. }
                if key == "apu"
        )));
    }

    #[test]
    fn missing_and_unknown_apu_fields_are_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 55\nfan_hysteresis_c = 1\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::MissingKey {
                    path: vec![
                        "profiles".to_owned(),
                        "responsive".to_owned(),
                        "apu".to_owned()
                    ],
                    key: "fan_max_c".to_owned(),
                },
                SemanticViolation::UnknownKey {
                    path: vec![
                        "profiles".to_owned(),
                        "responsive".to_owned(),
                        "apu".to_owned()
                    ],
                    key: "fan_hysteresis_c".to_owned(),
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                }
            ]
        );
    }

    #[test]
    fn endpoint_wrong_type_is_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 55.0\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::WrongType {
                    path: vec![
                        "profiles".to_owned(),
                        "responsive".to_owned(),
                        "apu".to_owned()
                    ],
                    key: "fan_off_c".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::Float,
                })
        );
    }

    #[test]
    fn endpoint_declared_as_a_table_is_reported_as_wrong_type() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu.fan_max_c]\nnested = 1\n\
             [profiles.responsive.apu]\nfan_off_c = 55\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::WrongType {
                    path: vec![
                        "profiles".to_owned(),
                        "responsive".to_owned(),
                        "apu".to_owned()
                    ],
                    key: "fan_max_c".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::Table,
                })
        );
    }

    #[test]
    fn endpoint_integer_overflow_is_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 99999999999\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::IntegerOverflow {
                    profile: "responsive".to_owned(),
                    field: "fan_off_c",
                    value: 99_999_999_999,
                })
        );
    }

    #[test]
    fn endpoint_below_absolute_zero_is_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = -1000\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::InvalidCelsius {
                    profile: "responsive".to_owned(),
                    field: "fan_off_c",
                    error: TemperatureError::BelowAbsoluteZero,
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn endpoints_not_ordered_reuses_profile_new() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 90\nfan_max_c = 80\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::EndpointsNotOrdered {
                    profile: "responsive".to_owned(),
                    error: ProfileError::EndpointsNotOrdered {
                        fan_off: celsius(90),
                        fan_max: celsius(80),
                    },
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn endpoints_equal_is_also_rejected_by_profile_new() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 70\nfan_max_c = 70\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::EndpointsNotOrdered {
                    profile: "responsive".to_owned(),
                    error: ProfileError::EndpointsNotOrdered {
                        fan_off: celsius(70),
                        fan_max: celsius(70),
                    },
                },
                SemanticViolation::UnknownBaselineProfile {
                    name: "responsive".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn platform_policy_bounds_violations_reuse_validate_against_policy() {
        let document = parse(
            "version = 1\nbaseline_profile = \"responsive\"\n\
             [profiles.responsive.apu]\nfan_off_c = 30\nfan_max_c = 96\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        let expected_profile = Profile::new(policy().sensor(), celsius(30), celsius(96)).unwrap();
        let expected_rejection = expected_profile
            .validate_against_policy(&policy(), SENTINEL_HOST_WARNING)
            .unwrap_err();
        assert_eq!(
            expected_rejection.reasons(),
            [
                RejectionReason::FanOffOutsidePolicy {
                    value: celsius(30),
                    minimum: celsius(40),
                    maximum: celsius(75),
                },
                RejectionReason::FanMaxOutsidePolicy {
                    value: celsius(96),
                    minimum: celsius(60),
                    maximum: celsius(95),
                },
            ]
        );
        assert_eq!(
            violations.violations(),
            [SemanticViolation::PolicyRejection {
                profile: "responsive".to_owned(),
                rejection: expected_rejection,
            }]
        );
    }

    #[test]
    fn baseline_profile_wrong_type_is_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = 5\n\
             [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::WrongType {
                path: vec![],
                key: "baseline_profile".to_owned(),
                expected: ValueKind::String,
                found: ValueKind::Integer,
            }]
        );
    }

    #[test]
    fn unknown_baseline_profile_is_reported() {
        let document = parse(
            "version = 1\nbaseline_profile = \"missing\"\n\
             [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n",
        )
        .unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::UnknownBaselineProfile {
                name: "missing".to_owned(),
            }]
        );
    }

    #[test]
    fn less_aggressive_and_incomparable_profiles_are_both_rejected_against_baseline() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
                       [profiles.gentle.apu]\nfan_off_c = 60\nfan_max_c = 90\n\
                       [profiles.mixed.apu]\nfan_off_c = 50\nfan_max_c = 90\n";
        let document = parse(source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::LessAggressiveThanBaseline {
                    profile: "gentle".to_owned(),
                    order: AggressivenessOrder::LessAggressive,
                },
                SemanticViolation::LessAggressiveThanBaseline {
                    profile: "mixed".to_owned(),
                    order: AggressivenessOrder::Incomparable,
                },
            ]
        );
    }

    #[test]
    fn more_aggressive_and_equal_profiles_are_accepted_against_baseline() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
                       [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n\
                       [profiles.same.apu]\nfan_off_c = 55\nfan_max_c = 85\n";
        let document = parse(source).unwrap();
        assert!(validate(&document, &policy()).is_ok());
    }

    // ---- Policy tests ----------------------------------------------------

    /// The nine `[policy]` fields (design §15, plus this slice's
    /// `boost_profile`/`recovery_valid_samples` amendments) as literal
    /// `key = value` lines, in the documented order, so per-field
    /// missing/wrong-type/boundary cases can swap one line at a time
    /// instead of restating the whole table.
    fn policy_field_lines() -> [(&'static str, &'static str); 9] {
        [
            ("sample_interval_ms", "sample_interval_ms = 1000"),
            ("enter_cpu_percent", "enter_cpu_percent = 20.0"),
            (
                "enter_apu_rise_c_per_second",
                "enter_apu_rise_c_per_second = 4.0",
            ),
            ("minimum_boost_seconds", "minimum_boost_seconds = 5"),
            ("exit_cpu_percent", "exit_cpu_percent = 10.0"),
            ("exit_apu_below_c", "exit_apu_below_c = 65"),
            ("exit_valid_samples", "exit_valid_samples = 3"),
            ("recovery_valid_samples", "recovery_valid_samples = 2"),
            ("boost_profile", "boost_profile = \"boost\""),
        ]
    }

    /// `version`/`baseline_profile`/two profiles (`responsive` baseline,
    /// `boost` at least as aggressive) with no trailing newline, ready for a
    /// caller to append a `[policy]` table.
    fn two_profile_preamble() -> String {
        "version = 1\nbaseline_profile = \"responsive\"\n\
         [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
         [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n"
            .to_owned()
    }

    fn source_with_policy_lines(lines: &[&str]) -> String {
        let mut source = two_profile_preamble();
        source.push_str("[policy]\n");
        for line in lines {
            source.push_str(line);
            source.push('\n');
        }
        source
    }

    /// Builds a `[policy]` table from every documented field, with
    /// `replacements` substituted in for the fields they name (matched on
    /// the text before `=`), validates it, and returns the resulting
    /// violations for the caller to inspect.
    ///
    /// # Panics
    ///
    /// Panics if the resulting document is not valid syntax, or if it
    /// validates successfully (every caller uses this to reach exactly one
    /// or more expected violations).
    fn policy_violations_with_field_lines(replacements: &[&str]) -> Vec<SemanticViolation> {
        let replaced_fields: Vec<&str> = replacements
            .iter()
            .map(|line| line.split('=').next().unwrap().trim())
            .collect();
        let mut lines: Vec<&str> = policy_field_lines()
            .iter()
            .filter(|(name, _)| !replaced_fields.contains(name))
            .map(|(_, line)| *line)
            .collect();
        lines.extend_from_slice(replacements);
        let source = source_with_policy_lines(&lines);
        let document = parse(&source).unwrap();
        validate(&document, &policy())
            .expect_err("test replacement is expected to violate policy semantics")
            .violations()
            .to_vec()
    }

    fn policy_violations_with_field_line(replacement: &str) -> Vec<SemanticViolation> {
        policy_violations_with_field_lines(&[replacement])
    }

    #[test]
    fn full_policy_table_with_every_field_present_validates() {
        let lines: Vec<&str> = policy_field_lines().iter().map(|(_, line)| *line).collect();
        let source = source_with_policy_lines(&lines);
        let document = parse(&source).unwrap();
        assert!(validate(&document, &policy()).is_ok());
    }

    #[test]
    fn each_missing_policy_field_is_reported_individually() {
        let all = policy_field_lines();
        for (skip_index, (field, _)) in all.iter().enumerate() {
            let lines: Vec<&str> = all
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != skip_index)
                .map(|(_, (_, line))| *line)
                .collect();
            let source = source_with_policy_lines(&lines);
            let document = parse(&source).unwrap();
            let violations = validate(&document, &policy()).unwrap_err();
            assert!(
                violations
                    .violations()
                    .contains(&SemanticViolation::MissingKey {
                        path: vec!["policy".to_owned()],
                        key: (*field).to_owned(),
                    }),
                "field {field} unexpectedly not reported missing; source:\n{source}"
            );
        }
    }

    #[test]
    fn unknown_policy_key_is_reported() {
        let mut lines: Vec<&str> = policy_field_lines().iter().map(|(_, line)| *line).collect();
        lines.push("mystery_field = 1");
        let source = source_with_policy_lines(&lines);
        let document = parse(&source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [SemanticViolation::UnknownKey {
                path: vec!["policy".to_owned()],
                key: "mystery_field".to_owned(),
            }]
        );
    }

    #[test]
    fn duplicate_policy_key_is_a_syntax_error() {
        let source = "[policy]\nsample_interval_ms = 1000\nsample_interval_ms = 2000\n";
        let error = parse(source).unwrap_err();
        assert_eq!(
            error.kind,
            SyntaxErrorKind::DuplicateKey("sample_interval_ms".to_owned())
        );
    }

    #[test]
    fn wrong_type_is_reported_for_every_policy_field() {
        let cases: [(&str, &str, ValueKind); 9] = [
            (
                "sample_interval_ms",
                "sample_interval_ms = \"soon\"",
                ValueKind::Integer,
            ),
            (
                "enter_cpu_percent",
                "enter_cpu_percent = 20",
                ValueKind::Float,
            ),
            (
                "enter_apu_rise_c_per_second",
                "enter_apu_rise_c_per_second = 4",
                ValueKind::Float,
            ),
            (
                "minimum_boost_seconds",
                "minimum_boost_seconds = 5.0",
                ValueKind::Integer,
            ),
            (
                "exit_cpu_percent",
                "exit_cpu_percent = 10",
                ValueKind::Float,
            ),
            (
                "exit_apu_below_c",
                "exit_apu_below_c = 65.0",
                ValueKind::Integer,
            ),
            (
                "exit_valid_samples",
                "exit_valid_samples = \"three\"",
                ValueKind::Integer,
            ),
            (
                "recovery_valid_samples",
                "recovery_valid_samples = \"two\"",
                ValueKind::Integer,
            ),
            ("boost_profile", "boost_profile = 1", ValueKind::String),
        ];
        for (field, bad_line, expected_kind) in cases {
            let violations = policy_violations_with_field_line(bad_line);
            assert!(
                violations.iter().any(|violation| matches!(
                    violation,
                    SemanticViolation::WrongType { path, key, expected, .. }
                        if path == &vec!["policy".to_owned()] && key == field && *expected == expected_kind
                )),
                "field {field}: {violations:?}"
            );
        }
    }

    #[test]
    fn sample_interval_ms_zero_is_rejected() {
        let violations = policy_violations_with_field_line("sample_interval_ms = 0");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "sample_interval_ms",
                value: 0,
            })
        );
    }

    #[test]
    fn sample_interval_ms_negative_is_rejected() {
        let violations = policy_violations_with_field_line("sample_interval_ms = -1");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "sample_interval_ms",
                value: -1,
            })
        );
    }

    #[test]
    fn sample_interval_ms_overflowing_nanosecond_representation_is_rejected() {
        let violations =
            policy_violations_with_field_line("sample_interval_ms = 9223372036854775807");
        assert!(
            violations.contains(&SemanticViolation::PolicyDurationOverflow {
                field: "sample_interval_ms",
            })
        );
    }

    #[test]
    fn minimum_boost_seconds_zero_is_rejected() {
        let violations = policy_violations_with_field_line("minimum_boost_seconds = 0");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "minimum_boost_seconds",
                value: 0,
            })
        );
    }

    #[test]
    fn minimum_boost_seconds_negative_is_rejected() {
        let violations = policy_violations_with_field_line("minimum_boost_seconds = -5");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "minimum_boost_seconds",
                value: -5,
            })
        );
    }

    #[test]
    fn minimum_boost_seconds_overflowing_nanosecond_representation_is_rejected() {
        let violations =
            policy_violations_with_field_line("minimum_boost_seconds = 9223372036854775807");
        assert!(
            violations.contains(&SemanticViolation::PolicyDurationOverflow {
                field: "minimum_boost_seconds",
            })
        );
    }

    #[test]
    fn exit_valid_samples_zero_is_rejected() {
        let violations = policy_violations_with_field_line("exit_valid_samples = 0");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "exit_valid_samples",
                value: 0,
            })
        );
    }

    #[test]
    fn exit_valid_samples_negative_is_rejected() {
        let violations = policy_violations_with_field_line("exit_valid_samples = -3");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "exit_valid_samples",
                value: -3,
            })
        );
    }

    #[test]
    fn exit_valid_samples_overflowing_u32_is_rejected() {
        let violations = policy_violations_with_field_line("exit_valid_samples = 4294967296");
        assert!(
            violations.contains(&SemanticViolation::PolicyIntegerOverflow {
                field: "exit_valid_samples",
                value: 4_294_967_296,
            })
        );
    }

    #[test]
    fn recovery_valid_samples_zero_is_rejected() {
        let violations = policy_violations_with_field_line("recovery_valid_samples = 0");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "recovery_valid_samples",
                value: 0,
            })
        );
    }

    #[test]
    fn recovery_valid_samples_negative_is_rejected() {
        let violations = policy_violations_with_field_line("recovery_valid_samples = -2");
        assert!(
            violations.contains(&SemanticViolation::PolicyNonPositiveValue {
                field: "recovery_valid_samples",
                value: -2,
            })
        );
    }

    #[test]
    fn recovery_valid_samples_overflowing_u32_is_rejected() {
        let violations = policy_violations_with_field_line("recovery_valid_samples = 4294967296");
        assert!(
            violations.contains(&SemanticViolation::PolicyIntegerOverflow {
                field: "recovery_valid_samples",
                value: 4_294_967_296,
            })
        );
    }

    #[test]
    fn enter_and_exit_cpu_percent_reject_out_of_range_values() {
        for (field, line) in [
            ("enter_cpu_percent", "enter_cpu_percent = -1.0"),
            ("enter_cpu_percent", "enter_cpu_percent = 101.0"),
            ("exit_cpu_percent", "exit_cpu_percent = -1.0"),
            ("exit_cpu_percent", "exit_cpu_percent = 101.0"),
        ] {
            let violations = policy_violations_with_field_line(line);
            assert!(
                violations.contains(&SemanticViolation::PolicyInvalidPercent {
                    field,
                    error: CpuUtilizationError::OutOfRange,
                }),
                "{line}: {violations:?}"
            );
        }
    }

    #[test]
    fn enter_and_exit_cpu_percent_reject_a_non_finite_value_reachable_through_an_overflowing_literal()
     {
        // The parser's own grammar has no `nan`/`inf` spelling (module doc),
        // but a huge plain decimal literal is syntactically valid and
        // overflows `f64::from_str` to infinity, so semantic validation
        // still must not trust "syntactically a float" as "finite".
        let huge = format!("enter_cpu_percent = {}.0", "9".repeat(400));
        let violations = policy_violations_with_field_line(&huge);
        assert!(
            violations.contains(&SemanticViolation::PolicyInvalidPercent {
                field: "enter_cpu_percent",
                error: CpuUtilizationError::NonFinite,
            })
        );
    }

    #[test]
    fn parser_accepts_an_overflowing_decimal_literal_as_an_infinite_float() {
        let source = format!("x = {}.0\n", "9".repeat(400));
        let document = parse(&source).unwrap();
        assert_eq!(
            document.root().get("x"),
            Some(&Node::Value(Value::Float(f64::INFINITY)))
        );
    }

    #[test]
    fn enter_apu_rise_zero_is_rejected() {
        let violations = policy_violations_with_field_line("enter_apu_rise_c_per_second = 0.0");
        assert!(
            violations.contains(&SemanticViolation::PolicyRiseThresholdNotPositive { value: 0.0 })
        );
    }

    #[test]
    fn enter_apu_rise_negative_is_rejected() {
        let violations = policy_violations_with_field_line("enter_apu_rise_c_per_second = -1.0");
        assert!(
            violations.contains(&SemanticViolation::PolicyRiseThresholdNotPositive { value: -1.0 })
        );
    }

    #[test]
    fn enter_apu_rise_non_finite_is_rejected() {
        let huge = format!("enter_apu_rise_c_per_second = {}.0", "9".repeat(400));
        let violations = policy_violations_with_field_line(&huge);
        assert!(
            violations.contains(&SemanticViolation::PolicyRiseThresholdNotFinite {
                value: f64::INFINITY,
            })
        );
    }

    // ---- enter_apu_rise_c_per_second exact-millidegree rule (Phase 4
    // Slice 4.3): the reducer compares this threshold against
    // `crate::sampler::ApuTemperatureRise`'s exact integer
    // millidegree/nanosecond fields, so the configured value must convert
    // to a whole number of millidegrees per second with no float rounding.

    #[test]
    fn enter_apu_rise_non_exact_millidegrees_is_rejected() {
        // 0.0001 * 1000 = 0.1, not a whole number of millidegrees per
        // second.
        let violations = policy_violations_with_field_line("enter_apu_rise_c_per_second = 0.0001");
        assert!(
            violations.contains(
                &SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees { value: 0.0001 }
            ),
            "{violations:?}"
        );
    }

    #[test]
    fn enter_apu_rise_non_exact_spelling_is_rejected() {
        // 4.001 * 1000 = 4001.0000000000005 in IEEE 754 double precision --
        // not an exact integer -- so this "looks like" a whole millidegree
        // count but is not one.
        let violations = policy_violations_with_field_line("enter_apu_rise_c_per_second = 4.001");
        assert!(
            violations.contains(
                &SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees { value: 4.001 }
            ),
            "{violations:?}"
        );
    }

    #[test]
    fn enter_apu_rise_overflowing_millidegrees_conversion_is_rejected() {
        // Finite, strictly positive, and syntactically "whole" once scaled,
        // but 1_000_000_000_000_000_000.0 (1e18) * 1000 = 1e21 does not fit
        // i64: the saturating cast clamps to i64::MAX, whose f64 round-trip
        // does not equal 1e21, so this is caught rather than silently
        // accepted as a wildly wrong threshold. This module's grammar has no
        // scientific-notation float spelling (`parse_rejects_malformed_numbers`
        // proves `"1e10"` is `InvalidNumber`), so the plain-decimal spelling
        // is used here, mirroring this file's other overflowing-literal
        // tests.
        let value = 1_000_000_000_000_000_000.0_f64;
        let violations = policy_violations_with_field_line(
            "enter_apu_rise_c_per_second = 1000000000000000000.0",
        );
        assert!(
            violations
                .contains(&SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees { value }),
            "{violations:?}"
        );
    }

    #[test]
    fn enter_apu_rise_exact_values_validate_and_derive_millidegrees() {
        for (degrees, expected_millidegrees) in [
            (4.0_f64, 4_000_i64),
            (0.1, 100),
            (5.5, 5_500),
            (1_234_567.891, 1_234_567_891),
        ] {
            let line = format!("enter_apu_rise_c_per_second = {degrees:?}");
            let lines: Vec<&str> = policy_field_lines()
                .iter()
                .map(|(name, default_line)| {
                    if *name == "enter_apu_rise_c_per_second" {
                        line.as_str()
                    } else {
                        *default_line
                    }
                })
                .collect();
            let source = source_with_policy_lines(&lines);
            let document = parse(&source).unwrap();
            let configuration = validate(&document, &policy())
                .unwrap_or_else(|error| panic!("{degrees} unexpectedly invalid: {error}"));
            let policy_config = configuration.policy().expect("policy present");
            assert_eq!(
                policy_config.enter_apu_rise_c_per_second().to_bits(),
                degrees.to_bits(),
                "degrees mismatch for {degrees}"
            );
            assert_eq!(
                policy_config.enter_apu_rise_millidegrees_per_second(),
                expected_millidegrees,
                "millidegrees mismatch for {degrees}"
            );
        }
    }

    #[test]
    fn exit_apu_below_c_below_absolute_zero_is_rejected() {
        let violations = policy_violations_with_field_line("exit_apu_below_c = -1000");
        assert!(
            violations.contains(&SemanticViolation::PolicyInvalidCelsius {
                field: "exit_apu_below_c",
                error: TemperatureError::BelowAbsoluteZero,
            })
        );
    }

    #[test]
    fn exit_apu_below_c_integer_overflow_is_rejected() {
        let violations = policy_violations_with_field_line("exit_apu_below_c = 99999999999");
        assert!(
            violations.contains(&SemanticViolation::PolicyIntegerOverflow {
                field: "exit_apu_below_c",
                value: 99_999_999_999,
            })
        );
    }

    #[test]
    fn boost_profile_unknown_name_is_rejected() {
        let violations = policy_violations_with_field_line("boost_profile = \"nonexistent\"");
        assert!(
            violations.contains(&SemanticViolation::UnknownBoostProfile {
                name: "nonexistent".to_owned(),
            })
        );
    }

    #[test]
    fn boost_profile_referencing_a_less_aggressive_profile_surfaces_the_aggressiveness_violation() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
                       [profiles.gentle.apu]\nfan_off_c = 60\nfan_max_c = 90\n\
                       [policy]\n\
                       sample_interval_ms = 1000\n\
                       enter_cpu_percent = 20.0\n\
                       enter_apu_rise_c_per_second = 4.0\n\
                       minimum_boost_seconds = 5\n\
                       exit_cpu_percent = 10.0\n\
                       exit_apu_below_c = 65\n\
                       exit_valid_samples = 3\n\
                       recovery_valid_samples = 2\n\
                       boost_profile = \"gentle\"\n";
        let document = parse(source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert!(
            violations
                .violations()
                .contains(&SemanticViolation::LessAggressiveThanBaseline {
                    profile: "gentle".to_owned(),
                    order: AggressivenessOrder::LessAggressive,
                })
        );
    }

    #[test]
    fn boost_profile_may_name_the_baseline_profile_itself() {
        let source = "version = 1\nbaseline_profile = \"responsive\"\n\
                       [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
                       [policy]\n\
                       sample_interval_ms = 1000\n\
                       enter_cpu_percent = 20.0\n\
                       enter_apu_rise_c_per_second = 4.0\n\
                       minimum_boost_seconds = 5\n\
                       exit_cpu_percent = 10.0\n\
                       exit_apu_below_c = 65\n\
                       exit_valid_samples = 3\n\
                       recovery_valid_samples = 2\n\
                       boost_profile = \"responsive\"\n";
        let document = parse(source).unwrap();
        let configuration = validate(&document, &policy()).unwrap();
        let policy_config = configuration.policy().expect("policy present");
        assert_eq!(policy_config.boost_profile_name(), "responsive");
        assert_eq!(policy_config.baseline_profile_name(), "responsive");
    }

    #[test]
    fn exit_cpu_percent_must_be_strictly_below_enter_cpu_percent() {
        for (exit_line, enter_line) in [
            ("exit_cpu_percent = 20.0", "enter_cpu_percent = 20.0"),
            ("exit_cpu_percent = 25.0", "enter_cpu_percent = 20.0"),
        ] {
            let violations = policy_violations_with_field_lines(&[exit_line, enter_line]);
            assert!(
                violations.iter().any(|violation| matches!(
                    violation,
                    SemanticViolation::PolicyExitCpuPercentNotBelowEnter { .. }
                )),
                "{exit_line} / {enter_line}: {violations:?}"
            );
        }
    }

    #[test]
    fn exit_apu_below_c_must_be_strictly_below_the_boost_profiles_fan_max() {
        for value in [80, 85] {
            let line = format!("exit_apu_below_c = {value}");
            let violations = policy_violations_with_field_line(&line);
            assert!(
                violations.iter().any(|violation| matches!(
                    violation,
                    SemanticViolation::PolicyExitApuBelowNotBelowBoostFanMax { .. }
                )),
                "{value}: {violations:?}"
            );
        }
    }

    #[test]
    fn cli_reports_a_policy_semantic_violation_as_invalid_config_semantics() {
        let policy = policy();
        let mut output = Vec::new();
        let source = responsive_boost_example_source()
            .replace("sample_interval_ms = 1000", "sample_interval_ms = 0");
        let read = move |_: &str| Ok(source.clone());
        let result = run_cli(["validate", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::InvalidConfigSemantics);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("sample_interval_ms")
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the stable-message case table is clearest in one list"
    )]
    fn semantic_violations_have_stable_display_messages() {
        let cases = [
            (
                SemanticViolation::MissingKey {
                    path: vec!["profiles".to_owned(), "x".to_owned()],
                    key: "apu".to_owned(),
                },
                "missing required key `profiles.x.apu`",
            ),
            (
                SemanticViolation::UnknownKey {
                    path: vec![],
                    key: "mystery".to_owned(),
                },
                "unknown key `mystery`",
            ),
            (
                SemanticViolation::WrongType {
                    path: vec![],
                    key: "version".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::String,
                },
                "key `version` must be a integer, found a string",
            ),
            (
                SemanticViolation::WrongType {
                    path: vec!["profiles".to_owned(), "x".to_owned(), "apu".to_owned()],
                    key: "fan_off_c".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::Float,
                },
                "key `profiles.x.apu.fan_off_c` must be a integer, found a float",
            ),
            (
                SemanticViolation::WrongType {
                    path: vec!["profiles".to_owned(), "x".to_owned(), "apu".to_owned()],
                    key: "fan_max_c".to_owned(),
                    expected: ValueKind::Integer,
                    found: ValueKind::Table,
                },
                "key `profiles.x.apu.fan_max_c` must be a integer, found a table",
            ),
            (
                SemanticViolation::UnsupportedSchemaVersion {
                    found: 2,
                    supported: 1,
                },
                "unsupported schema version 2 (supported: 1)",
            ),
            (
                SemanticViolation::UnsupportedProfileSensor {
                    profile: "x".to_owned(),
                    sensor: "gpu".to_owned(),
                },
                "profile `x` targets unsupported sensor `gpu` (only `apu` is supported)",
            ),
            (
                SemanticViolation::IntegerOverflow {
                    profile: "x".to_owned(),
                    field: "fan_off_c",
                    value: 99_999_999_999,
                },
                "profile `x` field `fan_off_c` value 99999999999 does not fit \
                 the platform's integer temperature range",
            ),
            (
                SemanticViolation::InvalidCelsius {
                    profile: "x".to_owned(),
                    field: "fan_off_c",
                    error: TemperatureError::BelowAbsoluteZero,
                },
                "profile `x` field `fan_off_c` is invalid: temperature is below absolute zero",
            ),
            (
                SemanticViolation::EndpointsNotOrdered {
                    profile: "x".to_owned(),
                    error: ProfileError::EndpointsNotOrdered {
                        fan_off: celsius(70),
                        fan_max: celsius(70),
                    },
                },
                "profile `x` is invalid: fan_off 70 °C must be strictly less than fan_max 70 °C",
            ),
            (
                SemanticViolation::NoProfilesDefined,
                "no profiles are defined",
            ),
            (
                SemanticViolation::UnknownBaselineProfile {
                    name: "x".to_owned(),
                },
                "baseline_profile `x` does not name a defined profile",
            ),
            (
                SemanticViolation::LessAggressiveThanBaseline {
                    profile: "x".to_owned(),
                    order: AggressivenessOrder::LessAggressive,
                },
                "profile `x` is not at least as aggressive as the baseline (LessAggressive)",
            ),
            (
                SemanticViolation::UnsupportedStopBehavior {
                    found: "shutdown".to_owned(),
                },
                "unsupported stop_behavior `shutdown` (supported: `baseline`)",
            ),
            (
                SemanticViolation::UnknownBoostProfile {
                    name: "x".to_owned(),
                },
                "policy.boost_profile `x` does not name a defined profile",
            ),
            (
                SemanticViolation::PolicyNonPositiveValue {
                    field: "sample_interval_ms",
                    value: 0,
                },
                "policy field `sample_interval_ms` value 0 must be strictly positive",
            ),
            (
                SemanticViolation::PolicyIntegerOverflow {
                    field: "exit_valid_samples",
                    value: 99_999_999_999,
                },
                "policy field `exit_valid_samples` value 99999999999 does not fit its required range",
            ),
            (
                SemanticViolation::PolicyDurationOverflow {
                    field: "sample_interval_ms",
                },
                "policy field `sample_interval_ms` cannot be represented in the sampler's \
                 nanosecond arithmetic",
            ),
            (
                SemanticViolation::PolicyInvalidCelsius {
                    field: "exit_apu_below_c",
                    error: TemperatureError::BelowAbsoluteZero,
                },
                "policy field `exit_apu_below_c` is invalid: temperature is below absolute zero",
            ),
            (
                SemanticViolation::PolicyInvalidPercent {
                    field: "enter_cpu_percent",
                    error: CpuUtilizationError::OutOfRange,
                },
                "policy field `enter_cpu_percent` is invalid: CPU utilization must be \
                 between 0% and 100%",
            ),
            (
                SemanticViolation::PolicyRiseThresholdNotFinite {
                    value: f64::INFINITY,
                },
                "policy.enter_apu_rise_c_per_second inf must be finite",
            ),
            (
                SemanticViolation::PolicyRiseThresholdNotPositive { value: 0.0 },
                "policy.enter_apu_rise_c_per_second 0 must be strictly positive",
            ),
            (
                SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees { value: 4.001 },
                "policy.enter_apu_rise_c_per_second 4.001 must convert to a whole number of \
                 millidegrees per second (value * 1000 must be an exact integer)",
            ),
            (
                SemanticViolation::PolicyExitCpuPercentNotBelowEnter {
                    exit: CpuUtilization::new(20.0).unwrap(),
                    enter: CpuUtilization::new(20.0).unwrap(),
                },
                "policy.exit_cpu_percent 20% must be strictly below policy.enter_cpu_percent 20%",
            ),
            (
                SemanticViolation::PolicyExitApuBelowNotBelowBoostFanMax {
                    exit_apu_below_c: celsius(80),
                    boost_fan_max: celsius(80),
                },
                "policy.exit_apu_below_c 80 °C must be strictly below the boost profile's \
                 fan_max 80 °C",
            ),
        ];
        for (violation, expected) in cases {
            assert_eq!(violation.to_string(), expected);
        }

        let policy_for_rejection = ProfilePolicy::new(
            SensorIndex::new(3).unwrap(),
            EndpointBounds::new(celsius(40), celsius(75)).unwrap(),
            EndpointBounds::new(celsius(60), celsius(95)).unwrap(),
        );
        let rejection = Profile::new(SensorIndex::new(3).unwrap(), celsius(30), celsius(96))
            .unwrap()
            .validate_against_policy(&policy_for_rejection, SENTINEL_HOST_WARNING)
            .unwrap_err();
        let policy_violation = SemanticViolation::PolicyRejection {
            profile: "x".to_owned(),
            rejection,
        };
        assert!(
            policy_violation
                .to_string()
                .starts_with("profile `x` violates platform policy: ")
        );
    }

    #[test]
    fn golden_test_multiple_violations_are_collected_in_a_stable_order() {
        let source = "version = 2\n\
                       extra_key = 1\n\
                       \n\
                       [profiles.responsive.apu]\n\
                       fan_off_c = 90\n\
                       fan_max_c = 80\n\
                       \n\
                       [profiles.responsive.gpu]\n\
                       fan_off_c = 1\n\
                       fan_max_c = 2\n";
        let document = parse(source).unwrap();
        let violations = validate(&document, &policy()).unwrap_err();
        assert_eq!(
            violations.violations(),
            [
                SemanticViolation::UnsupportedSchemaVersion {
                    found: 2,
                    supported: 1,
                },
                SemanticViolation::MissingKey {
                    path: vec![],
                    key: "baseline_profile".to_owned(),
                },
                SemanticViolation::UnknownKey {
                    path: vec![],
                    key: "extra_key".to_owned(),
                },
                SemanticViolation::UnsupportedProfileSensor {
                    profile: "responsive".to_owned(),
                    sensor: "gpu".to_owned(),
                },
                SemanticViolation::EndpointsNotOrdered {
                    profile: "responsive".to_owned(),
                    error: ProfileError::EndpointsNotOrdered {
                        fan_off: celsius(90),
                        fan_max: celsius(80),
                    },
                },
            ]
        );
        assert_eq!(
            violations.to_string(),
            "invalid configuration: unsupported schema version 2 (supported: 1); \
             missing required key `baseline_profile`; unknown key `extra_key`; \
             profile `responsive` targets unsupported sensor `gpu` (only `apu` is supported); \
             profile `responsive` is invalid: fan_off 90 °C must be strictly less than fan_max 80 °C"
        );
    }

    #[test]
    fn load_maps_syntax_and_semantic_errors_through_config_error() {
        let syntax = load("version = \n", &policy()).unwrap_err();
        assert!(matches!(syntax, ConfigError::Syntax(_)));
        assert!(syntax.to_string().starts_with("syntax error at line 1"));

        let semantic = load("version = 2\n", &policy()).unwrap_err();
        assert!(matches!(semantic, ConfigError::Semantic(_)));
        assert!(semantic.to_string().starts_with("invalid configuration: "));

        assert!(load(minimal_source(), &policy()).is_ok());
    }

    // ---- CLI tests ----------------------------------------------------

    fn never_read(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before any filesystem access")
    }

    #[test]
    fn argument_validation_completes_before_any_filesystem_access() {
        for args in [
            vec![],
            vec!["profiles"],
            vec!["validate"],
            vec!["profiles", "--config"],
            vec!["profiles", "FILE"],
            vec!["profiles", "--wrong", "FILE"],
            vec!["bogus", "--config", "FILE"],
            vec!["validate", "--config", "FILE", "extra"],
        ] {
            let mut output = Vec::new();
            let policy = policy();
            let result = run_cli(args.clone(), never_read, &policy, &mut output);
            assert_eq!(result, ExitCode::Usage, "args {args:?}");
            assert_eq!(
                output,
                b"usage: framework-fanctl profiles --config FILE\n       \
                  framework-fanctl validate --config FILE\n"
            );
        }
    }

    #[test]
    fn read_config_errors_map_to_permission_or_transport() {
        let policy = policy();

        let mut output = Vec::new();
        let permission_denied = |_: &str| Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let result = run_cli(
            ["validate", "--config", "FILE"],
            permission_denied,
            &policy,
            &mut output,
        );
        assert_eq!(result, ExitCode::Permission);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("failed to read configuration")
        );

        let mut output = Vec::new();
        let not_found = |_: &str| Err(io::Error::from(io::ErrorKind::NotFound));
        let result = run_cli(
            ["validate", "--config", "FILE"],
            not_found,
            &policy,
            &mut output,
        );
        assert_eq!(result, ExitCode::Transport);
    }

    #[test]
    fn syntax_error_maps_to_invalid_config_syntax() {
        let policy = policy();
        let mut output = Vec::new();
        let read = |_: &str| Ok("version = \n".to_owned());
        let result = run_cli(["validate", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::InvalidConfigSyntax);
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("line 1"));
        assert!(text.contains("expected a value"));
    }

    #[test]
    fn semantic_error_maps_to_invalid_config_semantics_unless_schema_is_unsupported() {
        let policy = policy();

        let mut output = Vec::new();
        let read = |_: &str| Ok("version = 1\n".to_owned());
        let result = run_cli(["validate", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::InvalidConfigSemantics);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("baseline_profile")
        );

        let mut output = Vec::new();
        let read = |_: &str| Ok("version = 2\n".to_owned());
        let result = run_cli(["validate", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::UnsupportedConfigSchema);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("unsupported schema version")
        );
    }

    #[test]
    fn successful_validate_reports_success() {
        let policy = policy();
        let mut output = Vec::new();
        let read = |_: &str| Ok(minimal_source().to_owned());
        let result = run_cli(["validate", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::Success);
        assert_eq!(
            output,
            b"configuration is valid: schema version 1, 1 profile(s), baseline `responsive`\n"
        );
    }

    #[test]
    fn successful_profiles_lists_every_profile_in_source_order_with_baseline_marker() {
        let policy = policy();
        let mut output = Vec::new();
        let read = |_: &str| Ok(responsive_boost_example_source().to_owned());
        let result = run_cli(["profiles", "--config", "FILE"], read, &policy, &mut output);
        assert_eq!(result, ExitCode::Success);
        assert_eq!(
            output,
            b"responsive (baseline): sensor 3: fan_off=55 \xc2\xb0C, fan_max=85 \xc2\xb0C\n\
              boost: sensor 3: fan_off=50 \xc2\xb0C, fan_max=80 \xc2\xb0C\n"
        );
    }

    struct FailingWriter {
        kind: io::ErrorKind,
    }

    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.kind))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_is_graceful_for_usage_and_success_paths() {
        let policy = policy();
        let mut writer = FailingWriter {
            kind: io::ErrorKind::BrokenPipe,
        };
        assert!(writer.flush().is_ok());
        assert_eq!(
            run_cli(Vec::<&str>::new(), never_read, &policy, &mut writer),
            ExitCode::Success
        );

        let read = |_: &str| Ok(minimal_source().to_owned());
        let mut writer = FailingWriter {
            kind: io::ErrorKind::BrokenPipe,
        };
        assert_eq!(
            run_cli(["validate", "--config", "FILE"], read, &policy, &mut writer),
            ExitCode::Success
        );
    }

    #[test]
    fn other_write_failures_are_presentation_failures() {
        let policy = policy();
        let read = |_: &str| Ok(minimal_source().to_owned());
        let mut writer = FailingWriter {
            kind: io::ErrorKind::Other,
        };
        assert_eq!(
            run_cli(["validate", "--config", "FILE"], read, &policy, &mut writer),
            ExitCode::Presentation
        );
    }

    #[test]
    fn config_error_display_and_exit_code_constants_are_stable() {
        assert_eq!(ExitCode::InvalidConfigSyntax.get(), 9);
        assert_eq!(ExitCode::InvalidConfigSemantics.get(), 10);
        assert_eq!(ExitCode::UnsupportedConfigSchema.get(), 11);
    }
}
