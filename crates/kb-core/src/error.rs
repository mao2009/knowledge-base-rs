//! Stable machine-readable error classes.
//!
//! Consumers (CI, agents, wrapper scripts) must key on these names instead of
//! grepping human-readable messages. Every classification is derived from a
//! typed error value with an exhaustive match, never from message text, so a
//! new error variant fails compilation until it is classified explicitly.

use serde::Serialize;

use crate::contract::ContractError;
use crate::loader::LoadError;

/// Documented `outcome` vocabulary (`passed` | `knowledge_violation` | `error`).
///
/// Reports emit `passed`, `knowledge_violation`, or `error` (unverifiable);
/// error envelopes emit `error`.
pub const OUTCOMES: &[&str] = &["passed", "knowledge_violation", "error"];

/// What kind of outcome a command produced.
///
/// The names are part of the CLI JSON contract (`error.kind`, `error_kind`,
/// `outcome`) and must stay stable once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// The command completed and nothing failed.
    Success,
    /// The knowledge base is readable but violates a KB rule (KB001–KB014).
    KnowledgeViolation,
    /// The contract file could not be read (missing, unreadable, ...).
    ContractReadError,
    /// The contract file is not valid TOML.
    ContractSyntaxError,
    /// The contract parsed but its content is not a usable contract
    /// (unsupported schema version, no kinds, reserved fields, ...).
    ContractSemanticError,
    /// An operating-system / filesystem level failure.
    IoError,
    /// A command could not execute as requested (unknown id, invalid
    /// transition, store conflict, ...).
    ExecutionError,
    /// The invocation itself was malformed.
    UsageError,
}

impl ErrorClass {
    /// Stable snake_case name (mirrors the serde representation).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::KnowledgeViolation => "knowledge_violation",
            Self::ContractReadError => "contract_read_error",
            Self::ContractSyntaxError => "contract_syntax_error",
            Self::ContractSemanticError => "contract_semantic_error",
            Self::IoError => "io_error",
            Self::ExecutionError => "execution_error",
            Self::UsageError => "usage_error",
        }
    }

    /// `outcome` vocabulary emitted by reports and error envelopes:
    /// `passed` | `knowledge_violation` | `error`.
    ///
    /// Exhaustive on purpose: a new variant must be assigned an outcome.
    pub const fn outcome(self) -> &'static str {
        match self {
            Self::Success => "passed",
            Self::KnowledgeViolation => "knowledge_violation",
            Self::ContractReadError
            | Self::ContractSyntaxError
            | Self::ContractSemanticError
            | Self::IoError
            | Self::ExecutionError
            | Self::UsageError => "error",
        }
    }

    /// Read errors are I/O, malformed TOML is syntax, and everything the
    /// contract checks about itself is semantic.
    pub fn from_contract_error(error: &ContractError) -> Self {
        match error {
            ContractError::Io { .. } => Self::ContractReadError,
            ContractError::Parse { .. } => Self::ContractSyntaxError,
            ContractError::SchemaVersion { .. } | ContractError::Invalid(_) => {
                Self::ContractSemanticError
            }
        }
    }

    /// Load errors that abort a command are I/O failures; per-file parse
    /// failures are routed into the report as knowledge diagnostics
    /// (KB001/KB009/KB013), so they classify as knowledge violations.
    ///
    /// `Rejected` is a fail-closed access refusal (symlink, oversize,
    /// non-regular file): the file cannot be read as knowledge, so it is
    /// grouped with I/O rather than treated as a knowledge claim.
    pub fn from_load_error(error: &LoadError) -> Self {
        match error {
            LoadError::Io { .. } | LoadError::Walk { .. } | LoadError::Rejected { .. } => {
                Self::IoError
            }
            LoadError::Entry { .. } | LoadError::Yaml { .. } => Self::KnowledgeViolation,
        }
    }

    /// Sorted, de-duplicated classes for load errors folded into a report.
    pub fn load_error_kinds<'a>(errors: impl IntoIterator<Item = &'a LoadError>) -> Vec<Self> {
        let mut kinds: Vec<Self> = errors.into_iter().map(Self::from_load_error).collect();
        kinds.sort_by_key(|kind| kind.as_str());
        kinds.dedup();
        kinds
    }

    /// A validation report either passed or recorded knowledge violations.
    pub fn from_validation(passed: bool) -> Self {
        if passed {
            Self::Success
        } else {
            Self::KnowledgeViolation
        }
    }

    /// Outcome for a validation report (`validate` / `verify-answers`).
    ///
    /// A report that folded in any load error is unverifiable: some content
    /// was never readable or parsable, so neither a clean pass nor a KB rule
    /// violation can be trusted. `error` is the existing "cannot verify"
    /// outcome and wins over `passed` and over KB diagnostics; the report
    /// still carries every diagnostic and every `error_kinds` entry.
    ///
    /// This is a verdict, not an exit code: reports keep exiting 0 (clean)
    /// or 1 (violation or unverifiable), while error envelopes exit 2. So
    /// `outcome == "error"` can legitimately come with exit code 1.
    pub fn report_outcome(passed: bool, error_kinds: &[Self]) -> &'static str {
        if !error_kinds.is_empty() {
            // `IoError` is a representative unverifiable class; only its
            // outcome ("error") is used here, never its name.
            return Self::IoError.outcome();
        }
        Self::from_validation(passed).outcome()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::ContractError;
    use crate::loader::LoadError;

    fn contract_io() -> ContractError {
        ContractError::Io {
            path: "knowledge-contract.toml".to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        }
    }

    fn contract_parse() -> ContractError {
        let err = toml::from_str::<KnowledgeContract>("not = [toml").unwrap_err();
        ContractError::Parse {
            path: "knowledge-contract.toml".to_string(),
            source: err,
        }
    }

    use crate::contract::KnowledgeContract;

    #[test]
    fn contract_errors_map_to_contract_classes() {
        assert_eq!(
            ErrorClass::from_contract_error(&contract_io()),
            ErrorClass::ContractReadError
        );
        assert_eq!(
            ErrorClass::from_contract_error(&contract_parse()),
            ErrorClass::ContractSyntaxError
        );
        assert_eq!(
            ErrorClass::from_contract_error(&ContractError::SchemaVersion { found: 99 }),
            ErrorClass::ContractSemanticError
        );
        assert_eq!(
            ErrorClass::from_contract_error(&ContractError::Invalid("x".to_string())),
            ErrorClass::ContractSemanticError
        );
    }

    #[test]
    fn load_errors_map_to_io_or_knowledge_classes() {
        let io = LoadError::Io {
            path: "knowledge/A.md".to_string(),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        assert_eq!(ErrorClass::from_load_error(&io), ErrorClass::IoError);
        let walk = LoadError::Walk {
            path: "knowledge".to_string(),
        };
        assert_eq!(ErrorClass::from_load_error(&walk), ErrorClass::IoError);
        let rejected = LoadError::Rejected {
            path: "knowledge/LINK.md".to_string(),
            reason: "symlink entries are refused".to_string(),
        };
        assert_eq!(ErrorClass::from_load_error(&rejected), ErrorClass::IoError);
        let entry = LoadError::Entry {
            path: "knowledge/BAD.md".to_string(),
            source: crate::entry::EntryError::MissingFrontMatter,
        };
        assert_eq!(
            ErrorClass::from_load_error(&entry),
            ErrorClass::KnowledgeViolation
        );
        let yaml = LoadError::Yaml {
            path: "qa/BAD.yaml".to_string(),
            source: serde_yaml::from_str::<crate::qa::QaCase>("{{{bad").unwrap_err(),
        };
        assert_eq!(
            ErrorClass::from_load_error(&yaml),
            ErrorClass::KnowledgeViolation
        );
    }

    #[test]
    fn validation_outcome_maps_to_success_or_violation() {
        assert_eq!(ErrorClass::from_validation(true), ErrorClass::Success);
        assert_eq!(
            ErrorClass::from_validation(false),
            ErrorClass::KnowledgeViolation
        );
    }

    #[test]
    fn report_outcome_marks_load_errors_as_unverifiable() {
        // No load errors: the plain pass / violation verdict.
        assert_eq!(ErrorClass::report_outcome(true, &[]), "passed");
        assert_eq!(
            ErrorClass::report_outcome(false, &[]),
            "knowledge_violation"
        );
        // Any folded load error wins, even a "passed" report or one that
        // also carries rule violations, and whatever the error class is.
        for kinds in [
            vec![ErrorClass::IoError],
            vec![ErrorClass::KnowledgeViolation],
            vec![ErrorClass::IoError, ErrorClass::KnowledgeViolation],
        ] {
            assert_eq!(ErrorClass::report_outcome(true, &kinds), "error");
            assert_eq!(ErrorClass::report_outcome(false, &kinds), "error");
        }
    }

    #[test]
    fn documented_outcome_vocabulary_matches_emitted_values() {
        // The vocabulary documented in README must be exactly what the
        // classification can emit -- no undocumented value, no dead entry.
        let classes = [
            ErrorClass::Success,
            ErrorClass::KnowledgeViolation,
            ErrorClass::ContractReadError,
            ErrorClass::ContractSyntaxError,
            ErrorClass::ContractSemanticError,
            ErrorClass::IoError,
            ErrorClass::ExecutionError,
            ErrorClass::UsageError,
        ];
        let emitted: std::collections::BTreeSet<&str> =
            classes.iter().map(|class| class.outcome()).collect();
        let documented: std::collections::BTreeSet<&str> =
            crate::error::OUTCOMES.iter().copied().collect();
        assert_eq!(emitted, documented);
    }

    #[test]
    fn load_error_kinds_are_sorted_and_deduplicated() {
        let io = LoadError::Io {
            path: "knowledge".to_string(),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        let walk = LoadError::Walk {
            path: "qa".to_string(),
        };
        let kinds = ErrorClass::load_error_kinds([&walk, &io, &io]);
        assert_eq!(kinds, vec![ErrorClass::IoError]);
    }

    #[test]
    fn names_match_serialized_representation() {
        for class in [
            ErrorClass::Success,
            ErrorClass::KnowledgeViolation,
            ErrorClass::ContractReadError,
            ErrorClass::ContractSyntaxError,
            ErrorClass::ContractSemanticError,
            ErrorClass::IoError,
            ErrorClass::ExecutionError,
            ErrorClass::UsageError,
        ] {
            assert_eq!(
                serde_json::to_value(class).unwrap(),
                serde_json::Value::String(class.as_str().to_string())
            );
        }
    }
}
