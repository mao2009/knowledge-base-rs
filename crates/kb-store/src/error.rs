//! Stable error type for kb-store operations.

use thiserror::Error;

/// All errors produced by [`crate::Store`] and record parsing.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Record ID outside `^[A-Z0-9][A-Z0-9_-]{1,63}$` (also covers `..`/`/`).
    ///
    /// The payload is a safe descriptor (field name, reason, validated
    /// record id) and never the offending value: rejected values may carry
    /// attacker-influenced free text or secret-like content that must not
    /// be echoed into error strings (KB-R16).
    #[error("invalid id: {0}")]
    InvalidId(String),
    /// `dispute`/`invalidate` of a `verified` record without a reason.
    ///
    /// Revoking a `verified` record requires a non-empty note/reason
    /// (KB-R17); revoking `unverified`/`disputed` records leaves it
    /// optional. The payload is the validated record ID.
    #[error("revoking verified record '{0}' requires a non-empty reason")]
    MissingReason(String),
    /// Path outside the canonical store layout.
    #[error("invalid path: {0}")]
    InvalidPath(String),
    /// `add` with an ID that already exists.
    #[error("record '{0}' already exists")]
    AlreadyExists(String),
    /// Lookup of a missing record ID.
    #[error("record '{0}' not found")]
    NotFound(String),
    /// `--if-generation` mismatch: last-writer-wins is refused.
    #[error("generation conflict for '{id}': expected {expected}, found {actual}")]
    GenerationConflict {
        id: String,
        expected: u64,
        actual: u64,
    },
    /// State-machine violation.
    #[error("invalid transition for '{id}': {from} -> {to}")]
    InvalidTransition {
        id: String,
        from: String,
        to: String,
    },
    /// Content edit refused on a frozen status; correct via a new entry.
    #[error("record '{0}' is '{1}': content is frozen, correct via a new entry + related link")]
    ReadOnlyStatus(String, String),
    /// `verify` without a usable method.
    #[error("verify requires a non-empty method")]
    MissingMethod,
    /// `verify` without evidence IDs.
    #[error("verify requires at least one existing evidence id")]
    MissingEvidence,
    /// `verify` citing an evidence ID that does not exist.
    #[error("evidence id '{0}' does not exist")]
    UnknownEvidence(String),
    /// `verify` citing evidence that is revoked (`invalidated`/`superseded`):
    /// revoked records cannot ground a current verification.
    #[error("evidence id '{0}' is revoked and cannot ground verification")]
    RevokedEvidence(String),
    /// `verify` citing evidence that is `disputed`: a record under dispute
    /// cannot ground a *new* verification (re-verify after the dispute
    /// resolves). `unverified` evidence stays allowed.
    #[error("evidence id '{0}' is disputed and cannot ground a new verification")]
    DisputedEvidence(String),
    /// Self-claim promotion refused (spec: AI self-report alone never verifies).
    #[error("self-claim promotion refused: {0}")]
    SelfClaim(String),
    /// Unknown `schema_version`: fail closed (expected 1).
    #[error("unknown schema_version {0}: fail-closed (expected 1)")]
    UnknownSchema(u32),
    /// Canonical file that cannot be parsed or fails integrity checks.
    #[error("corrupt record file '{path}': {reason}")]
    Corrupt { path: String, reason: String },
    /// `.kb/index.json` that cannot be parsed or fails version checks.
    #[error("corrupt index '{path}': {reason}")]
    IndexCorrupt { path: String, reason: String },
    /// Canonical record persisted but the `.kb/index.json` refresh failed.
    ///
    /// The canonical file is the source of truth and already holds the new
    /// `generation`; nothing needs re-registering (retrying the mutation
    /// would hit `AlreadyExists` or a generation conflict). Re-run
    /// `kb reindex` to rebuild the snapshot from the canonical files.
    #[error("index sync failed for '{id}' (generation {generation}): canonical record persisted but index update failed ({reason}); re-run `kb reindex` to regenerate the index, do not re-add the record")]
    IndexSync {
        id: String,
        generation: u64,
        reason: String,
    },
    /// Body (>256KiB) or whole-file (>1MiB) limit exceeded.
    #[error("record too large: {0}")]
    TooLarge(String),
    /// Secret-like content without `allow_secrets`.
    #[error("secret-like content detected in {0}: re-run with --allow-secrets to override")]
    SecretDetected(String),
    /// Lockfile held by a live writer.
    #[error("store locked: {0}")]
    Locked(String),
    /// Filesystem failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Front-matter YAML failure (surfaced inside [`StoreError::Corrupt`]).
    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    /// JSON failure (index / export / import payloads).
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use kb_core::ErrorClass;

    /// Stable classification of store failures.
    ///
    /// Exhaustive on purpose: a new `StoreError` variant fails compilation
    /// here until it is classified. Borderline calls are documented inline.
    fn error_class(error: &StoreError) -> ErrorClass {
        match error {
            // Persistence failures: the canonical data or its index could not
            // be read/written reliably. `IndexSync` is included because the
            // canonical record already persisted and only the derived index
            // refresh failed (recoverable with `kb reindex`), not because the
            // request was invalid. `Locked` is a live-writer contention on the
            // lockfile, i.e. an environment/resource failure, not bad input.
            StoreError::Io(_)
            | StoreError::Json(_)
            | StoreError::Yaml(_)
            | StoreError::Corrupt { .. }
            | StoreError::IndexCorrupt { .. }
            | StoreError::IndexSync { .. }
            | StoreError::Locked(_) => ErrorClass::IoError,
            // Request/domain failures: the command was understood but cannot
            // be executed against the current store state.
            // - InvalidId/InvalidPath/TooLarge/SecretDetected are input
            //   rejections; `usage_error` is reserved for malformed CLI
            //   invocations (clap), so they stay execution errors.
            // - UnknownSchema is a fail-closed data/request mismatch; it is
            //   grouped here rather than with corruption because the store
            //   refuses to interpret it at all.
            StoreError::InvalidId(_)
            | StoreError::MissingReason(_)
            | StoreError::InvalidPath(_)
            | StoreError::AlreadyExists(_)
            | StoreError::NotFound(_)
            | StoreError::GenerationConflict { .. }
            | StoreError::InvalidTransition { .. }
            | StoreError::ReadOnlyStatus(..)
            | StoreError::MissingMethod
            | StoreError::MissingEvidence
            | StoreError::UnknownEvidence(_)
            | StoreError::RevokedEvidence(_)
            | StoreError::DisputedEvidence(_)
            | StoreError::SelfClaim(_)
            | StoreError::UnknownSchema(_)
            | StoreError::TooLarge(_)
            | StoreError::SecretDetected(_) => ErrorClass::ExecutionError,
        }
    }

    fn yaml_error() -> serde_yaml::Error {
        serde_yaml::from_str::<u32>("not a number").unwrap_err()
    }

    fn json_error() -> serde_json::Error {
        serde_json::from_str::<u32>("not json").unwrap_err()
    }

    #[test]
    fn store_errors_classify_to_stable_kinds() {
        use ErrorClass::{ExecutionError, IoError};
        let cases: Vec<(StoreError, ErrorClass)> = vec![
            (
                StoreError::Io(std::io::Error::from(std::io::ErrorKind::NotFound)),
                IoError,
            ),
            (StoreError::Json(json_error()), IoError),
            (StoreError::Yaml(yaml_error()), IoError),
            (
                StoreError::Corrupt {
                    path: "p".into(),
                    reason: "r".into(),
                },
                IoError,
            ),
            (
                StoreError::IndexCorrupt {
                    path: "p".into(),
                    reason: "r".into(),
                },
                IoError,
            ),
            (
                StoreError::IndexSync {
                    id: "ID".into(),
                    generation: 1,
                    reason: "r".into(),
                },
                IoError,
            ),
            (StoreError::Locked("held".into()), IoError),
            (StoreError::InvalidId("id".into()), ExecutionError),
            (StoreError::MissingReason("ID".into()), ExecutionError),
            (StoreError::InvalidPath("p".into()), ExecutionError),
            (StoreError::AlreadyExists("ID".into()), ExecutionError),
            (StoreError::NotFound("ID".into()), ExecutionError),
            (
                StoreError::GenerationConflict {
                    id: "ID".into(),
                    expected: 1,
                    actual: 2,
                },
                ExecutionError,
            ),
            (
                StoreError::InvalidTransition {
                    id: "ID".into(),
                    from: "verified".into(),
                    to: "unverified".into(),
                },
                ExecutionError,
            ),
            (
                StoreError::ReadOnlyStatus("ID".into(), "verified".into()),
                ExecutionError,
            ),
            (StoreError::MissingMethod, ExecutionError),
            (StoreError::MissingEvidence, ExecutionError),
            (StoreError::UnknownEvidence("EV".into()), ExecutionError),
            (StoreError::RevokedEvidence("EV".into()), ExecutionError),
            (StoreError::DisputedEvidence("EV".into()), ExecutionError),
            (StoreError::SelfClaim("AI".into()), ExecutionError),
            (StoreError::UnknownSchema(9), ExecutionError),
            (StoreError::TooLarge("body".into()), ExecutionError),
            (StoreError::SecretDetected("body".into()), ExecutionError),
        ];
        for (error, want) in cases {
            assert_eq!(error_class(&error), want, "{error:?}");
        }
    }
}
