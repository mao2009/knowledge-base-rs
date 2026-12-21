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
    /// Approval declaration rejected before writing (KB-R40..KB-R49).
    ///
    /// The payload is a safe descriptor (field name, validated id, reason),
    /// never an offending free-text value.
    #[error("invalid approval: {0}")]
    InvalidApproval(String),
    /// Reference to an approval id that does not exist.
    #[error("approval '{0}' not found")]
    UnknownApproval(String),
    /// Unknown `schema_version`: fail closed (supported: 1 and 2).
    #[error("unknown schema_version {0}: fail-closed (supported: 1 base, 2 approvals)")]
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
