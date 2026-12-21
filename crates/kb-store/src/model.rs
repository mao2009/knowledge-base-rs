//! Record model: kind/status vocabularies and the canonical
//! Markdown + YAML front-matter file format.
//!
//! Canonical layout: `<root>/.kb/knowledge/<ID>.md` where the ID matches
//! `^[A-Z0-9][A-Z0-9_-]{1,63}$` (so `..` and `/` can never appear).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::StoreError;

/// Base schema version, always written for approval-free records.
///
/// Schema 2 adds the optional `approvals` block (ADR-0005). Both are read;
/// unsupported versions fail closed.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Schema written when a record carries Owner rulings (KB-R49).
///
/// An old binary refuses schema 2 (`UnknownSchema`) instead of silently
/// dropping approvals on a rewrite, while every existing schema-1 file
/// stays readable.
pub const APPROVAL_SCHEMA_VERSION: u32 = 2;

/// Highest schema version this binary can read.
pub const MAX_SCHEMA_VERSION: u32 = APPROVAL_SCHEMA_VERSION;

/// True when `version` is readable (1 = base, 2 = approvals).
pub fn is_supported_schema(version: u32) -> bool {
    (CURRENT_SCHEMA_VERSION..=MAX_SCHEMA_VERSION).contains(&version)
}

/// Minimum record-ID length in bytes (IDs are pure ASCII).
pub const MIN_ID_LEN: usize = 2;
/// Maximum record-ID length in bytes.
pub const MAX_ID_LEN: usize = 64;

/// Static ID-shape hint used in [`StoreError::InvalidId`] descriptors (KB-R16).
pub(crate) const ID_SHAPE_HINT: &str = "must match ^[A-Z0-9][A-Z0-9_-]{1,63}$";

/// Record kind vocabulary (spec §5). Kind and status are independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Fact,
    Observation,
    Decision,
    Contract,
    Hypothesis,
    Failure,
    Procedure,
    Limitation,
    OpenQuestion,
}

impl Kind {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Observation => "observation",
            Self::Decision => "decision",
            Self::Contract => "contract",
            Self::Hypothesis => "hypothesis",
            Self::Failure => "failure",
            Self::Procedure => "procedure",
            Self::Limitation => "limitation",
            Self::OpenQuestion => "open_question",
        }
    }
}

/// Verification status vocabulary (spec §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unverified,
    Verified,
    Disputed,
    Superseded,
    Invalidated,
}

impl Status {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Verified => "verified",
            Self::Disputed => "disputed",
            Self::Superseded => "superseded",
            Self::Invalidated => "invalidated",
        }
    }
}

/// Allowed verification transitions (spec: verification only, MVP):
/// - `unverified -> verified | disputed | invalidated`
/// - `disputed -> verified | invalidated`
/// - `verified -> disputed | invalidated` (revocation; content stays frozen
///   via [`is_content_frozen`], and revocation preserves any pre-existing
///   verification method/verifier, setting only the note/reason)
/// - any live (`unverified` | `verified` | `disputed`) `-> superseded`
///   (`superseded_by` required; enforced by the store).
/// - Terminal states (`superseded`, `invalidated`) have no outgoing edges.
pub fn can_transition(from: Status, to: Status) -> bool {
    if from == to {
        return false;
    }
    match (from, to) {
        (_, Status::Superseded) => {
            matches!(
                from,
                Status::Unverified | Status::Verified | Status::Disputed
            )
        }
        (Status::Unverified, Status::Verified)
        | (Status::Unverified, Status::Disputed)
        | (Status::Unverified, Status::Invalidated)
        | (Status::Disputed, Status::Verified)
        | (Status::Disputed, Status::Invalidated)
        | (Status::Verified, Status::Disputed)
        | (Status::Verified, Status::Invalidated) => true,
        _ => false,
    }
}

/// Content edits are refused in these states; corrections go through a new
/// entry linked with `related` (spec §5).
pub fn is_content_frozen(status: Status) -> bool {
    matches!(
        status,
        Status::Verified | Status::Superseded | Status::Invalidated
    )
}

/// Validate a record ID against `^[A-Z0-9][A-Z0-9_-]{1,63}$`.
///
/// The charset excludes `.` and `/`, so a valid ID can never escape the
/// canonical `<root>/.kb/knowledge/<ID>.md` path.
pub fn validate_id(id: &str) -> Result<(), StoreError> {
    // KB-R16: never echo the rejected value: it may carry
    // attacker-influenced free text or secret-like content. Callers that
    // know a safe context (field name, validated record id) attach it via
    // their own `InvalidId` descriptor instead.
    let shape = || StoreError::InvalidId(ID_SHAPE_HINT.to_string());
    let bytes = id.as_bytes();
    if bytes.len() < MIN_ID_LEN || bytes.len() > MAX_ID_LEN {
        return Err(shape());
    }
    if !is_upper_alnum(bytes[0]) {
        return Err(shape());
    }
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| is_upper_alnum(*b) || *b == b'_' || *b == b'-');
    if !rest_ok {
        return Err(shape());
    }
    Ok(())
}

fn is_upper_alnum(byte: u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit()
}

/// Verification provenance recorded on promotion to `verified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verification {
    /// How the record was verified (never a bare self-claim).
    pub method: String,
    /// Who/what performed the verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier: Option<String>,
    /// RFC 3339 timestamp of verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    /// Optional note (also carries invalidation reasons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Evidence identity pins captured at verify time (KB-R12): one pin
    /// per evidence ID, each `(id, generation, content-hash)`.
    ///
    /// Records written before pinning carry `None` (legacy): readers fall
    /// back to the live-status check and report `Effectiveness.legacy`.
    /// Import resets `generation`, so the content hash is the real identity
    /// across an export/import roundtrip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_pins: Option<Vec<EvidencePin>>,
}

/// Identity pin for one evidence record, captured at verify time (KB-R12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidencePin {
    /// Evidence record ID.
    pub id: String,
    /// Evidence `generation` at verify time (reset by import; the hash
    /// below is the real identity when generations disagree).
    pub generation: u64,
    /// Stable content hash of the evidence record at verify time
    /// (see [`content_hash`]).
    pub content_hash: String,
}

/// Read-time currency of a `verified` record (KB-R11).
///
/// Never persisted: [`Record::front_matter`] omits it, so canonical files
/// are untouched and effectiveness is recomputed on every read (no cache).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effectiveness {
    /// False when the record must not be served as currently-valid
    /// `verified` (dead evidence: missing / invalidated / superseded /
    /// disputed / changed since verification / incomplete pin set /
    /// depth or cycle cutoff leaving the grounds unconfirmed).
    #[serde(default)]
    pub effective: bool,
    /// Machine-readable dead-evidence reason; present only when
    /// `effective` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// True when the verification predates evidence pins (legacy record):
    /// `effective` was decided by the live-status fallback.
    #[serde(default, skip_serializing_if = "is_false")]
    pub legacy: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

/// Owner-ruling outcome of an [`Approval`].
///
/// A `deferred` ruling is a recorded decision to postpone, never a pass: it
/// requires a transfer target and is excluded from every effective view
/// (KB-R44).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Rejected,
    Deferred,
}

impl ApprovalDecision {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Deferred => "deferred",
        }
    }
}

/// What an approval is bound to (KB-R40).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTargetKind {
    /// A knowledge record id; identity is its [`content_hash`].
    Record,
    /// A commit / build SHA referenced by a scoped record's `commits`.
    Commit,
}

impl ApprovalTargetKind {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::Commit => "commit",
        }
    }
}

/// Declarative target of an approval: a kind plus its identity value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalTarget {
    pub kind: ApprovalTargetKind,
    /// Record id (`record`) or commit SHA (`commit`).
    pub value: String,
}

/// Read-time lifecycle of an approval (KB-R49).
///
/// Never persisted: [`Record::front_matter`] clears it, so canonical files
/// carry only the declaration and every reader recomputes the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// In scope, target identity matches, preconditions live, not expired.
    Active,
    /// `expires_at` is at or before the evaluation clock (KB-R43).
    Expired,
    /// The ruling was retired (explicit resolution or a dead host).
    Revoked,
    /// A newer ruling replaced it (`superseded_by` / `resolved_by`).
    Superseded,
    /// Structurally present but never usable as a pass (deferred, rejected,
    /// target moved, precondition dead, ...).
    Ineffective,
}

impl ApprovalStatus {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
            Self::Superseded => "superseded",
            Self::Ineffective => "ineffective",
        }
    }
}

/// Machine-readable approval issue classes (KB-R40..KB-R49).
///
/// The names are a JSON contract: consumers key on them instead of matching
/// human-readable messages. `severity` tells structural failures (error)
/// from lifecycle findings (warning: ineffective, never a pass).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalErrorClass {
    InvalidId,
    DuplicateId,
    EmptyScope,
    UnknownScope,
    MissingTarget,
    TargetOutOfScope,
    TargetMismatch,
    TargetNotLive,
    UnpinnedTarget,
    MissingPrecondition,
    DeadPrecondition,
    PreconditionMismatch,
    InvalidTimestamp,
    NotYetValid,
    Expired,
    DeferredWithoutTransfer,
    DeferredNotPass,
    RejectedNotPass,
    SelfApproval,
    UnknownReference,
    SelfReference,
    ChainCycle,
    IssueCloseNotResolution,
    InvalidField,
}

impl ApprovalErrorClass {
    /// Canonical snake_case name (mirrors the serde representation).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidId => "invalid_id",
            Self::DuplicateId => "duplicate_id",
            Self::EmptyScope => "empty_scope",
            Self::UnknownScope => "unknown_scope",
            Self::MissingTarget => "missing_target",
            Self::TargetOutOfScope => "target_out_of_scope",
            Self::TargetMismatch => "target_mismatch",
            Self::TargetNotLive => "target_not_live",
            Self::UnpinnedTarget => "unpinned_target",
            Self::MissingPrecondition => "missing_precondition",
            Self::DeadPrecondition => "dead_precondition",
            Self::PreconditionMismatch => "precondition_mismatch",
            Self::InvalidTimestamp => "invalid_timestamp",
            Self::NotYetValid => "not_yet_valid",
            Self::Expired => "expired",
            Self::DeferredWithoutTransfer => "deferred_without_transfer",
            Self::DeferredNotPass => "deferred_not_pass",
            Self::RejectedNotPass => "rejected_not_pass",
            Self::SelfApproval => "self_approval",
            Self::UnknownReference => "unknown_reference",
            Self::SelfReference => "self_reference",
            Self::ChainCycle => "chain_cycle",
            Self::IssueCloseNotResolution => "issue_close_not_resolution",
            Self::InvalidField => "invalid_field",
        }
    }

    /// True for classes that make the declaration unusable (validation
    /// error); false for lifecycle findings (reported as warnings).
    pub fn is_structural(self) -> bool {
        !matches!(
            self,
            Self::TargetMismatch
                | Self::TargetNotLive
                | Self::UnpinnedTarget
                | Self::DeadPrecondition
                | Self::PreconditionMismatch
                | Self::NotYetValid
                | Self::Expired
                | Self::DeferredNotPass
                | Self::RejectedNotPass
                | Self::IssueCloseNotResolution
        )
    }
}

/// Read-time state of one approval, with a machine-readable class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalState {
    pub status: ApprovalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<ApprovalErrorClass>,
}

impl ApprovalState {
    /// Active state (a pass).
    pub fn active() -> Self {
        Self {
            status: ApprovalStatus::Active,
            reason: None,
            class: None,
        }
    }

    /// Non-pass state carrying a class and reason.
    pub fn ineffective(
        status: ApprovalStatus,
        class: ApprovalErrorClass,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            status,
            reason: Some(reason.into()),
            class: Some(class),
        }
    }

    /// Only `Active` counts as a pass; deferred/rejected/expired never do.
    pub fn is_pass(&self) -> bool {
        self.status == ApprovalStatus::Active
    }
}

/// A declarative Owner ruling stored in a record's front matter (KB-F01).
///
/// This is a *declaration*, not proof of who approved: `granted_by` is an
/// unauthenticated label and nothing in the store authenticates an owner.
/// The state is read-time only (see [`ApprovalState`]); the persisted fields
/// are the ruling itself. No command ever synthesizes an approval from
/// validation, search, import, MCP, or verification (KB-R48).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// Approval id, unique across the store.
    pub id: String,
    pub decision: ApprovalDecision,
    /// Record ids this ruling covers (non-empty; KB-R41).
    #[serde(default)]
    pub scope: Vec<String>,
    pub target: ApprovalTarget,
    /// Evidence identity pins captured when the ruling was granted
    /// (reuses [`EvidencePin`]; KB-R42).
    #[serde(default)]
    pub preconditions: Vec<EvidencePin>,
    /// Owner label. Explicitly unauthenticated: never treat it as proof.
    #[serde(default)]
    pub granted_by: String,
    /// RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    #[serde(default)]
    pub granted_at: String,
    /// Optional expiry, evaluated against an injectable clock (KB-R43).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Follow-up target. Required when `decision: deferred` (KB-R44).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<String>,
    /// Known risks accepted by the ruling.
    #[serde(default)]
    pub residual_risks: Vec<String>,
    /// Explicit resolver (approval id or issue reference). Never inferred
    /// from an Issue close (KB-R45).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    /// Replacement approval id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Read-time state (never persisted; KB-R49).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ApprovalState>,
}

impl Approval {
    /// Copy with the read-time state cleared (for canonical serialization).
    pub fn without_state(&self) -> Self {
        let mut clone = self.clone();
        clone.state = None;
        clone
    }
}

/// How a record stands with respect to resolution (KB-F03 / KB-R45).
///
/// Distinguishes a technical resolution from an owner-approved deferral, a
/// follow-up transfer, an Issue closure, an unverified record, and an
/// unimplemented open matter. An Issue close alone is never a technical
/// resolution and a deferral is never a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionStatus {
    /// Verified with currently-effective evidence.
    TechnicallyResolved,
    /// Owner deferred it to a transfer target (not a pass).
    OwnerApprovedDeferral,
    /// Superseded by / transferred to a follow-up record.
    FollowUpTransfer,
    /// Only an explicit Issue closure is recorded (not technical resolution).
    IssueClosedOnly,
    /// Not verified or no longer effective.
    Unverified,
    /// Open matter with no evidence or implementation yet.
    Unimplemented,
}

impl ResolutionStatus {
    /// Canonical string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TechnicallyResolved => "technically_resolved",
            Self::OwnerApprovedDeferral => "owner_approved_deferral",
            Self::FollowUpTransfer => "follow_up_transfer",
            Self::IssueClosedOnly => "issue_closed_only",
            Self::Unverified => "unverified",
            Self::Unimplemented => "unimplemented",
        }
    }

    /// True only for a real technical resolution: deferral, transfer,
    /// Issue closure, unverified and unimplemented all return false.
    pub fn is_pass(self) -> bool {
        self == Self::TechnicallyResolved
    }
}

/// Resolution view of one record with an explanatory detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub id: String,
    pub status: ResolutionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// True for the canonical UTC timestamp shape `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Only this shape is accepted: it makes lexicographic order equal to
/// chronological order, so expiry comparisons stay deterministic without a
/// date-time dependency (KB-R43).
pub fn is_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20 {
        return false;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    const DIGITS: [usize; 14] = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if !DIGITS.iter().all(|i| bytes[*i].is_ascii_digit()) {
        return false;
    }
    let num =
        |range: std::ops::Range<usize>| -> u32 { value[range].parse::<u32>().unwrap_or(u32::MAX) };
    let year = num(0..4);
    let month = num(5..7);
    let day = num(8..10);
    let hour = num(11..13);
    let minute = num(14..16);
    let second = num(17..19);
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap {
                29
            } else {
                28
            }
        }
    };
    (1..=days).contains(&day)
}

/// Stable content hash of a record's content fields (KB-R12).
///
/// FNV-1a over 64 bits (`std` only, no new deps), rendered as 16 lowercase
/// hex digits. Covers the content identity of an evidence record: kind,
/// title, project, tags, sources, issues, prs, commits, method, evidence,
/// related, supersedes, superseded_by, body, and schema version.
///
/// Deliberately excluded: `generation` / `created_at` / `updated_at`
/// (mutable bookkeeping), `status` and `verification` (an evidence record
/// under `disputed` investigation stays servable as grounds — dispute is
/// non-terminal — so disputing evidence must not by itself read as a
/// content change).
///
/// Each field is length-prefixed so concatenations cannot collide.
pub fn content_hash(record: &Record) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        // Length prefix first, then the bytes themselves.
        let len = bytes.len() as u64;
        for byte in len.to_le_bytes().iter().chain(bytes.iter()) {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    mix(record.id.as_bytes());
    mix(record.kind.as_str().as_bytes());
    mix(record.title.as_bytes());
    mix(record.project.as_bytes());
    for tag in &record.tags {
        mix(tag.as_bytes());
    }
    mix(b"\0tags");
    for source in &record.sources {
        mix(source.as_bytes());
    }
    mix(b"\0sources");
    for issue in &record.issues {
        mix(issue.as_bytes());
    }
    mix(b"\0issues");
    for pr in &record.prs {
        mix(pr.as_bytes());
    }
    mix(b"\0prs");
    for commit in &record.commits {
        mix(commit.as_bytes());
    }
    mix(b"\0commits");
    if let Some(method) = &record.method {
        mix(method.as_bytes());
    }
    mix(b"\0method");
    for evidence in &record.evidence {
        mix(evidence.as_bytes());
    }
    mix(b"\0evidence");
    for related in &record.related {
        mix(related.as_bytes());
    }
    mix(b"\0related");
    if let Some(supersedes) = &record.supersedes {
        mix(supersedes.as_bytes());
    }
    mix(b"\0supersedes");
    if let Some(superseded_by) = &record.superseded_by {
        mix(superseded_by.as_bytes());
    }
    mix(b"\0superseded_by");
    mix(record.body.as_bytes());
    // Hash the canonical schema version, not the stored field: a schema-2
    // file without approvals canonicalizes to 1, so identity stays stable.
    mix(&record.canonical_schema_version().to_le_bytes());
    // Approvals are content too: appended last and only when present, so
    // hashes of approval-free records (and every existing pin) stay stable.
    if !record.approvals.is_empty() {
        mix(b"\0approvals");
        for approval in &record.approvals {
            mix(approval.id.as_bytes());
            mix(approval.decision.as_str().as_bytes());
            for entry in &approval.scope {
                mix(entry.as_bytes());
            }
            mix(b"\0scope");
            mix(approval.target.kind.as_str().as_bytes());
            mix(approval.target.value.as_bytes());
            for pin in &approval.preconditions {
                mix(pin.id.as_bytes());
                mix(&pin.generation.to_le_bytes());
                mix(pin.content_hash.as_bytes());
            }
            mix(b"\0preconditions");
            mix(approval.granted_by.as_bytes());
            mix(approval.granted_at.as_bytes());
            if let Some(expires_at) = &approval.expires_at {
                mix(expires_at.as_bytes());
            }
            mix(b"\0expires_at");
            if let Some(transfer) = &approval.transfer {
                mix(transfer.as_bytes());
            }
            mix(b"\0transfer");
            for risk in &approval.residual_risks {
                mix(risk.as_bytes());
            }
            mix(b"\0residual_risks");
            if let Some(resolved_by) = &approval.resolved_by {
                mix(resolved_by.as_bytes());
            }
            mix(b"\0resolved_by");
            if let Some(superseded_by) = &approval.superseded_by {
                mix(superseded_by.as_bytes());
            }
            mix(b"\0superseded_by");
        }
    }
    format!("{hash:016x}")
}

/// YAML front-matter of a canonical record file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontMatter {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub status: Status,
    pub project: String,
    pub created_at: String,
    pub updated_at: String,
    pub schema_version: u32,
    pub generation: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub issues: Vec<String>,
    #[serde(default)]
    pub prs: Vec<String>,
    #[serde(default)]
    pub commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub related: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
}

/// A knowledge record: front-matter plus the Markdown body.
///
/// The body is quote-only display text; it is never executed by CLI/MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub status: Status,
    pub project: String,
    pub created_at: String,
    pub updated_at: String,
    pub schema_version: u32,
    pub generation: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub issues: Vec<String>,
    #[serde(default)]
    pub prs: Vec<String>,
    #[serde(default)]
    pub commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub related: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Declarative Owner rulings (KB-F01). Read paths attach each ruling's
    /// read-time `state`; canonical files never persist it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    /// Markdown body. Excluded from the YAML front-matter block.
    #[serde(default)]
    pub body: String,
    /// Read-time effectiveness (KB-R11). Always `None` in canonical files:
    /// set only by store read paths (`get`/`list`/`search`) and stripped on
    /// import. Additive for JSON consumers; old payloads parse via default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effectiveness: Option<Effectiveness>,
}

impl Record {
    /// Schema version this record is written with: 2 only when it carries
    /// approvals, 1 otherwise (ADR-0005).
    pub fn canonical_schema_version(&self) -> u32 {
        if self.approvals.is_empty() {
            CURRENT_SCHEMA_VERSION
        } else {
            APPROVAL_SCHEMA_VERSION
        }
    }

    /// Split a record into its front-matter half.
    pub fn front_matter(&self) -> FrontMatter {
        FrontMatter {
            id: self.id.clone(),
            kind: self.kind,
            title: self.title.clone(),
            status: self.status,
            project: self.project.clone(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            schema_version: self.canonical_schema_version(),
            generation: self.generation,
            tags: self.tags.clone(),
            sources: self.sources.clone(),
            issues: self.issues.clone(),
            prs: self.prs.clone(),
            commits: self.commits.clone(),
            method: self.method.clone(),
            evidence: self.evidence.clone(),
            related: self.related.clone(),
            supersedes: self.supersedes.clone(),
            superseded_by: self.superseded_by.clone(),
            // Read-time approval state is never persisted (KB-R49).
            approvals: self.approvals.iter().map(Approval::without_state).collect(),
            verification: self.verification.clone(),
            // Effectiveness is read-time only and never persisted (KB-R11).
        }
    }

    /// Recombine front-matter with a body, enforcing schema and ID rules.
    ///
    /// `expected_id` is the file-stem ID when known; a mismatch is corruption.
    pub fn from_front_matter(
        fm: FrontMatter,
        body: String,
        path: &Path,
        expected_id: Option<&str>,
    ) -> Result<Self, StoreError> {
        let corrupt = |reason: String| StoreError::Corrupt {
            path: path.display().to_string(),
            reason,
        };
        if !is_supported_schema(fm.schema_version) {
            return Err(StoreError::UnknownSchema(fm.schema_version));
        }
        validate_id(&fm.id).map_err(|_| corrupt(format!("invalid record id '{}'", fm.id)))?;
        if let Some(expected) = expected_id {
            if fm.id != expected {
                return Err(corrupt(format!(
                    "id '{}' does not match filename '{expected}'",
                    fm.id
                )));
            }
        }
        if fm.title.trim().is_empty() {
            return Err(corrupt("title must not be empty".to_string()));
        }
        if fm.project.trim().is_empty() {
            return Err(corrupt("project must not be empty".to_string()));
        }
        Ok(Self {
            id: fm.id,
            kind: fm.kind,
            title: fm.title,
            status: fm.status,
            project: fm.project,
            created_at: fm.created_at,
            updated_at: fm.updated_at,
            schema_version: fm.schema_version,
            generation: fm.generation,
            tags: fm.tags,
            sources: fm.sources,
            issues: fm.issues,
            prs: fm.prs,
            commits: fm.commits,
            method: fm.method,
            evidence: fm.evidence,
            related: fm.related,
            supersedes: fm.supersedes,
            superseded_by: fm.superseded_by,
            approvals: fm.approvals,
            verification: fm.verification,
            body,
            // Canonical files never carry read-time state.
            effectiveness: None,
        })
    }

    /// Parse canonical `---\n<yaml>\n---\n<markdown>` content.
    pub fn parse_canonical(path: &Path, content: &str) -> Result<Self, StoreError> {
        let corrupt = |reason: String| StoreError::Corrupt {
            path: path.display().to_string(),
            reason,
        };
        let after_open = content
            .strip_prefix("---")
            .ok_or_else(|| corrupt("missing opening '---'".to_string()))?;
        let front_start = if let Some(rest) = after_open.strip_prefix("\r\n") {
            rest
        } else if let Some(rest) = after_open.strip_prefix('\n') {
            rest
        } else {
            return Err(corrupt("missing newline after opening '---'".to_string()));
        };
        // Scan for the closing delimiter line `---`.
        let mut yaml_end: Option<usize> = None;
        let mut offset = 0usize;
        for line in front_start.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == "---" {
                yaml_end = Some(offset + line.len());
                break;
            }
            offset += line.len();
        }
        let body_off = yaml_end.ok_or_else(|| corrupt("missing closing '---'".to_string()))?;
        let delim_start = body_off - delimiter_len(front_start, body_off);
        let yaml_src = front_start[..delim_start].to_string();
        let body = front_start[body_off..].to_string();
        let fm: FrontMatter = serde_yaml::from_str(&yaml_src)
            .map_err(|err| corrupt(format!("bad front-matter: {err}")))?;
        Self::from_front_matter(fm, body, path, None)
    }

    /// Render canonical file content (`---` fenced YAML + Markdown body).
    pub fn render_canonical(&self) -> Result<String, StoreError> {
        let mut yaml = serde_yaml::to_string(&self.front_matter())?;
        if !yaml.ends_with('\n') {
            yaml.push('\n');
        }
        let mut out = String::with_capacity(yaml.len() + self.body.len() + 8);
        out.push_str("---\n");
        out.push_str(&yaml);
        out.push_str("---\n");
        out.push_str(&self.body);
        Ok(out)
    }
}

/// Full delimiter length (`---` plus its line ending) for the delimiter line
/// ending at `body_off` (offsets come from `split_inclusive('\n')`, so the
/// trailing newline is included).
fn delimiter_len(front_start: &str, body_off: usize) -> usize {
    let before = &front_start[..body_off];
    let line_len = match before.trim_end_matches(['\r', '\n']).rfind('\n') {
        Some(pos) => before.trim_end_matches(['\r', '\n']).len() - pos - 1,
        None => before.trim_end_matches(['\r', '\n']).len(),
    };
    if before.ends_with("\r\n") {
        line_len + 2
    } else if before.ends_with('\n') {
        line_len + 1
    } else {
        line_len
    }
}

/// Canonical filename for an ID (`<ID>.md`).
pub fn filename_for(id: &str) -> String {
    format!("{id}.md")
}

#[cfg(test)]
mod tests {
    use super::{can_transition, validate_id, Kind, Record, Status};

    #[test]
    fn accepts_valid_ids() {
        for id in ["AB", "A1", "KB-001", "FACT_X", "9LIVES", "A-B_C-9"] {
            assert!(validate_id(id).is_ok(), "{id}");
        }
        let long = format!("A{}", "B".repeat(63));
        assert_eq!(long.len(), 64);
        assert!(validate_id(&long).is_ok());
    }

    #[test]
    fn rejects_invalid_ids() {
        for id in [
            "",
            "A",
            "aB",
            "-AB",
            "_AB",
            "AB/CD",
            "../AB",
            "AB.CD",
            "AB CD",
            "áb",
            "AB!",
            &format!("A{}", "B".repeat(64)),
        ] {
            assert!(validate_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn transition_table() {
        use Status::{Disputed, Invalidated, Superseded, Unverified, Verified};
        assert!(can_transition(Unverified, Verified));
        assert!(can_transition(Unverified, Disputed));
        assert!(can_transition(Unverified, Invalidated));
        assert!(can_transition(Unverified, Superseded));
        assert!(can_transition(Disputed, Verified));
        assert!(can_transition(Disputed, Invalidated));
        assert!(can_transition(Disputed, Superseded));
        assert!(can_transition(Verified, Superseded));
        assert!(!can_transition(Verified, Verified));
        assert!(can_transition(Verified, Disputed));
        assert!(can_transition(Verified, Invalidated));
        assert!(!can_transition(Verified, Unverified));
        assert!(!can_transition(Superseded, Verified));
        assert!(!can_transition(Invalidated, Verified));
        assert!(!can_transition(Disputed, Disputed));
    }

    #[test]
    fn canonical_roundtrip() {
        let record = Record {
            id: "KB-001".to_string(),
            kind: Kind::Fact,
            title: "Boot order".to_string(),
            status: Status::Unverified,
            project: "bios".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            schema_version: 1,
            generation: 0,
            tags: vec!["boot".to_string()],
            sources: vec![],
            issues: vec![],
            prs: vec![],
            commits: vec![],
            method: None,
            evidence: vec![],
            related: vec![],
            supersedes: None,
            superseded_by: None,
            approvals: vec![],
            verification: None,
            effectiveness: None,
            body: "Body with --- inside\nand more.\n".to_string(),
        };
        let rendered = record.render_canonical().unwrap();
        let path = std::path::Path::new("/tmp/KB-001.md");
        let parsed = Record::parse_canonical(path, &rendered).unwrap();
        assert_eq!(parsed, record);
    }

    #[test]
    fn unknown_schema_fails_closed() {
        let src = "---\nid: KB-001\nkind: fact\ntitle: T\nstatus: unverified\nproject: p\ncreated_at: c\nupdated_at: u\nschema_version: 3\ngeneration: 0\n---\nbody\n";
        let path = std::path::Path::new("/tmp/KB-001.md");
        match Record::parse_canonical(path, src) {
            Err(super::super::StoreError::UnknownSchema(3)) => {}
            other => panic!("expected UnknownSchema, got {other:?}"),
        }
    }

    #[test]
    fn unknown_kind_fails_closed() {
        let src = "---\nid: KB-001\nkind: rumor\ntitle: T\nstatus: unverified\nproject: p\ncreated_at: c\nupdated_at: u\nschema_version: 1\ngeneration: 0\n---\nbody\n";
        let path = std::path::Path::new("/tmp/KB-001.md");
        assert!(matches!(
            Record::parse_canonical(path, src),
            Err(super::super::StoreError::Corrupt { .. })
        ));
    }

    #[test]
    fn missing_delimiters_are_corrupt() {
        let path = std::path::Path::new("/tmp/KB-001.md");
        assert!(Record::parse_canonical(path, "no front matter").is_err());
        assert!(Record::parse_canonical(path, "---\nid: x\n").is_err());
    }
}
