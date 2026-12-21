//! Atomic persistent store for knowledge records.
//!
//! Layout under `root`:
//! - `.kb/knowledge/<ID>.md` — canonical record files (source of truth)
//! - `.kb/index.json` — regenerable snapshot (see [`crate::index`])
//! - `.kb/lock` — lockfile held during mutations (see [`crate::lock`])
//!
//! Every mutation holds the lock, checks the `generation` counter, and
//! writes through a temp file + rename so readers never see a torn file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use walkdir::WalkDir;

use crate::error::StoreError;
use crate::index::{Index, INDEX_VERSION};
use crate::lock::LockGuard;
use crate::model::{
    can_transition, content_hash, filename_for, is_content_frozen, is_supported_schema,
    is_timestamp, validate_id, Approval, ApprovalDecision, ApprovalErrorClass, ApprovalState,
    ApprovalStatus, ApprovalTarget, ApprovalTargetKind, Effectiveness, EvidencePin, Kind, Record,
    Resolution, ResolutionStatus, Status, Verification, CURRENT_SCHEMA_VERSION, ID_SHAPE_HINT,
};
use crate::search::{self, SearchHit, SearchQuery};
use crate::secrets::record_contains_secret;
use crate::{now_rfc3339, now_secs};

/// Maximum Markdown body size (256 KiB).
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// Maximum whole-file size (1 MiB).
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Counter for unique temp-file names within this process.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Input for [`Store::add`]. New records always start `unverified` at
/// `generation` 0; promotion goes through [`Store::verify`].
#[derive(Debug, Clone)]
pub struct NewRecord {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub project: String,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub issues: Vec<String>,
    pub prs: Vec<String>,
    pub commits: Vec<String>,
    pub related: Vec<String>,
    pub body: String,
}

/// Content fields for [`Store::update`]. `None` leaves the field unchanged.
/// Status changes are not allowed here; use the transition methods.
#[derive(Debug, Clone, Default)]
pub struct UpdateRequest {
    pub title: Option<String>,
    pub body: Option<String>,
    pub project: Option<String>,
    pub kind: Option<Kind>,
    pub tags: Option<Vec<String>>,
    pub sources: Option<Vec<String>>,
    pub issues: Option<Vec<String>>,
    pub prs: Option<Vec<String>>,
    pub commits: Option<Vec<String>>,
    pub method: Option<String>,
    pub evidence: Option<Vec<String>>,
    pub related: Option<Vec<String>>,
    /// Refuse when the stored generation differs (conflict detection).
    pub if_generation: Option<u64>,
}

/// Input for [`Store::verify`].
#[derive(Debug, Clone)]
pub struct VerifyRequest {
    /// Verification method. Bare self-claims (`self`, `self-claim`, ...) are
    /// refused: AI self-report alone never verifies a record.
    pub method: String,
    /// Evidence record IDs (at least one, all must exist, never self).
    pub evidence: Vec<String>,
    pub verifier: Option<String>,
    pub note: Option<String>,
    /// Refuse when the stored generation differs (conflict detection).
    pub if_generation: Option<u64>,
    /// Allow secret-like content in method/verifier/note (default: refuse).
    pub allow_secrets: bool,
}

/// Filters for [`Store::list`]. Empty collections / `None` mean "any".
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub kinds: Vec<Kind>,
    pub statuses: Vec<Status>,
    pub project: Option<String>,
    pub tag: Option<String>,
}

/// Input for [`Store::approve`].
///
/// The store captures precondition pins itself (callers pass evidence IDs,
/// never hash values), so a ruling cannot forge the identity it claims to
/// have reviewed. Structural rules (scope, target, self-approval, deferral
/// transfer, timestamps) are enforced before writing; nothing here can mark
/// the approval effective.
#[derive(Debug, Clone)]
pub struct ApproveRequest {
    /// Record whose front matter hosts the ruling (must be editable).
    pub host: String,
    pub id: String,
    pub decision: ApprovalDecision,
    /// Record ids covered by the ruling (must exist; host excluded).
    pub scope: Vec<String>,
    pub target: ApprovalTarget,
    /// Evidence ids pinned as preconditions at approval time.
    pub preconditions: Vec<String>,
    /// Unauthenticated owner label (never proof of identity).
    pub granted_by: String,
    /// Canonical UTC timestamp; defaults to now.
    pub granted_at: Option<String>,
    pub expires_at: Option<String>,
    /// Follow-up target (required for `deferred`).
    pub transfer: Option<String>,
    pub residual_risks: Vec<String>,
    /// Explicit resolver (approval id or issue reference).
    pub resolved_by: Option<String>,
    pub superseded_by: Option<String>,
    pub if_generation: Option<u64>,
    pub allow_secrets: bool,
}

/// Filters for [`Store::approvals`].
#[derive(Debug, Clone, Default)]
pub struct ApprovalQuery {
    /// Injectable evaluation clock (canonical UTC timestamp); defaults to
    /// the current time. Expiry never uses a hidden clock (KB-R43).
    pub at: Option<String>,
    /// Include non-pass states (expired / revoked / superseded /
    /// ineffective, including deferrals). Default: effective approvals only.
    pub include_inactive: bool,
    /// Only approvals hosted by this record.
    pub host: Option<String>,
    /// Only approvals that actually cover this record: listed in `scope`
    /// AND the target identity resolves to it (KB-R01).
    pub scope: Option<String>,
    /// Only this ruling outcome.
    pub decision: Option<ApprovalDecision>,
}

/// One approval with its host record and read-time state.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalView {
    /// Record hosting the ruling.
    pub host: String,
    #[serde(flatten)]
    pub approval: Approval,
}

/// One edge of a conclusion -> evidence -> target chain (KB-R50).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvidenceLink {
    /// Record citing the evidence.
    pub from: String,
    /// Evidence record targeted by the edge.
    pub to: String,
    /// Current status of the evidence (`None` when it is missing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// Whether the citer pinned this evidence (`None`: legacy pin-less).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Whether the pinned content hash still matches (`None`: no pin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_matches: Option<bool>,
    /// Effectiveness of the evidence when it is itself `verified`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<bool>,
    /// Why this edge is not a valid ground (missing/dead/stale/cycle/...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Distance from the root (root's direct evidence is 1).
    pub depth: usize,
}

/// Conclusion -> evidence -> target chain for one record (KB-R50).
///
/// This is traceability only: every edge is checked deterministically
/// (existence, liveness, pin identity); whether the evidence *semantically*
/// supports the conclusion stays Issue #2 and is never judged here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvidenceChain {
    pub root: String,
    pub status: Status,
    /// Effectiveness of the root when it is `verified`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub links: Vec<EvidenceLink>,
}

/// Severity of an [`ApprovalIssue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalSeverity {
    /// Structural: the declaration is unusable (fails validation).
    Error,
    /// Lifecycle: the declaration is well-formed but currently no pass.
    Warning,
}

/// One machine-readable approval finding (KB-R40..KB-R49).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalIssue {
    pub class: ApprovalErrorClass,
    pub severity: ApprovalSeverity,
    /// Record hosting the approval.
    pub host: String,
    /// Approval id (may be invalid; consumers key on class + host).
    pub approval: String,
    pub message: String,
}

/// Result of [`Store::validate`].
#[derive(Debug, Clone, Default)]
pub struct ValidationReport {
    /// Number of record files examined.
    pub checked: usize,
    /// Structural problems: unparsable files, dangling references,
    /// missing verification fields, and index drift. A non-empty list
    /// means validation failed (exit 1 wherever the report is wired).
    pub errors: Vec<String>,
    /// Currently-ineffective `verified` records (KB-R23): revoked or
    /// disputed grounds, stale or incomplete pins, depth/cycle cutoff,
    /// legacy fallback. Reads already refuse to serve these as valid, so
    /// the store itself is not corrupt and warnings never fail validation
    /// by themselves — they fail only under an explicit `--strict` /
    /// `deny_warnings` policy (same contract as the knowledge-base
    /// validator: errors fail, warnings stay warnings unless strict).
    pub warnings: Vec<String>,
    /// Structured approval findings (same content as the approval entries
    /// pushed into `errors` / `warnings`, machine-readable).
    pub approval_issues: Vec<ApprovalIssue>,
    /// Approvals whose `expires_at` is at or before the evaluation clock.
    /// Kept separate from structural errors: expiry is a lifecycle state
    /// (KB-R43), reported as a warning unless `--strict`.
    pub expired_approvals: Vec<String>,
}

impl ValidationReport {
    /// True when no structural problems were found. Warnings are allowed:
    /// use `warnings.is_empty()` for the strict (`deny_warnings`) check.
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Result of [`Store::import_json`].
#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    /// Records successfully imported (canonical files persisted).
    ///
    /// This count *includes* records listed in [`ImportReport::index_errors`]:
    /// their canonical files are saved and must not be re-imported.
    pub imported: usize,
    /// Per-record failures (import continues past them).
    pub errors: Vec<String>,
    /// Records whose canonical file persisted but whose `.kb/index.json`
    /// refresh failed ([`StoreError::IndexSync`]). These entries are saved,
    /// not lost: recover with `kb reindex`, never by re-importing (a retry
    /// hits the duplicate-ID guard instead of overwriting).
    pub index_errors: Vec<String>,
}

impl ImportReport {
    /// True when every record imported with a fresh index.
    ///
    /// A report with only [`ImportReport::index_errors`] still counts every
    /// record as saved ([`ImportReport::imported`]); `false` here then means
    /// "re-run `kb reindex`", not "re-import".
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty() && self.index_errors.is_empty()
    }
}

/// The knowledge store rooted at `root` (which contains `.kb/`).
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Create a new store at `root`, making `.kb/knowledge` and seeding an
    /// empty `.kb/index.json` when missing. Idempotent.
    pub fn init(root: impl AsRef<Path>) -> Result<Self, StoreError> {
        let store = Self {
            root: root.as_ref().to_path_buf(),
        };
        // Fail closed before creating anything: a symlinked `.kb` or
        // `.kb/knowledge` would redirect all later writes outside the store.
        store.check_dir_boundary()?;
        fs::create_dir_all(store.knowledge_dir())?;
        // A symlinked index snapshot must not be followed/trusted either.
        reject_symlink(&store.index_path())?;
        if !store.index_path().exists() {
            let index = Index::empty();
            atomic_write(
                &store.index_path(),
                serde_json::to_string_pretty(&index)?.as_bytes(),
            )?;
        }
        Ok(store)
    }

    /// Open an existing store. Errors when `.kb/knowledge` is missing.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, StoreError> {
        let store = Self {
            root: root.as_ref().to_path_buf(),
        };
        // Symlink check first (`is_dir` follows links and would hide a
        // symlinked layout); missing dirs still report "not a kb store".
        store.check_dir_boundary()?;
        if !store.knowledge_dir().is_dir() {
            return Err(StoreError::InvalidPath(format!(
                "not a kb store: {} is missing .kb/knowledge",
                store.root.display()
            )));
        }
        Ok(store)
    }

    /// Store root (the directory containing `.kb`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of the `.kb` directory.
    pub fn kb_dir(&self) -> PathBuf {
        self.root.join(".kb")
    }

    /// Path of the canonical knowledge directory.
    pub fn knowledge_dir(&self) -> PathBuf {
        self.kb_dir().join("knowledge")
    }

    /// Path of the regenerable index snapshot.
    pub fn index_path(&self) -> PathBuf {
        self.kb_dir().join("index.json")
    }

    /// Path of the lockfile.
    pub fn lock_path(&self) -> PathBuf {
        self.kb_dir().join("lock")
    }

    /// Fail closed when `.kb` or `.kb/knowledge` is a symlink.
    ///
    /// Called on open/init and before every scan so a store handle that
    /// predates a symlink swap still refuses to operate. See
    /// [`reject_symlink`] for the Windows junction limitation.
    fn check_dir_boundary(&self) -> Result<(), StoreError> {
        reject_symlink(&self.kb_dir())?;
        reject_symlink(&self.knowledge_dir())?;
        Ok(())
    }

    /// Canonical path for an ID, validating it first.
    ///
    /// This is the sole constructor for canonical record paths: every
    /// record read/write goes through here, so a validated ID can never
    /// escape `<root>/.kb/knowledge/` (the ID charset excludes `.` and `/`).
    fn record_path(&self, id: &str) -> Result<PathBuf, StoreError> {
        validate_id(id)?;
        Ok(self.knowledge_dir().join(filename_for(id)))
    }

    /// Add a new record. Duplicate IDs are refused.
    pub fn add(&self, input: NewRecord, allow_secrets: bool) -> Result<Record, StoreError> {
        validate_id(&input.id)?;
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let path = self.record_path(&input.id)?;
        if path.exists() {
            return Err(StoreError::AlreadyExists(input.id.clone()));
        }
        let now = now_rfc3339();
        let record = Record {
            id: input.id,
            kind: input.kind,
            title: input.title,
            status: Status::Unverified,
            project: input.project,
            created_at: now.clone(),
            updated_at: now,
            schema_version: CURRENT_SCHEMA_VERSION,
            generation: 0,
            tags: input.tags,
            sources: input.sources,
            issues: input.issues,
            prs: input.prs,
            commits: input.commits,
            method: None,
            evidence: Vec::new(),
            related: input.related,
            supersedes: None,
            superseded_by: None,
            approvals: vec![],
            verification: None,
            effectiveness: None,
            body: input.body,
        };
        self.check_record_writable(&record, allow_secrets)?;
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Read a record by ID, with its read-time effectiveness attached
    /// (KB-R11). Canonical content is never mutated: the `effectiveness`
    /// field is computed on the returned copy only.
    pub fn get(&self, id: &str) -> Result<Record, StoreError> {
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        if record.status == Status::Verified || !record.approvals.is_empty() {
            let all = self.read_all_map()?;
            if record.status == Status::Verified {
                record.effectiveness = Some(assess_effectiveness(&record, &all));
            }
            attach_approval_states(&mut record, &all, &now_rfc3339());
        }
        Ok(record)
    }

    /// List records matching `filter`, ordered by ID, each `verified`
    /// record carrying its read-time effectiveness (KB-R11). Records are
    /// never excluded here; callers serving limited-verified views (e.g.
    /// MCP `get_verified_decisions`) filter on `effectiveness.effective`.
    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Record>, StoreError> {
        let mut records = self.read_all_sorted()?;
        // Effectiveness / approval evidence must resolve against the whole
        // store, not the filtered subset (a filter may exclude the evidence
        // itself).
        let needs_all = records
            .iter()
            .any(|r| r.status == Status::Verified || !r.approvals.is_empty());
        let all: Option<BTreeMap<String, Record>> = if needs_all {
            Some(records.iter().map(|r| (r.id.clone(), r.clone())).collect())
        } else {
            None
        };
        records.retain(|record| {
            if !filter.kinds.is_empty() && !filter.kinds.contains(&record.kind) {
                return false;
            }
            if !filter.statuses.is_empty() && !filter.statuses.contains(&record.status) {
                return false;
            }
            if let Some(project) = &filter.project {
                if record.project != *project {
                    return false;
                }
            }
            if let Some(tag) = &filter.tag {
                if !record.tags.contains(tag) {
                    return false;
                }
            }
            true
        });
        if let Some(all) = &all {
            let at = now_rfc3339();
            for record in &mut records {
                if record.status == Status::Verified {
                    record.effectiveness = Some(assess_effectiveness(record, all));
                }
                attach_approval_states(record, all, &at);
            }
        }
        Ok(records)
    }

    /// Edit content fields of a live record (`unverified`/`disputed` only).
    pub fn update(
        &self,
        id: &str,
        req: UpdateRequest,
        allow_secrets: bool,
    ) -> Result<Record, StoreError> {
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        check_generation(&record, req.if_generation)?;
        if is_content_frozen(record.status) {
            return Err(StoreError::ReadOnlyStatus(
                record.id.clone(),
                record.status.as_str().to_string(),
            ));
        }
        if let Some(title) = req.title {
            record.title = title;
        }
        if let Some(body) = req.body {
            record.body = body;
        }
        if let Some(project) = req.project {
            record.project = project;
        }
        if let Some(kind) = req.kind {
            record.kind = kind;
        }
        if let Some(tags) = req.tags {
            record.tags = tags;
        }
        if let Some(sources) = req.sources {
            record.sources = sources;
        }
        if let Some(issues) = req.issues {
            record.issues = issues;
        }
        if let Some(prs) = req.prs {
            record.prs = prs;
        }
        if let Some(commits) = req.commits {
            record.commits = commits;
        }
        if let Some(method) = req.method {
            record.method = Some(method);
        }
        if let Some(evidence) = req.evidence {
            // P1: ID-reference fields are ID-shaped by construction; validate
            // so free text (or secrets) cannot be smuggled through them.
            // KB-R16: never echo the rejected entry (attacker-influenced
            // free text); name the field and the validated record id only.
            for e in &evidence {
                validate_id(e).map_err(|_| {
                    StoreError::InvalidId(format!(
                        "'evidence' reference for record '{}' {ID_SHAPE_HINT}",
                        record.id
                    ))
                })?;
            }
            record.evidence = evidence;
        }
        if let Some(related) = req.related {
            for r in &related {
                validate_id(r).map_err(|_| {
                    StoreError::InvalidId(format!(
                        "'related' reference for record '{}' {ID_SHAPE_HINT}",
                        record.id
                    ))
                })?;
            }
            record.related = related;
        }
        if record.title.trim().is_empty() {
            return Err(corrupt(&path, "title must not be empty"));
        }
        if record.project.trim().is_empty() {
            return Err(corrupt(&path, "project must not be empty"));
        }
        record.generation += 1;
        record.updated_at = now_rfc3339();
        self.check_record_writable(&record, allow_secrets)?;
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Promote a record to `verified`. Requires a real method plus at least
    /// one existing evidence ID; self-claims and self-evidence are refused.
    ///
    /// Evidence gates (KB-R11/R12, Disputed-as-evidence): `invalidated` and
    /// `superseded` evidence is refused as revoked grounds, and `disputed`
    /// evidence is refused as grounds for a *new* verification (re-verify
    /// after the dispute resolves); `unverified` evidence stays allowed so
    /// promotion never becomes a verified-only circularity.
    ///
    /// At verify time the identity `(id, generation, content-hash)` of every
    /// evidence record is pinned into the verification (KB-R12). Verifying
    /// an already-`verified` record (re-verify) refreshes method, evidence
    /// and pins instead of failing as a no-op transition, so validity can
    /// be restored after evidence changes; the record body stays frozen.
    pub fn verify(&self, id: &str, req: VerifyRequest) -> Result<Record, StoreError> {
        let allow_secrets = req.allow_secrets;
        let method = req.method.trim().to_string();
        if method.is_empty() {
            return Err(StoreError::MissingMethod);
        }
        reject_self_claim(&method)?;
        if req.evidence.is_empty() {
            return Err(StoreError::MissingEvidence);
        }
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        check_generation(&record, req.if_generation)?;
        let mut pins = Vec::with_capacity(req.evidence.len());
        for evidence_id in &req.evidence {
            if evidence_id == id {
                return Err(StoreError::SelfClaim(format!(
                    "record '{id}' cites itself as evidence"
                )));
            }
            validate_id(evidence_id).map_err(|_| {
                StoreError::InvalidId(format!(
                    "'evidence' reference for record '{id}' {ID_SHAPE_HINT}"
                ))
            })?;
            // Read each evidence record through the canonical path: this
            // enforces a valid ID, an in-bounds location, successful parse,
            // schema validity, and the filename-ID match (KB-R05).
            let evidence_path = self.record_path(evidence_id)?;
            let evidence = self
                .read_record(&evidence_path, Some(evidence_id))
                .map_err(|_| StoreError::UnknownEvidence(evidence_id.clone()))?;
            // Revoked records cannot ground a current verification, and a
            // record under dispute cannot ground a NEW verification, while
            // unverified (and verified) evidence stays allowed: promotion
            // must not become a verified-only circularity.
            if matches!(evidence.status, Status::Invalidated | Status::Superseded) {
                return Err(StoreError::RevokedEvidence(evidence_id.clone()));
            }
            if evidence.status == Status::Disputed {
                return Err(StoreError::DisputedEvidence(evidence_id.clone()));
            }
            // Pin the evidence identity at verify time (KB-R12).
            pins.push(EvidencePin {
                id: evidence_id.clone(),
                generation: evidence.generation,
                content_hash: content_hash(&evidence),
            });
        }
        if record.status == Status::Verified {
            // Re-verify: refresh grounds on an already-verified record.
            // Not a state-machine edge (Verified -> Verified is refused),
            // just new pins plus bookkeeping; the body stays frozen.
            record.generation += 1;
            record.updated_at = now_rfc3339();
        } else {
            self.transition_unlocked(&mut record, Status::Verified, None)?;
        }
        let now = now_rfc3339();
        record.method = Some(method.clone());
        record.evidence = req.evidence;
        record.verification = Some(Verification {
            method,
            verifier: req.verifier,
            verified_at: Some(now),
            note: req.note,
            evidence_pins: Some(pins),
        });
        self.check_record_writable(&record, allow_secrets)?;
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Mark a record `disputed` (from `unverified` or `verified`).
    ///
    /// Revocation preserves any pre-existing verification provenance
    /// (method / verifier / verified_at); only the dispute note is set.
    /// Revoking a `verified` record requires a non-empty note (KB-R17);
    /// disputing an `unverified` record leaves it optional.
    pub fn dispute(
        &self,
        id: &str,
        note: Option<String>,
        if_generation: Option<u64>,
        allow_secrets: bool,
    ) -> Result<Record, StoreError> {
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        // KB-R17: revoking a verified record without a recorded reason is
        // refused before any state change; unverified records stay optional.
        if record.status == Status::Verified
            && note.as_deref().map_or(true, |n| n.trim().is_empty())
        {
            return Err(StoreError::MissingReason(record.id.clone()));
        }
        self.transition_unlocked(&mut record, Status::Disputed, if_generation)?;
        // Revocation preserves any pre-existing verification provenance
        // (method / verifier / verified_at); only the dispute note is
        // set (KB-R06).
        if let Some(note) = note {
            match record.verification.take() {
                Some(mut existing) => {
                    existing.note = Some(note);
                    record.verification = Some(existing);
                }
                None => {
                    record.verification = Some(Verification {
                        method: "dispute".to_string(),
                        verifier: None,
                        verified_at: Some(now_rfc3339()),
                        note: Some(note),
                        evidence_pins: None,
                    });
                }
            }
        }
        self.check_record_writable(&record, allow_secrets)?;
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Mark a record `invalidated`.
    ///
    /// Revocation preserves any pre-existing verification provenance
    /// (method / verifier / verified_at); only the invalidation reason is
    /// recorded as the note. Revoking a `verified` record requires a
    /// non-empty reason (KB-R17); revoking an `unverified` or `disputed`
    /// record leaves it optional.
    pub fn invalidate(
        &self,
        id: &str,
        reason: Option<String>,
        if_generation: Option<u64>,
        allow_secrets: bool,
    ) -> Result<Record, StoreError> {
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        // KB-R17: revoking a verified record without a recorded reason is
        // refused before any state change; other states stay optional.
        if record.status == Status::Verified
            && reason.as_deref().map_or(true, |n| n.trim().is_empty())
        {
            return Err(StoreError::MissingReason(record.id.clone()));
        }
        self.transition_unlocked(&mut record, Status::Invalidated, if_generation)?;
        // Revocation preserves any pre-existing verification provenance
        // (method / verifier / verified_at); only the invalidation reason
        // is recorded as
        // the note (KB-R06).
        match record.verification.take() {
            Some(mut existing) => {
                existing.note = reason;
                record.verification = Some(existing);
            }
            None => {
                record.verification = Some(Verification {
                    method: "invalidate".to_string(),
                    verifier: None,
                    verified_at: Some(now_rfc3339()),
                    note: reason,
                    evidence_pins: None,
                });
            }
        }
        self.check_record_writable(&record, allow_secrets)?;
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Mark a record `superseded` by another record, which must exist.
    pub fn supersede(
        &self,
        id: &str,
        superseded_by: &str,
        if_generation: Option<u64>,
    ) -> Result<Record, StoreError> {
        // KB-R16: never echo the rejected target (operator-supplied free
        // text); name the field and the shape reason only.
        validate_id(superseded_by).map_err(|_| {
            StoreError::InvalidId(format!("'superseded_by' target {ID_SHAPE_HINT}"))
        })?;
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let target_path = self.record_path(superseded_by)?;
        if !target_path.exists() {
            return Err(StoreError::NotFound(superseded_by.to_string()));
        }
        let path = self.record_path(id)?;
        let mut record = self.read_record(&path, Some(id))?;
        self.transition_unlocked(&mut record, Status::Superseded, if_generation)?;
        record.superseded_by = Some(superseded_by.to_string());
        self.write_record_unlocked(&record)?;
        Ok(record)
    }

    /// Add a declarative Owner ruling to `host`'s front matter (KB-F01).
    ///
    /// This is the only writer of approvals: validate / import / search /
    /// MCP / verify never synthesize one (KB-R48). The ruling is a
    /// declaration only: `granted_by` is an unauthenticated label and the
    /// read-time state is never persisted. Structural rules are enforced
    /// before writing (scope, target binding, precondition pins, transfer
    /// for deferrals, no self-approval, reference/cycle checks); a written
    /// approval may still become ineffective later when its target changes.
    pub fn approve(&self, req: ApproveRequest) -> Result<Record, StoreError> {
        validate_id(&req.host)?;
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let host_path = self.record_path(&req.host)?;
        let mut host = self.read_record(&host_path, Some(&req.host))?;
        check_generation(&host, req.if_generation)?;
        if is_content_frozen(host.status) {
            return Err(StoreError::ReadOnlyStatus(
                host.id.clone(),
                host.status.as_str().to_string(),
            ));
        }
        let all = self.read_all_map()?;
        let granted_at = req.granted_at.clone().unwrap_or_else(now_rfc3339);
        let approval = build_approval(&req, &host, &all, granted_at)?;
        host.approvals.push(approval);
        // Approval-bearing records are written as schema 2 so old binaries
        // fail closed instead of dropping the ruling on rewrite (KB-R49).
        host.schema_version = host.canonical_schema_version();
        host.generation += 1;
        let now = now_rfc3339();
        host.updated_at = now.clone();
        self.check_record_writable(&host, req.allow_secrets)?;
        self.write_record_unlocked(&host)?;
        // Expose the read-time state on the returned copy (never persisted).
        // Assess against the *current* clock: a past granted_at/expires_at
        // window must already read as expired (KB-R43).
        attach_approval_states(&mut host, &all, &now);
        Ok(host)
    }

    /// Effective approvals (by default) with their read-time state.
    ///
    /// `include_inactive` exposes every state, including deferrals with their
    /// distinct "not a pass" reason (KB-R44). Expiry uses `query.at` when
    /// given, never a hidden clock (KB-R43).
    pub fn approvals(&self, query: &ApprovalQuery) -> Result<Vec<ApprovalView>, StoreError> {
        let at = resolve_clock(query.at.as_deref())?;
        let all = self.read_all_map()?;
        let mut views = Vec::new();
        for host in all.values() {
            if let Some(filter) = &query.host {
                if &host.id != filter {
                    continue;
                }
            }
            for approval in &host.approvals {
                let mut approval = approval.clone();
                approval.state = Some(assess_approval(&approval, &host.id, host.status, &all, &at));
                if let Some(scope) = &query.scope {
                    // Scope membership alone is not coverage: the target
                    // identity must resolve to that record too (KB-R01).
                    let covered = all
                        .get(scope)
                        .is_some_and(|record| approval_covers(&approval, record));
                    if !covered {
                        continue;
                    }
                }
                if let Some(decision) = query.decision {
                    if approval.decision != decision {
                        continue;
                    }
                }
                if !query.include_inactive
                    && !approval.state.as_ref().is_some_and(ApprovalState::is_pass)
                {
                    continue;
                }
                views.push(ApprovalView {
                    host: host.id.clone(),
                    approval,
                });
            }
        }
        views.sort_by(|a, b| (&a.host, &a.approval.id).cmp(&(&b.host, &b.approval.id)));
        Ok(views)
    }

    /// True when `record_id` is covered by at least one currently-active
    /// approval. Deferred, rejected, expired and otherwise ineffective
    /// rulings never count (KB-R44).
    pub fn has_active_approval(&self, record_id: &str) -> Result<bool, StoreError> {
        Ok(self
            .approvals(&ApprovalQuery {
                scope: Some(record_id.to_string()),
                ..ApprovalQuery::default()
            })?
            .iter()
            .any(|view| {
                view.approval
                    .state
                    .as_ref()
                    .is_some_and(ApprovalState::is_pass)
            }))
    }

    /// Resolution classification of one record (KB-F03 / KB-R45).
    pub fn resolution(&self, id: &str) -> Result<Resolution, StoreError> {
        self.resolution_at(id, None)
    }

    /// Resolution classification with an injectable clock for deferral expiry.
    pub fn resolution_at(&self, id: &str, at: Option<&str>) -> Result<Resolution, StoreError> {
        let at = resolve_clock(at)?;
        let all = self.read_all_map()?;
        let record = all
            .get(id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        Ok(classify_resolution(record, &all, &at))
    }

    /// Conclusion -> evidence -> target chain for one record (KB-R50).
    pub fn evidence_chain(&self, id: &str) -> Result<EvidenceChain, StoreError> {
        let all = self.read_all_map()?;
        let record = all
            .get(id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        Ok(build_evidence_chain(record, &all))
    }

    /// Substring search over the canonical files with verified-first ranking.
    ///
    /// Ineffective `verified` records (KB-R11: dead evidence) are demoted to
    /// the unverified rank and flagged on the hit (`effective: false` plus
    /// the dead-evidence reason); every hit carries its assessment.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>, StoreError> {
        let records = self.read_all_sorted()?;
        let all: BTreeMap<String, Record> =
            records.iter().map(|r| (r.id.clone(), r.clone())).collect();
        let mut hits = search::apply(&records, query);
        for hit in &mut hits {
            if hit.status == Status::Verified {
                if let Some(record) = all.get(&hit.id) {
                    let assessment = assess_effectiveness(record, &all);
                    hit.effective = assessment.effective;
                    hit.effectiveness_reason = assessment.reason;
                }
            }
        }
        // Stable demotion: ineffective verified hits sink to the unverified
        // bucket, preserving apply()'s order (recency, then ID) inside it.
        hits.sort_by_key(|hit| {
            if hit.status == Status::Verified && !hit.effective {
                search::status_rank(Status::Unverified)
            } else {
                search::status_rank(hit.status)
            }
        });
        Ok(hits)
    }

    /// Rebuild `.kb/index.json` from the canonical files.
    pub fn reindex(&self) -> Result<Index, StoreError> {
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        self.reindex_unlocked()
    }

    /// Load `.kb/index.json`, failing on malformed content or versions.
    pub fn load_index(&self) -> Result<Index, StoreError> {
        self.check_dir_boundary()?;
        let path = self.index_path();
        // Never read through a symlink: `read_to_string` follows links.
        reject_symlink(&path)?;
        let content = fs::read_to_string(&path).map_err(|err| StoreError::IndexCorrupt {
            path: path.display().to_string(),
            reason: format!("cannot read index: {err}"),
        })?;
        let index: Index =
            serde_json::from_str(&content).map_err(|err| StoreError::IndexCorrupt {
                path: path.display().to_string(),
                reason: format!("malformed index: {err}"),
            })?;
        if index.version != INDEX_VERSION {
            return Err(StoreError::IndexCorrupt {
                path: path.display().to_string(),
                reason: format!(
                    "unknown index version {} (expected {INDEX_VERSION})",
                    index.version
                ),
            });
        }
        Ok(index)
    }

    /// Check every canonical file plus cross-references and the index.
    /// Never fails fast: all problems are collected into the report.
    ///
    /// Servability reuses the single read-time effectiveness assessment
    /// ([`assess_effectiveness`], KB-R11/R19..R22) — no second computation
    /// lives here. A `verified` record whose grounds are revoked,
    /// disputed, stale-pinned, incompletely pinned, unconfirmed past the
    /// depth/cycle bound, or legacy-fallen-back is reported as a *warning*
    /// (reads already refuse to serve it as valid, but the store is not
    /// corrupt: restore validity with re-verify, never by editing files
    /// to match). Structural problems — unparsable files, dangling
    /// references, missing verification fields, index drift — stay
    /// *errors* (reindex for drift, fix files for the rest). Healthy
    /// legacy records (pin-less but live) pass clean.
    pub fn validate(&self) -> Result<ValidationReport, StoreError> {
        self.validate_at(None)
    }

    /// Validate with an injectable expiry clock (`--at`), KB-R43.
    ///
    /// Expiry is evaluated against `at` (canonical UTC timestamp, default
    /// now) and reported separately from structural errors: an expired
    /// approval is a lifecycle state, not corruption.
    pub fn validate_at(&self, at: Option<&str>) -> Result<ValidationReport, StoreError> {
        let at = resolve_clock(at)?;
        let mut report = ValidationReport::default();
        let mut ids: BTreeMap<String, Record> = BTreeMap::new();
        for path in self.record_files()? {
            let stem = file_stem(&path);
            match self.read_record(&path, Some(&stem)) {
                Ok(record) => {
                    if ids.contains_key(&record.id) {
                        report.errors.push(format!(
                            "duplicate record id '{}' ({} and previous file)",
                            record.id,
                            path.display()
                        ));
                    }
                    ids.insert(record.id.clone(), record);
                }
                Err(err) => report.errors.push(format!("{}: {err}", path.display())),
            }
        }
        report.checked = ids.len() + report.errors.len();
        for record in ids.values() {
            for evidence_id in &record.evidence {
                // Dangling references stay errors in every status: no API
                // deletes canonical files, so a missing target means
                // out-of-band removal (an integrity violation), not a
                // lifecycle state. Servability of a verified citer is
                // additionally reported via the effectiveness warning
                // below, which reuses the read-time assessment.
                if !ids.contains_key(evidence_id) {
                    report.errors.push(format!(
                        "record '{}' cites missing evidence id '{evidence_id}'",
                        record.id
                    ));
                }
            }
            if let Some(target) = &record.superseded_by {
                if !ids.contains_key(target) {
                    report.errors.push(format!(
                        "record '{}' superseded_by missing id '{target}'",
                        record.id
                    ));
                }
            }
            if record.status == Status::Verified {
                if record.method.as_ref().map_or(true, |m| m.trim().is_empty()) {
                    report
                        .errors
                        .push(format!("verified record '{}' has no method", record.id));
                }
                if record.evidence.is_empty() {
                    report
                        .errors
                        .push(format!("verified record '{}' has no evidence", record.id));
                }
                // KB-R23: servability is the shared read-time assessment,
                // not a separate validity computation. API-reachable
                // ineffectiveness (revoked or disputed grounds, stale or
                // incomplete pins, depth/cycle cutoff leaving the grounds
                // unconfirmed, legacy fallback) warns — it never reads as
                // corruption, and it never presents the record as valid:
                // the warning states the record is not served as valid.
                // Restore with re-verify (reindex only refreshes the
                // index snapshot; index drift stays an error below).
                let assessment = assess_effectiveness(record, &ids);
                if !assessment.effective {
                    let reason = assessment.reason.as_deref().unwrap_or("unknown reason");
                    if assessment.legacy {
                        report.warnings.push(format!(
                            "verified record '{}' is currently ineffective (legacy verification without evidence pins): {reason} (not served as valid; re-verify to restore validity)",
                            record.id
                        ));
                    } else {
                        report.warnings.push(format!(
                            "verified record '{}' is currently ineffective: {reason} (not served as valid; re-verify to restore validity)",
                            record.id
                        ));
                    }
                }
            }
        }

        // `superseded_by` must form a DAG: a replacement chain that loops
        // back leaves "what replaces this" ambiguous, so no member of the
        // cycle can ever be read as currently effective knowledge. Report
        // each cycle once, starting from its smallest id (deterministic).
        let record_edges: BTreeMap<String, Vec<String>> = ids
            .iter()
            .filter_map(|(id, record)| {
                record
                    .superseded_by
                    .clone()
                    .map(|target| (id.clone(), vec![target]))
            })
            .collect();
        for cycle in cycle_paths(&record_edges) {
            let mut shown = cycle.clone();
            shown.push(cycle[0].clone());
            report.errors.push(format!(
                "superseded_by cycle: {} (replacement chain loops; break it by pointing one record at a live entry)",
                shown.join(" -> ")
            ));
        }

        // Owner-ruling lifecycle (KB-F01/F03, KB-R40..KB-R49): structural
        // problems are errors, lifecycle findings (target moved, dead
        // precondition, expiry, deferral) are warnings that are never a
        // pass. Expiry uses the injected clock `at`, not a hidden one.
        validate_approvals(&ids, &at, &mut report);

        match self.load_index() {
            Err(err) => report.errors.push(format!(
                "index {}: {err}; re-run `kb reindex` to regenerate",
                self.index_path().display()
            )),
            Ok(index) => {
                // Cross-check only: the index is never a source of truth, so
                // every drift found here is actionable via reindex, never by
                // editing canonical files to match the index (KB-R08).
                for record in ids.values() {
                    match index.find(&record.id) {
                        None => report.errors.push(format!(
                            "record '{}' missing from index (stale index: re-run `kb reindex` to regenerate)",
                            record.id
                        )),
                        Some(entry) if entry.generation != record.generation => {
                            report.errors.push(format!(
                                "record '{}' generation mismatch: canonical {}, index {} (stale index: re-run `kb reindex` to regenerate)",
                                record.id, record.generation, entry.generation
                            ));
                        }
                        Some(_) => {}
                    }
                }
                for entry in &index.entries {
                    if !ids.contains_key(&entry.id) {
                        report.errors.push(format!(
                            "index entry '{}' has no canonical file (stale index: re-run `kb reindex` to regenerate)",
                            entry.id
                        ));
                    }
                }
            }
        }
        Ok(report)
    }

    /// Export every record (front-matter fields plus body) as JSON.
    pub fn export_json(&self) -> Result<String, StoreError> {
        let records = self.read_all_sorted()?;
        Ok(serde_json::to_string_pretty(&records)?)
    }

    /// Import records exported with [`Store::export_json`]. Continues past
    /// per-record failures and reports them; duplicate IDs are errors.
    ///
    /// Import is never a promotion path: external `verified` records are
    /// demoted to `unverified` (keeping method / evidence / verifier / note
    /// as external reference data) unless `trust_verified` is set, which is
    /// reserved for restoring your own backups. Bookkeeping the importer
    /// must not forge (`generation`) is still reset to 0.
    ///
    /// `trust_verified` is an explicit operator trust designation for
    /// restoring your own backups: it preserves `verified` status only for
    /// records that satisfy the same mechanical evidence checks as
    /// [`Store::verify`] (no self-reference, every evidence ID exists, no
    /// invalidated / superseded / disputed evidence), resolved
    /// order-independently against the store plus the other records in the
    /// payload. It is NOT cryptographic proof of backup authenticity:
    /// anyone holding the export file can forge its bytes, so never enable
    /// it for foreign or otherwise untrusted payloads.
    ///
    /// Validation is two-pass and order-independent: every record is
    /// mechanically validated (including cross-references inside the payload)
    /// before anything is written, and — on the `--trust-verified` path — a
    /// record whose evidence or `superseded_by` target failed to import is
    /// itself an error, so a partial failure never leaves dependents
    /// dangling. (Untrusted imports demote instead of cascading; dangling
    /// references there are reported later by `validate`.) Duplicate IDs
    /// (against the store or inside the payload) are per-record errors,
    /// never silent overwrites.
    ///
    /// A record whose canonical file persisted but whose index refresh
    /// failed is counted as imported (it is saved) and reported distinctly
    /// in [`ImportReport::index_errors`] as a recoverable
    /// [`StoreError::IndexSync`]: re-run `kb reindex`, do not re-import
    /// (retrying hits the duplicate-ID guard).
    pub fn import_json(
        &self,
        payload: &str,
        allow_secrets: bool,
        trust_verified: bool,
    ) -> Result<ImportReport, StoreError> {
        let mut records: Vec<Record> = serde_json::from_str(payload)?;
        if !trust_verified {
            // Owner rulings never cross an untrusted import boundary
            // (KB-R48): drop them before validation so a foreign payload
            // cannot inject a ruling that scopes local records. Trusted
            // (own-backup) imports keep the declarations, which are still
            // re-assessed locally and never trusted as proof.
            for record in &mut records {
                record.approvals.clear();
            }
        }
        let _lock = LockGuard::acquire(&self.kb_dir())?;
        let mut report = ImportReport::default();
        // Per-record first errors, kept in payload order. `None` means the
        // record survived validation so far.
        let mut first_error: Vec<Option<String>> = vec![None; records.len()];
        let mut ok = vec![true; records.len()];
        let fail = |ok: &mut Vec<bool>,
                    first_error: &mut Vec<Option<String>>,
                    index: usize,
                    message: String| {
            ok[index] = false;
            if first_error[index].is_none() {
                first_error[index] = Some(message);
            }
        };

        // ---- Pass 1: mechanical per-record validation (order-independent).
        let mut seen_in_payload = std::collections::BTreeSet::new();
        for (index, record) in records.iter().enumerate() {
            let label = record_label(&record.id);
            if let Err(err) = self.check_imported(record, allow_secrets, None) {
                fail(
                    &mut ok,
                    &mut first_error,
                    index,
                    format!("record '{label}': {err}"),
                );
                continue;
            }
            // check_imported enforces a valid ID, so the canonical path
            // constructor cannot fail here.
            let path = self.record_path(&record.id)?;
            if path.exists() {
                fail(
                    &mut ok,
                    &mut first_error,
                    index,
                    format!("record '{label}': duplicate id"),
                );
                continue;
            }
            // Deferred writes (pass 2) mean a later payload twin no longer
            // collides with an already-written file: reject it explicitly so
            // a duplicate ID is always a per-record error, never a silent
            // overwrite. The first occurrence wins.
            if !seen_in_payload.insert(record.id.clone()) {
                fail(
                    &mut ok,
                    &mut first_error,
                    index,
                    format!("record '{label}': duplicate id"),
                );
            }
        }

        // All IDs present anywhere in the payload (valid or not).
        let payload_ids: std::collections::BTreeSet<String> =
            records.iter().map(|record| record.id.clone()).collect();

        // ---- Pass 1b/1c (`trust_verified` only): verify-equivalent
        // evidence acceptance plus cascade, to a fixpoint. A dependent of a
        // failed record is itself an error, so partial failure cannot leave
        // dangling evidence behind.
        if trust_verified {
            loop {
                // Currently surviving payload records, the in-payload half
                // of the order-independent evidence resolution.
                let mut survivors = BTreeMap::new();
                for (index, record) in records.iter().enumerate() {
                    if ok[index] {
                        survivors.insert(record.id.clone(), record.status);
                    }
                }
                let mut changed = false;
                for (index, record) in records.iter().enumerate() {
                    if !ok[index] {
                        continue;
                    }
                    let label = record_label(&record.id);
                    // Verify-equivalent mechanical conditions for records
                    // that keep `verified` (see `check_imported`).
                    if record.status == Status::Verified {
                        if let Err(err) =
                            self.check_imported(record, allow_secrets, Some(&survivors))
                        {
                            fail(
                                &mut ok,
                                &mut first_error,
                                index,
                                format!("record '{label}': {err}"),
                            );
                            changed = true;
                            continue;
                        }
                    }
                    // Cascade: every evidence / superseded_by edge must
                    // resolve to a surviving payload record or an existing
                    // canonical record. Edges into payload records that
                    // failed validation are errors (dependents of failed
                    // records fail too); edges missing everywhere keep the
                    // legacy behavior (reported later by `validate`).
                    let mut dangling: Option<String> = None;
                    for target in record.evidence.iter().chain(record.superseded_by.iter()) {
                        if survivors.contains_key(target) || self.canonical_exists(target) {
                            continue;
                        }
                        if payload_ids.contains(target) {
                            dangling = Some(format!(
                                "record '{label}': cites '{target}' which failed to import"
                            ));
                            break;
                        }
                    }
                    if let Some(message) = dangling {
                        fail(&mut ok, &mut first_error, index, message);
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
        }

        // ---- Pass 2: write survivors in payload order.
        for (index, mut record) in records.into_iter().enumerate() {
            if !ok[index] {
                continue;
            }
            let label = record_label(&record.id);
            // Import is never a promotion path: demote external `verified`
            // records to `unverified`, keeping method / evidence / verifier
            // / note as external reference data (KB-R02). The explicit
            // `trust_verified` opt-in (own backups only) preserves `verified`.
            if !trust_verified && record.status == Status::Verified {
                record.status = Status::Unverified;
            }
            // Normalize bookkeeping the importer must not forge.
            if !is_supported_schema(record.schema_version) {
                fail(
                    &mut ok,
                    &mut first_error,
                    index,
                    format!(
                        "record '{label}': unknown schema_version {}",
                        record.schema_version
                    ),
                );
                continue;
            }
            record.generation = 0;
            match self.write_record_unlocked(&record) {
                Ok(()) => report.imported += 1,
                // The canonical file already persisted: count the record as
                // saved and surface the stale index as a distinct
                // recoverable entry (reindex, never re-import).
                Err(StoreError::IndexSync {
                    id,
                    generation,
                    reason,
                }) => {
                    report.imported += 1;
                    report.index_errors.push(format!(
                        "record '{id}': canonical record persisted (generation {generation}) but the index update failed ({reason}); re-run `kb reindex` to regenerate the index, do not re-import"
                    ));
                }
                Err(err) => fail(
                    &mut ok,
                    &mut first_error,
                    index,
                    format!("record '{label}': {err}"),
                ),
            }
        }
        report.errors = first_error.into_iter().flatten().collect();
        Ok(report)
    }

    /// True when a canonical record file already exists for `id`.
    ///
    /// `false` covers missing files and IDs that cannot name a canonical
    /// path; callers only use this for references that already passed
    /// ID-shape validation.
    fn canonical_exists(&self, id: &str) -> bool {
        self.record_path(id)
            .map(|path| path.exists())
            .unwrap_or(false)
    }

    /// Read all canonical files, ordered by ID. Any corruption is an error.
    fn read_all_sorted(&self) -> Result<Vec<Record>, StoreError> {
        let mut records = Vec::new();
        for path in self.record_files()? {
            let stem = file_stem(&path);
            records.push(self.read_record(&path, Some(&stem))?);
        }
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(records)
    }

    /// All canonical files keyed by ID (for effectiveness resolution).
    fn read_all_map(&self) -> Result<BTreeMap<String, Record>, StoreError> {
        Ok(self
            .read_all_sorted()?
            .into_iter()
            .map(|record| (record.id.clone(), record))
            .collect())
    }

    /// Canonical `*.md` files directly under the knowledge directory.
    ///
    /// Fail closed: any symlink entry is an error, never silently followed
    /// or skipped. `WalkDir` with `follow_links(false)` still *lists*
    /// symlinks, and `is_file`/`is_dir`/`metadata` would follow them, so
    /// every entry is screened with [`reject_symlink`] first.
    fn record_files(&self) -> Result<Vec<PathBuf>, StoreError> {
        self.check_dir_boundary()?;
        let mut files = Vec::new();
        for entry in WalkDir::new(self.knowledge_dir())
            .min_depth(1)
            .max_depth(1)
            .follow_links(false)
        {
            let entry =
                entry.map_err(|err| StoreError::InvalidPath(format!("walk failed: {err}")))?;
            let path = entry.path().to_path_buf();
            reject_symlink(&path)?;
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("md") {
                files.push(path);
            }
        }
        files.sort();
        Ok(files)
    }

    /// Parse one canonical file with size, schema, and ID checks.
    fn read_record(&self, path: &Path, expected_id: Option<&str>) -> Result<Record, StoreError> {
        if let Some(id) = expected_id {
            validate_id(id)?;
        }
        // Belt and suspenders: `reject_symlink(path)` below only screens the
        // final component (the kernel still resolves symlinked parents), so
        // screen the store dirs too — a swapped `.kb`/`knowledge` must fail
        // even on direct reads that bypass `record_files`.
        self.check_dir_boundary()?;
        // Never read through a symlink: `metadata`/`is_file` follow links.
        reject_symlink(path)?;
        let metadata = fs::metadata(path).map_err(|_| StoreError::NotFound(path_label(path)))?;
        if metadata.len() > MAX_FILE_BYTES {
            return Err(StoreError::TooLarge(format!(
                "{} is {} bytes (limit {MAX_FILE_BYTES})",
                path.display(),
                metadata.len()
            )));
        }
        let content = fs::read_to_string(path).map_err(|err| StoreError::Corrupt {
            path: path.display().to_string(),
            reason: format!("cannot read as UTF-8: {err}"),
        })?;
        let record = Record::parse_canonical(path, &content)?;
        if let Some(expected) = expected_id {
            if record.id != expected {
                return Err(corrupt(
                    path,
                    format!("id '{}' does not match filename '{expected}'", record.id),
                ));
            }
        }
        Ok(record)
    }

    /// Enforce size limits and secret refusal before a write.
    ///
    /// Secret scanning covers the record's full persisted string surface
    /// (see [`record_contains_secret`]); ID-only cross-references
    /// (`related` / `evidence` / `supersedes` / `superseded_by`) are
    /// validated IDs, not free text, and are not scanned. Rejections name
    /// only the record ID and never echo the matched content.
    fn check_record_writable(
        &self,
        record: &Record,
        allow_secrets: bool,
    ) -> Result<(), StoreError> {
        if record.body.len() > MAX_BODY_BYTES {
            return Err(StoreError::TooLarge(format!(
                "record '{}' body is {} bytes (limit {MAX_BODY_BYTES})",
                record.id,
                record.body.len()
            )));
        }
        if !allow_secrets && record_contains_secret(record) {
            return Err(StoreError::SecretDetected(format!(
                "record '{}'",
                record.id
            )));
        }
        Ok(())
    }

    /// Validate an imported record (ID, schema, sizes, secrets).
    ///
    /// `trust_peers` carries the `--trust-verified` evidence-acceptance
    /// context: `Some` maps the IDs of the payload records that survived
    /// validation so far to their imported statuses. It is deliberately an
    /// inline parameter of this import-only check, not a helper shared with
    /// [`Store::verify`]: the same mechanical conditions are enforced, but
    /// resolution additionally covers in-payload peers so validation stays
    /// order-independent.
    fn check_imported(
        &self,
        record: &Record,
        allow_secrets: bool,
        trust_peers: Option<&BTreeMap<String, Status>>,
    ) -> Result<(), StoreError> {
        validate_id(&record.id)?;
        if !is_supported_schema(record.schema_version) {
            return Err(StoreError::UnknownSchema(record.schema_version));
        }
        if record.title.trim().is_empty() {
            return Err(StoreError::Corrupt {
                path: "<import>".to_string(),
                reason: "title must not be empty".to_string(),
            });
        }
        // P1: reference fields must be ID-shaped on import as well; free
        // text persisted here would bypass both validation and secret scan.
        // KB-R16: never echo the rejected value (import payloads are a
        // trust boundary); name the field and the validated record id only.
        for (field, values) in [
            ("related", record.related.as_slice()),
            ("evidence", record.evidence.as_slice()),
        ] {
            for value in values {
                validate_id(value).map_err(|_| StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!(
                        "record '{}' has invalid reference in '{field}': {ID_SHAPE_HINT}",
                        record.id
                    ),
                })?;
            }
        }
        for (field, target) in [
            ("supersedes", record.supersedes.as_ref()),
            ("superseded_by", record.superseded_by.as_ref()),
        ] {
            if let Some(value) = target {
                validate_id(value).map_err(|_| StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!(
                        "record '{}' has invalid reference in '{field}': {ID_SHAPE_HINT}",
                        record.id
                    ),
                })?;
            }
        }
        // Approval id slots are ID-shaped too; free text there would bypass
        // validation and secret scanning (KB-R48). Lifecycle rules are
        // re-checked by `validate` after import.
        for approval in &record.approvals {
            let check = |value: &str, field: &str| {
                validate_id(value).map_err(|_| StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!(
                        "record '{}' approval '{}' has invalid reference in '{field}': {ID_SHAPE_HINT}",
                        record.id, approval.id
                    ),
                })
            };
            check(&approval.id, "approval id")?;
            for entry in &approval.scope {
                check(entry, "approval scope")?;
            }
            for pin in &approval.preconditions {
                check(&pin.id, "approval precondition")?;
            }
            if approval.target.kind == ApprovalTargetKind::Record {
                check(&approval.target.value, "approval target")?;
            }
        }
        self.check_record_writable(record, allow_secrets)?;
        // Import is a trust boundary: foreign payloads must satisfy the same
        // promotion invariants as the verify/supersede gates (KBINFRA-02).
        if record.status == Status::Verified {
            // P2: imported methods must also pass the self-claim gate.
            if let Some(m) = record.method.as_deref() {
                reject_self_claim(m).map_err(|_| StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!(
                        "imported verified record '{}' uses a self-claim method",
                        record.id
                    ),
                })?;
            }
            if !record
                .method
                .as_deref()
                .is_some_and(|m| !m.trim().is_empty())
            {
                return Err(StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!("imported verified record '{}' has no method", record.id),
                });
            }
            if record.evidence.is_empty() {
                return Err(StoreError::Corrupt {
                    path: "<import>".to_string(),
                    reason: format!("imported verified record '{}' has no evidence", record.id),
                });
            }
            // `--trust-verified` evidence acceptance (KB-R13): verify-
            // equivalent mechanical conditions for records that keep
            // `verified`. Status resolves order-independently against the
            // surviving in-payload peers first, then the existing canonical
            // records (read through the canonical path, like `verify`).
            // Unlike `verify`, disputed evidence is refused as well: the
            // operator restoring a backup must be able to tell that every
            // preserved verification still rests on live grounds.
            if let Some(peers) = trust_peers {
                for evidence_id in &record.evidence {
                    if evidence_id == &record.id {
                        return Err(StoreError::SelfClaim(format!(
                            "imported verified record '{}' cites itself as evidence",
                            record.id
                        )));
                    }
                    let target = peers.get(evidence_id).copied().or_else(|| {
                        self.record_path(evidence_id)
                            .ok()
                            .and_then(|path| self.read_record(&path, Some(evidence_id)).ok())
                            .map(|evidence| evidence.status)
                    });
                    match target {
                        None => {
                            return Err(StoreError::UnknownEvidence(evidence_id.clone()));
                        }
                        Some(Status::Invalidated | Status::Superseded) => {
                            return Err(StoreError::RevokedEvidence(evidence_id.clone()));
                        }
                        Some(Status::Disputed) => {
                            return Err(StoreError::Corrupt {
                                path: "<import>".to_string(),
                                reason: format!(
                                    "imported verified record '{}' cites disputed evidence '{evidence_id}'",
                                    record.id
                                ),
                            });
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        if record.status == Status::Superseded && record.superseded_by.is_none() {
            return Err(StoreError::Corrupt {
                path: "<import>".to_string(),
                reason: format!(
                    "imported superseded record '{}' has no superseded_by",
                    record.id
                ),
            });
        }
        let rendered = record.render_canonical()?;
        if rendered.len() as u64 > MAX_FILE_BYTES {
            return Err(StoreError::TooLarge(format!(
                "record '{}' renders to {} bytes (limit {MAX_FILE_BYTES})",
                record.id,
                rendered.len()
            )));
        }
        Ok(())
    }

    /// Core transition: generation check + state-machine edge + bookkeeping.
    /// The caller writes the record afterwards.
    fn transition_unlocked(
        &self,
        record: &mut Record,
        to: Status,
        if_generation: Option<u64>,
    ) -> Result<(), StoreError> {
        check_generation(record, if_generation)?;
        let from = record.status;
        if !can_transition(from, to) {
            return Err(StoreError::InvalidTransition {
                id: record.id.clone(),
                from: from.as_str().to_string(),
                to: to.as_str().to_string(),
            });
        }
        record.status = to;
        record.generation += 1;
        record.updated_at = now_rfc3339();
        Ok(())
    }

    /// Serialize, size-check, and atomically persist one record, then
    /// refresh the index snapshot.
    fn write_record_unlocked(&self, record: &Record) -> Result<(), StoreError> {
        // Screen swapped store dirs: `atomic_write` only screens the final
        // destination component, not symlinked parents.
        self.check_dir_boundary()?;
        let rendered = record.render_canonical()?;
        if rendered.len() as u64 > MAX_FILE_BYTES {
            return Err(StoreError::TooLarge(format!(
                "record '{}' renders to {} bytes (limit {MAX_FILE_BYTES})",
                record.id,
                rendered.len()
            )));
        }
        let path = self.record_path(&record.id)?;
        atomic_write(&path, rendered.as_bytes())?;
        // The canonical write above already succeeded, so a reindex failure
        // must not masquerade as a failed write (the new generation is
        // already bumped on disk). Report it distinctly so callers recover
        // with `kb reindex` instead of retrying the mutation (KB-R07).
        self.reindex_unlocked()
            .map_err(|err| StoreError::IndexSync {
                id: record.id.clone(),
                generation: record.generation,
                reason: err.to_string(),
            })?;
        Ok(())
    }

    /// Rebuild the index snapshot (caller must hold the lock).
    fn reindex_unlocked(&self) -> Result<Index, StoreError> {
        let records = self.read_all_sorted()?;
        let index = Index::from_records(&records);
        let payload = serde_json::to_string_pretty(&index)?;
        atomic_write(&self.index_path(), payload.as_bytes())?;
        Ok(index)
    }
}

/// Display label for a record ID that may itself be missing/invalid.
///
/// D-2: never echo an unvalidated foreign ID (it may carry secret-like
/// content); use a static placeholder unless the ID is well-formed.
fn record_label(id: &str) -> String {
    if id.is_empty() {
        "<missing id>".to_string()
    } else if validate_id(id).is_ok() {
        id.to_string()
    } else {
        "<invalid id>".to_string()
    }
}

/// File-stem string of a record path ("" when missing/non-UTF8).
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string()
}

/// Refuse `--if-generation` mismatches.
fn check_generation(record: &Record, if_generation: Option<u64>) -> Result<(), StoreError> {
    if let Some(expected) = if_generation {
        if record.generation != expected {
            return Err(StoreError::GenerationConflict {
                id: record.id.clone(),
                expected,
                actual: record.generation,
            });
        }
    }
    Ok(())
}

/// Maximum evidence-chain depth for effectiveness resolution (KB-R11).
///
/// Chains deeper than this never resolve effective (KB-R20): the subtree
/// beyond the bound is unconfirmed, so readers stay conservative. The bound
/// only stops pathological or adversarial graphs, since every hop re-reads
/// from the same map.
const MAX_EFFECTIVENESS_DEPTH: usize = 32;

/// Read-time effectiveness of a `verified` record (KB-R11).
///
/// Pure recomputation over `all` (no cache, no writes): a verified record
/// is effective only while every cited evidence record is present, live
/// (`invalidated`/`superseded`/`disputed` deaden per KB-R11/R19;
/// `unverified` stays usable so promotion never becomes a verified-only
/// circularity), transitively effective, and — when verify-time pins exist
/// — covered by an exact pin set (one pin per evidence ID, no duplicates
/// or extras) whose content hash still matches (KB-R12/KB-R22). Records
/// verified before pinning fall back to the live-status check and report
/// `legacy: true`. Reference cycles and the depth bound never resolve
/// effective: a cutoff means the subtree beyond is unconfirmed, so readers
/// stay conservative (KB-R20/R21).
fn assess_effectiveness(record: &Record, all: &BTreeMap<String, Record>) -> Effectiveness {
    debug_assert_eq!(record.status, Status::Verified);
    let mut visiting = Vec::new();
    let legacy = record
        .verification
        .as_ref()
        .and_then(|v| v.evidence_pins.as_ref())
        .is_none();
    match check_evidence(record, all, &mut visiting, 0) {
        None => Effectiveness {
            effective: true,
            reason: None,
            legacy,
        },
        Some(reason) => Effectiveness {
            effective: false,
            reason: Some(reason),
            legacy,
        },
    }
}

/// Dead-evidence reason for `record`, or `None` when it stays servable.
/// `visiting` is the current resolution path (cycle guard); `depth` is
/// bounded by [`MAX_EFFECTIVENESS_DEPTH`].
fn check_evidence(
    record: &Record,
    all: &BTreeMap<String, Record>,
    visiting: &mut Vec<String>,
    depth: usize,
) -> Option<String> {
    visiting.push(record.id.clone());
    let outcome = check_evidence_inner(record, all, visiting, depth);
    visiting.pop();
    outcome
}

fn check_evidence_inner(
    record: &Record,
    all: &BTreeMap<String, Record>,
    visiting: &mut Vec<String>,
    depth: usize,
) -> Option<String> {
    // Defense in depth (review FOLLOW_UP): a `verified` record with no
    // evidence at all is never servable, even though `verify` refuses to
    // create one (reachable only via out-of-band canonical edit).
    if record.evidence.is_empty() {
        return Some(format!(
            "verified record '{}' cites no evidence (re-verify to restore validity)",
            record.id
        ));
    }
    // Pin-set completeness (KB-R22/KB-R12): a present pin set must
    // correspond exactly to the cited evidence — one pin per evidence ID,
    // no duplicates, no extras. Generation skew alone is ignored (the
    // content hash is the identity across export/import roundtrips, where
    // import resets generations); a missing pin or hash mismatch deadens.
    // Legacy records (pins absent) skip this and fall back to the
    // live-status check below.
    let pin_list: Option<&[EvidencePin]> = record
        .verification
        .as_ref()
        .and_then(|v| v.evidence_pins.as_deref());
    if let Some(pin_list) = pin_list {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for pin in pin_list {
            if !seen.insert(pin.id.as_str()) {
                return Some(format!(
                    "duplicate verification pin for '{}' (cited by '{}') (re-verify to restore validity)",
                    pin.id, record.id
                ));
            }
            if !record.evidence.iter().any(|e| e == &pin.id) {
                return Some(format!(
                    "verification pins '{}' which '{}' does not cite (re-verify to restore validity)",
                    pin.id, record.id
                ));
            }
        }
    }
    let pins: BTreeMap<&str, &EvidencePin> = pin_list
        .unwrap_or_default()
        .iter()
        .map(|pin| (pin.id.as_str(), pin))
        .collect();
    for evidence_id in &record.evidence {
        let Some(evidence) = all.get(evidence_id) else {
            return Some(format!(
                "evidence '{evidence_id}' is missing (cited by '{}')",
                record.id
            ));
        };
        // Revoked or disputed grounds deaden readers (KB-R11/R19):
        // `invalidated`/`superseded` are terminal revocations, and a
        // dispute means the grounds are currently unconfirmed. Unverified
        // evidence stays usable so promotion never becomes a
        // verified-only circularity. No canonical mutation: this only
        // affects the read-time assessment.
        match evidence.status {
            Status::Invalidated | Status::Superseded | Status::Disputed => {
                return Some(format!(
                    "evidence '{evidence_id}' is {} (cited by '{}')",
                    evidence.status.as_str(),
                    record.id
                ));
            }
            Status::Unverified | Status::Verified => {}
        }
        // Pin checks run on every edge (KB-R21), even when the depth/cycle
        // cutoff below stops deeper recursion: presence, then identity.
        if pin_list.is_some() {
            let Some(pin) = pins.get(evidence_id.as_str()) else {
                return Some(format!(
                    "evidence '{evidence_id}' has no verification pin (cited by '{}') (re-verify to restore validity)",
                    record.id
                ));
            };
            // Pin check (KB-R12): the content hash is the real identity — a
            // generation skew alone (e.g. import resetting generation to 0)
            // stays effective while the content is identical. A hash mismatch
            // means the evidence changed since verification: re-verify.
            let current = content_hash(evidence);
            if pin.content_hash != current {
                return Some(format!(
                    "evidence '{evidence_id}' changed since verification of '{}' (re-verify to restore validity)",
                    record.id
                ));
            }
        }
        // Transitive resolution (KB-R11/R20/R21): verified evidence must
        // itself be effective. The bound and the cycle guard stop
        // pathological graphs from hanging; a cutoff never resolves
        // effective — the subtree beyond is unconfirmed, so the reader is
        // conservative (ineffective) rather than servable by default.
        if evidence.status == Status::Verified {
            if visiting.contains(evidence_id) {
                return Some(format!(
                    "evidence '{evidence_id}' is part of a reference cycle (cited by '{}'): effectiveness unconfirmed",
                    record.id
                ));
            }
            if depth >= MAX_EFFECTIVENESS_DEPTH {
                return Some(format!(
                    "evidence '{evidence_id}' exceeds depth limit, unverified beyond (cited by '{}')",
                    record.id
                ));
            }
            if let Some(inner) = check_evidence(evidence, all, visiting, depth + 1) {
                return Some(format!(
                    "evidence '{evidence_id}' is not currently effective: {inner}"
                ));
            }
        }
    }
    None
}

/// Resolve the evaluation clock: a validated injected `--at`, else now.
fn resolve_clock(at: Option<&str>) -> Result<String, StoreError> {
    match at {
        Some(value) => {
            if !is_timestamp(value) {
                return Err(StoreError::InvalidApproval(
                    "clock must be UTC RFC 3339 'YYYY-MM-DDTHH:MM:SSZ'".to_string(),
                ));
            }
            Ok(value.to_string())
        }
        None => Ok(now_rfc3339()),
    }
}

/// True for an explicit Issue reference (`#41` or `41`), the only form that
/// can represent an Issue closure. It never counts as a technical
/// resolution (KB-R45).
fn is_issue_ref(value: &str) -> bool {
    let digits = value.strip_prefix('#').unwrap_or(value);
    !digits.is_empty() && digits.len() <= 20 && digits.chars().all(|c| c.is_ascii_digit())
}

/// Outgoing lifecycle edges of one approval (transfer / resolution /
/// supersession), used for cycle detection (KB-R47).
fn approval_out_edges(approval: &Approval) -> Vec<String> {
    let mut out = Vec::new();
    for value in [
        approval.transfer.as_ref(),
        approval.resolved_by.as_ref(),
        approval.superseded_by.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        out.push(value.clone());
    }
    out
}

/// Lifecycle graph of every approval in the store.
fn approval_edges(all: &BTreeMap<String, Record>) -> BTreeMap<String, Vec<String>> {
    let mut edges = BTreeMap::new();
    for record in all.values() {
        for approval in &record.approvals {
            edges.insert(approval.id.clone(), approval_out_edges(approval));
        }
    }
    edges
}

/// Simple cycles in a directed graph, each canonicalized to start at its
/// smallest node and reported once (deterministic).
fn cycle_paths(edges: &BTreeMap<String, Vec<String>>) -> Vec<Vec<String>> {
    fn walk(
        node: &str,
        edges: &BTreeMap<String, Vec<String>>,
        path: &mut Vec<String>,
        found: &mut BTreeSet<Vec<String>>,
    ) {
        if path.len() > 64 {
            return;
        }
        for next in edges.get(node).into_iter().flatten() {
            if let Some(pos) = path.iter().position(|entry| entry == next) {
                let mut cycle = path[pos..].to_vec();
                if let Some((min, _)) = cycle.iter().enumerate().min_by_key(|(_, value)| *value) {
                    cycle.rotate_left(min);
                }
                found.insert(cycle);
            } else {
                path.push(next.clone());
                walk(next, edges, path, found);
                path.pop();
            }
        }
    }
    let mut found = BTreeSet::new();
    let mut path = Vec::new();
    for start in edges.keys() {
        path.push(start.clone());
        walk(start, edges, &mut path, &mut found);
        path.pop();
    }
    found.into_iter().collect()
}

/// The first cycle reachable from `start`, if any.
fn reachable_cycle(start: &str, edges: &BTreeMap<String, Vec<String>>) -> Option<Vec<String>> {
    let mut reachable = BTreeSet::new();
    let mut stack = vec![start.to_string()];
    while let Some(node) = stack.pop() {
        if !reachable.insert(node.clone()) {
            continue;
        }
        for next in edges.get(&node).into_iter().flatten() {
            stack.push(next.clone());
        }
    }
    let sub: BTreeMap<String, Vec<String>> = edges
        .iter()
        .filter(|(node, _)| reachable.contains(*node))
        .map(|(node, targets)| {
            (
                node.clone(),
                targets
                    .iter()
                    .filter(|target| reachable.contains(*target))
                    .cloned()
                    .collect(),
            )
        })
        .collect();
    cycle_paths(&sub).into_iter().next()
}

/// Build one approval from a request, enforcing every structural rule that
/// can be decided at grant time (KB-R40..KB-R48).
fn build_approval(
    req: &ApproveRequest,
    host: &Record,
    all: &BTreeMap<String, Record>,
    granted_at: String,
) -> Result<Approval, StoreError> {
    let invalid =
        |reason: String| StoreError::InvalidApproval(format!("host '{}': {reason}", host.id));
    validate_id(&req.id).map_err(|_| invalid(format!("approval id {ID_SHAPE_HINT}")))?;
    if all
        .values()
        .any(|record| record.approvals.iter().any(|a| a.id == req.id))
    {
        return Err(invalid(format!("approval id '{}' already exists", req.id)));
    }
    if req.scope.is_empty() {
        return Err(invalid("scope must not be empty".to_string()));
    }
    for entry in &req.scope {
        validate_id(entry).map_err(|_| invalid(format!("scope entry {ID_SHAPE_HINT}")))?;
        if !all.contains_key(entry.as_str()) {
            return Err(StoreError::NotFound(entry.clone()));
        }
    }
    if req.scope.iter().any(|entry| entry == &host.id) {
        return Err(invalid(
            "an approval cannot scope its own host record".to_string(),
        ));
    }
    if req.target.value.trim().is_empty() {
        return Err(invalid("target value must not be empty".to_string()));
    }
    match req.target.kind {
        ApprovalTargetKind::Record => {
            validate_id(&req.target.value)
                .map_err(|_| invalid(format!("target record id {ID_SHAPE_HINT}")))?;
            if !all.contains_key(req.target.value.as_str()) {
                return Err(StoreError::NotFound(req.target.value.clone()));
            }
            if req.target.value == host.id {
                return Err(invalid(
                    "an approval cannot target its own host record".to_string(),
                ));
            }
            if !req.scope.contains(&req.target.value) {
                return Err(invalid("target record must be listed in scope".to_string()));
            }
        }
        ApprovalTargetKind::Commit => {
            let referenced = req.scope.iter().any(|entry| {
                all.get(entry.as_str())
                    .is_some_and(|record| record.commits.iter().any(|c| c == &req.target.value))
            });
            if !referenced {
                return Err(invalid(format!(
                    "commit target '{}' is not referenced by any scoped record",
                    req.target.value
                )));
            }
        }
    }
    let mut pins: Vec<EvidencePin> = Vec::new();
    let mut seen = BTreeSet::new();
    for id in &req.preconditions {
        validate_id(id).map_err(|_| invalid(format!("precondition id {ID_SHAPE_HINT}")))?;
        if !seen.insert(id.clone()) {
            return Err(invalid(format!("duplicate precondition '{id}'")));
        }
        if id == &host.id {
            return Err(invalid(
                "an approval cannot cite its own host as a precondition".to_string(),
            ));
        }
        let evidence = all
            .get(id.as_str())
            .ok_or_else(|| StoreError::UnknownEvidence(id.clone()))?;
        if matches!(evidence.status, Status::Invalidated | Status::Superseded) {
            return Err(StoreError::RevokedEvidence(id.clone()));
        }
        if evidence.status == Status::Disputed {
            return Err(StoreError::DisputedEvidence(id.clone()));
        }
        pins.push(EvidencePin {
            id: id.clone(),
            generation: evidence.generation,
            content_hash: content_hash(evidence),
        });
    }
    // A record target is always identity-pinned by the store itself, so a
    // caller cannot claim to have reviewed a different version (KB-R40).
    if req.target.kind == ApprovalTargetKind::Record && !seen.contains(&req.target.value) {
        let target = &all[&req.target.value];
        pins.push(EvidencePin {
            id: target.id.clone(),
            generation: target.generation,
            content_hash: content_hash(target),
        });
    }
    if req.granted_by.trim().is_empty() {
        return Err(invalid(
            "granted_by must not be empty (it is an unauthenticated label)".to_string(),
        ));
    }
    if !is_timestamp(&granted_at) {
        return Err(invalid(
            "granted_at must be UTC RFC 3339 'YYYY-MM-DDTHH:MM:SSZ'".to_string(),
        ));
    }
    if let Some(expires_at) = &req.expires_at {
        if !is_timestamp(expires_at) {
            return Err(invalid(
                "expires_at must be UTC RFC 3339 'YYYY-MM-DDTHH:MM:SSZ'".to_string(),
            ));
        }
        if expires_at.as_str() <= granted_at.as_str() {
            return Err(invalid("expires_at must be after granted_at".to_string()));
        }
    }
    if req.decision == ApprovalDecision::Deferred
        && req
            .transfer
            .as_deref()
            .map_or(true, |t| t.trim().is_empty())
    {
        return Err(invalid(
            "deferred approval requires a non-empty transfer target".to_string(),
        ));
    }
    let known_approval = |value: &str| {
        all.values()
            .any(|record| record.approvals.iter().any(|a| a.id == value))
    };
    for (field, value, allow_issue) in [
        ("resolved_by", req.resolved_by.as_deref(), true),
        ("superseded_by", req.superseded_by.as_deref(), false),
    ] {
        if let Some(value) = value {
            if value.trim().is_empty() {
                return Err(invalid(format!("{field} must not be empty")));
            }
            if value == req.id {
                return Err(invalid(format!(
                    "{field} cannot reference the approval itself"
                )));
            }
            if !known_approval(value) && !(allow_issue && is_issue_ref(value)) {
                return Err(StoreError::UnknownApproval(value.to_string()));
            }
        }
    }
    let approval = Approval {
        id: req.id.clone(),
        decision: req.decision,
        scope: req.scope.clone(),
        target: req.target.clone(),
        preconditions: pins,
        granted_by: req.granted_by.clone(),
        granted_at,
        expires_at: req.expires_at.clone(),
        transfer: req.transfer.clone(),
        residual_risks: req.residual_risks.clone(),
        resolved_by: req.resolved_by.clone(),
        superseded_by: req.superseded_by.clone(),
        state: None,
    };
    let mut edges = approval_edges(all);
    edges.insert(approval.id.clone(), approval_out_edges(&approval));
    if reachable_cycle(&approval.id, &edges).is_some() {
        return Err(invalid(
            "approval transfer/resolution chain would form a cycle".to_string(),
        ));
    }
    Ok(approval)
}

/// Read-time state of one approval (KB-F01 / KB-R40..R49).
///
/// Never persists anything: it is a pure recomputation over the current
/// records. Deferred and rejected rulings are `Ineffective` with a distinct
/// class, so no caller can mistake them for a pass.
fn assess_approval(
    approval: &Approval,
    host_id: &str,
    host_status: Status,
    all: &BTreeMap<String, Record>,
    at: &str,
) -> ApprovalState {
    use ApprovalErrorClass as Class;
    use ApprovalStatus as St;
    if let Some(next) = &approval.superseded_by {
        return ApprovalState {
            status: St::Superseded,
            reason: Some(format!("superseded by '{next}'")),
            class: None,
        };
    }
    if let Some(resolver) = &approval.resolved_by {
        if is_issue_ref(resolver) {
            return ApprovalState::ineffective(
                St::Revoked,
                Class::IssueCloseNotResolution,
                format!(
                    "Issue '{resolver}' is closed (an Issue close is not a technical resolution)"
                ),
            );
        }
        return ApprovalState {
            status: St::Superseded,
            reason: Some(format!("resolved by '{resolver}'")),
            class: None,
        };
    }
    if matches!(
        host_status,
        Status::Invalidated | Status::Superseded | Status::Disputed
    ) {
        return ApprovalState {
            status: St::Revoked,
            reason: Some(format!(
                "host record '{host_id}' is {}",
                host_status.as_str()
            )),
            class: None,
        };
    }
    match approval.target.kind {
        ApprovalTargetKind::Record => {
            let target_id = &approval.target.value;
            match all.get(target_id) {
                None => {
                    return ApprovalState::ineffective(
                        St::Ineffective,
                        Class::MissingTarget,
                        format!("target record '{target_id}' is missing"),
                    )
                }
                Some(target) => {
                    if matches!(
                        target.status,
                        Status::Invalidated | Status::Superseded | Status::Disputed
                    ) {
                        return ApprovalState::ineffective(
                            St::Ineffective,
                            Class::TargetNotLive,
                            format!("target record '{target_id}' is {}", target.status.as_str()),
                        );
                    }
                    let Some(pin) = approval
                        .preconditions
                        .iter()
                        .find(|pin| &pin.id == target_id)
                    else {
                        return ApprovalState::ineffective(
                            St::Ineffective,
                            Class::UnpinnedTarget,
                            format!("target record '{target_id}' is not pinned (re-approve)"),
                        );
                    };
                    if pin.content_hash != content_hash(target) {
                        return ApprovalState::ineffective(
                            St::Ineffective,
                            Class::TargetMismatch,
                            format!(
                                "target record '{target_id}' changed since approval (reuse across versions is rejected)"
                            ),
                        );
                    }
                }
            }
        }
        ApprovalTargetKind::Commit => {
            let sha = &approval.target.value;
            let referenced = approval.scope.iter().any(|entry| {
                all.get(entry.as_str())
                    .is_some_and(|record| record.commits.iter().any(|commit| commit == sha))
            });
            if !referenced {
                return ApprovalState::ineffective(
                    St::Ineffective,
                    Class::TargetMismatch,
                    format!("commit '{sha}' is not referenced by any scoped record"),
                );
            }
        }
    }
    for pin in &approval.preconditions {
        match all.get(&pin.id) {
            None => {
                return ApprovalState::ineffective(
                    St::Ineffective,
                    Class::MissingPrecondition,
                    format!("precondition '{}' is missing", pin.id),
                )
            }
            Some(evidence) => {
                if matches!(
                    evidence.status,
                    Status::Invalidated | Status::Superseded | Status::Disputed
                ) {
                    return ApprovalState::ineffective(
                        St::Ineffective,
                        Class::DeadPrecondition,
                        format!("precondition '{}' is {}", pin.id, evidence.status.as_str()),
                    );
                }
                if pin.content_hash != content_hash(evidence) {
                    return ApprovalState::ineffective(
                        St::Ineffective,
                        Class::PreconditionMismatch,
                        format!("precondition '{}' changed since approval", pin.id),
                    );
                }
            }
        }
    }
    // An evaluation clock before the grant time is never effective
    // (KB-R02): granted_at is a lower bound, expires_at an upper one.
    if is_timestamp(&approval.granted_at) && at < approval.granted_at.as_str() {
        return ApprovalState::ineffective(
            St::Ineffective,
            Class::NotYetValid,
            format!(
                "clock '{at}' is before granted_at '{}'",
                approval.granted_at
            ),
        );
    }
    if let Some(expires_at) = &approval.expires_at {
        if expires_at.as_str() <= at {
            let mut reason = format!("expired at '{expires_at}'");
            if approval.decision == ApprovalDecision::Deferred {
                if let Some(transfer) = &approval.transfer {
                    reason.push_str(&format!(" (deferred to '{transfer}' was never a pass)"));
                }
            }
            return ApprovalState::ineffective(St::Expired, Class::Expired, reason);
        }
    }
    match approval.decision {
        ApprovalDecision::Rejected => ApprovalState::ineffective(
            St::Ineffective,
            Class::RejectedNotPass,
            "owner decision is rejected (not a pass)".to_string(),
        ),
        ApprovalDecision::Deferred => {
            let reason = match approval.transfer.as_deref() {
                Some(transfer) if !transfer.trim().is_empty() => {
                    format!("deferred to '{transfer}' (not a pass)")
                }
                _ => "deferred without a transfer target (not a pass)".to_string(),
            };
            ApprovalState::ineffective(St::Ineffective, Class::DeferredNotPass, reason)
        }
        ApprovalDecision::Approved => ApprovalState::active(),
    }
}

/// Attach read-time states to every hosted approval (never persisted).
fn attach_approval_states(record: &mut Record, all: &BTreeMap<String, Record>, at: &str) {
    if record.approvals.is_empty() {
        return;
    }
    let host_id = record.id.clone();
    let host_status = record.status;
    for approval in &mut record.approvals {
        approval.state = Some(assess_approval(approval, &host_id, host_status, all, at));
    }
}

/// Every approval that actually covers `record`, with its host record.
///
/// Coverage = listed in `scope` AND the target identity resolves to the
/// record; scope membership alone never covers a different target (KB-R01).
fn scoped_approvals<'a>(
    record: &Record,
    all: &'a BTreeMap<String, Record>,
) -> Vec<(&'a Record, &'a Approval)> {
    all.values()
        .flat_map(|host| host.approvals.iter().map(move |approval| (host, approval)))
        .filter(|(_, approval)| approval_covers(approval, record))
        .collect()
}

/// True when `approval` applies to `record`: in scope and target-bound.
fn approval_covers(approval: &Approval, record: &Record) -> bool {
    if !approval.scope.iter().any(|entry| entry == &record.id) {
        return false;
    }
    match approval.target.kind {
        ApprovalTargetKind::Record => approval.target.value == record.id,
        ApprovalTargetKind::Commit => record
            .commits
            .iter()
            .any(|commit| commit == &approval.target.value),
    }
}

/// Resolution classification (KB-F03 / KB-R45). A deferral, a transfer, an
/// Issue closure, unverified and unimplemented are all distinct from a real
/// technical resolution, and only the latter is a pass.
fn classify_resolution(record: &Record, all: &BTreeMap<String, Record>, at: &str) -> Resolution {
    let mut deferral: Option<(String, String)> = None;
    let mut issue_close: Option<String> = None;
    for (host, approval) in scoped_approvals(record, all) {
        let state = assess_approval(approval, &host.id, host.status, all, at);
        if approval.decision == ApprovalDecision::Deferred
            && approval
                .transfer
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
            && state.class == Some(ApprovalErrorClass::DeferredNotPass)
        {
            deferral = Some((
                approval.transfer.clone().unwrap_or_default(),
                state.reason.clone().unwrap_or_default(),
            ));
        }
        if state.status != ApprovalStatus::Superseded {
            if let Some(resolver) = &approval.resolved_by {
                if is_issue_ref(resolver) {
                    issue_close = Some(resolver.clone());
                }
            }
        }
    }
    if let Some((transfer, reason)) = deferral {
        return Resolution {
            id: record.id.clone(),
            status: ResolutionStatus::OwnerApprovedDeferral,
            transfer: Some(transfer),
            reason: Some(reason),
        };
    }
    let effectiveness =
        (record.status == Status::Verified).then(|| assess_effectiveness(record, all));
    if record.status == Status::Verified && effectiveness.as_ref().is_some_and(|e| e.effective) {
        return Resolution {
            id: record.id.clone(),
            status: ResolutionStatus::TechnicallyResolved,
            transfer: None,
            reason: None,
        };
    }
    if record.status == Status::Superseded {
        if let Some(target) = &record.superseded_by {
            return Resolution {
                id: record.id.clone(),
                status: ResolutionStatus::FollowUpTransfer,
                transfer: Some(target.clone()),
                reason: Some(format!("superseded by '{target}' (follow-up transfer)")),
            };
        }
    }
    if let Some(issue) = issue_close {
        return Resolution {
            id: record.id.clone(),
            status: ResolutionStatus::IssueClosedOnly,
            transfer: None,
            reason: Some(format!(
                "Issue '{issue}' is closed; an Issue close is not a technical resolution"
            )),
        };
    }
    if matches!(record.kind, Kind::OpenQuestion | Kind::Hypothesis)
        && record.evidence.is_empty()
        && record.status == Status::Unverified
    {
        return Resolution {
            id: record.id.clone(),
            status: ResolutionStatus::Unimplemented,
            transfer: None,
            reason: Some("open matter with no evidence or implementation yet".to_string()),
        };
    }
    let reason = if record.status == Status::Verified {
        effectiveness
            .and_then(|assessment| assessment.reason)
            .or_else(|| Some("verified but no effective evidence".to_string()))
    } else {
        Some(format!("status is {}", record.status.as_str()))
    };
    Resolution {
        id: record.id.clone(),
        status: ResolutionStatus::Unverified,
        transfer: None,
        reason,
    }
}

/// Conclusion -> evidence -> target chain (KB-F02 / KB-R50).
///
/// Deterministic traceability only: each edge reports existence, liveness,
/// pin presence and hash identity. Whether the evidence semantically
/// supports the conclusion is never judged here (Issue #2).
fn build_evidence_chain(record: &Record, all: &BTreeMap<String, Record>) -> EvidenceChain {
    let mut links = Vec::new();
    let mut visiting = vec![record.id.clone()];
    walk_evidence_chain(record, all, 1, &mut visiting, &mut links);
    let assessment = (record.status == Status::Verified).then(|| assess_effectiveness(record, all));
    EvidenceChain {
        root: record.id.clone(),
        status: record.status,
        effective: assessment.as_ref().map(|a| a.effective),
        reason: assessment.and_then(|a| a.reason),
        links,
    }
}

fn walk_evidence_chain(
    from: &Record,
    all: &BTreeMap<String, Record>,
    depth: usize,
    visiting: &mut Vec<String>,
    links: &mut Vec<EvidenceLink>,
) {
    if depth > MAX_EFFECTIVENESS_DEPTH + 1 {
        return;
    }
    let pins: Option<&[EvidencePin]> = from
        .verification
        .as_ref()
        .and_then(|verification| verification.evidence_pins.as_deref());
    for evidence_id in &from.evidence {
        let evidence = all.get(evidence_id);
        let pin = pins.and_then(|list| list.iter().find(|pin| &pin.id == evidence_id));
        let mut link = EvidenceLink {
            from: from.id.clone(),
            to: evidence_id.clone(),
            status: evidence.map(|record| record.status),
            pinned: pins.map(|_| pin.is_some()),
            hash_matches: pin
                .zip(evidence)
                .map(|(pin, record)| pin.content_hash == content_hash(record)),
            effective: evidence
                .filter(|record| record.status == Status::Verified)
                .map(|record| assess_effectiveness(record, all).effective),
            reason: None,
            depth,
        };
        link.reason = match evidence {
            None => Some("missing evidence".to_string()),
            Some(evidence) => {
                let mut reasons = Vec::new();
                if matches!(
                    evidence.status,
                    Status::Invalidated | Status::Superseded | Status::Disputed
                ) {
                    reasons.push(format!("evidence is {}", evidence.status.as_str()));
                }
                if link.pinned == Some(false) {
                    reasons.push("no verification pin".to_string());
                }
                if link.hash_matches == Some(false) {
                    reasons.push("changed since verification".to_string());
                }
                if visiting.contains(evidence_id) {
                    reasons.push("reference cycle".to_string());
                }
                if reasons.is_empty() {
                    None
                } else {
                    Some(reasons.join("; "))
                }
            }
        };
        links.push(link);
        if let Some(evidence) = evidence {
            if evidence.status == Status::Verified
                && !visiting.contains(evidence_id)
                && depth <= MAX_EFFECTIVENESS_DEPTH
            {
                visiting.push(evidence.id.clone());
                walk_evidence_chain(evidence, all, depth + 1, visiting, links);
                visiting.pop();
            }
        }
    }
}

/// Push one approval finding into both the human lists and the structured
/// list. Errors fail validation; warnings stay warnings unless `--strict`.
fn push_approval_issue(
    report: &mut ValidationReport,
    class: ApprovalErrorClass,
    host: &str,
    approval: &str,
    message: String,
) {
    let severity = if class.is_structural() {
        ApprovalSeverity::Error
    } else {
        ApprovalSeverity::Warning
    };
    let full = format!("approval '{host}/{approval}': {message}");
    report.approval_issues.push(ApprovalIssue {
        class,
        severity,
        host: host.to_string(),
        approval: approval.to_string(),
        message: full.clone(),
    });
    match severity {
        ApprovalSeverity::Error => report.errors.push(full),
        ApprovalSeverity::Warning => report.warnings.push(full),
    }
}

/// Validate every approval declaration (KB-R40..KB-R49).
fn validate_approvals(ids: &BTreeMap<String, Record>, at: &str, report: &mut ValidationReport) {
    use ApprovalErrorClass as Class;
    let all_ids: BTreeSet<String> = ids
        .values()
        .flat_map(|record| record.approvals.iter().map(|approval| approval.id.clone()))
        .collect();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut had_error: BTreeSet<(String, String)> = BTreeSet::new();
    for host in ids.values() {
        for approval in &host.approvals {
            {
                let mut record_issue = |class: Class, message: String| {
                    push_approval_issue(report, class, &host.id, &approval.id, message);
                    if class.is_structural() {
                        had_error.insert((host.id.clone(), approval.id.clone()));
                    }
                };
                if validate_id(&approval.id).is_err() {
                    record_issue(Class::InvalidId, format!("approval id {ID_SHAPE_HINT}"));
                }
                if let Some(previous) = seen.get(&approval.id) {
                    record_issue(
                        Class::DuplicateId,
                        format!("approval id is also declared by host '{previous}'"),
                    );
                } else if validate_id(&approval.id).is_ok() {
                    seen.insert(approval.id.clone(), host.id.clone());
                }
                if approval.scope.is_empty() {
                    record_issue(Class::EmptyScope, "scope must not be empty".to_string());
                }
                for entry in &approval.scope {
                    if validate_id(entry).is_err() {
                        record_issue(Class::InvalidId, format!("scope entry {ID_SHAPE_HINT}"));
                    } else if !ids.contains_key(entry) {
                        record_issue(
                            Class::UnknownScope,
                            format!("scope entry '{entry}' is not a record"),
                        );
                    }
                }
                if approval.scope.iter().any(|entry| entry == &host.id) {
                    record_issue(
                        Class::SelfApproval,
                        "approval scopes its own host record".to_string(),
                    );
                }
                if approval.target.value.trim().is_empty() {
                    record_issue(
                        Class::MissingTarget,
                        "target value must not be empty".to_string(),
                    );
                }
                if approval.target.kind == ApprovalTargetKind::Record {
                    if validate_id(&approval.target.value).is_err() {
                        record_issue(
                            Class::InvalidId,
                            format!("target record id {ID_SHAPE_HINT}"),
                        );
                    } else if !ids.contains_key(&approval.target.value) {
                        record_issue(
                            Class::MissingTarget,
                            format!("target record '{}' is missing", approval.target.value),
                        );
                    } else if !approval.scope.contains(&approval.target.value) {
                        record_issue(
                            Class::TargetOutOfScope,
                            format!("target record '{}' is not in scope", approval.target.value),
                        );
                    }
                    if approval.target.value == host.id {
                        record_issue(
                            Class::SelfApproval,
                            "approval targets its own host record".to_string(),
                        );
                    }
                }
                if approval.granted_by.trim().is_empty() {
                    record_issue(
                        Class::InvalidField,
                        "granted_by must not be empty (unauthenticated label)".to_string(),
                    );
                }
                if !is_timestamp(&approval.granted_at) {
                    record_issue(
                        Class::InvalidTimestamp,
                        "granted_at must be UTC RFC 3339 'YYYY-MM-DDTHH:MM:SSZ'".to_string(),
                    );
                }
                if let Some(expires_at) = &approval.expires_at {
                    if !is_timestamp(expires_at) {
                        record_issue(
                            Class::InvalidTimestamp,
                            "expires_at must be UTC RFC 3339 'YYYY-MM-DDTHH:MM:SSZ'".to_string(),
                        );
                    } else if is_timestamp(&approval.granted_at)
                        && expires_at.as_str() <= approval.granted_at.as_str()
                    {
                        record_issue(
                            Class::InvalidTimestamp,
                            "expires_at must be after granted_at".to_string(),
                        );
                    }
                }
                if approval.decision == ApprovalDecision::Deferred
                    && approval
                        .transfer
                        .as_deref()
                        .map_or(true, |t| t.trim().is_empty())
                {
                    record_issue(
                        Class::DeferredWithoutTransfer,
                        "deferred approval requires a non-empty transfer target".to_string(),
                    );
                }
                let mut pin_ids = BTreeSet::new();
                for pin in &approval.preconditions {
                    if !pin_ids.insert(pin.id.as_str()) {
                        record_issue(
                            Class::InvalidField,
                            format!("duplicate precondition '{}'", pin.id),
                        );
                    }
                    if pin.id == host.id {
                        record_issue(
                            Class::SelfApproval,
                            "approval cites its own host as a precondition".to_string(),
                        );
                    }
                }
                if let Some(value) = &approval.resolved_by {
                    if value == &approval.id {
                        record_issue(
                            Class::SelfReference,
                            "resolved_by references the approval itself".to_string(),
                        );
                    } else if !is_issue_ref(value) && !all_ids.contains(value) {
                        record_issue(
                            Class::UnknownReference,
                            format!("resolved_by '{value}' names no approval or Issue reference"),
                        );
                    }
                }
                if let Some(value) = &approval.superseded_by {
                    if value == &approval.id {
                        record_issue(
                            Class::SelfReference,
                            "superseded_by references the approval itself".to_string(),
                        );
                    } else if !all_ids.contains(value) {
                        record_issue(
                            Class::UnknownReference,
                            format!("superseded_by '{value}' names no approval"),
                        );
                    }
                }
                // Expiry is a fact about the clock, independent of which
                // blocking condition the state machine reports first: a
                // changed target must not hide an expired ruling (KB-R43).
                let expired_at = approval
                    .expires_at
                    .as_deref()
                    .filter(|expires| is_timestamp(expires) && *expires <= at);
                if expired_at.is_some() {
                    report
                        .expired_approvals
                        .push(format!("{}/{}", host.id, approval.id));
                }
                let state = assess_approval(approval, &host.id, host.status, ids, at);
                let mut expiry_reported = false;
                if let Some(class) = state.class {
                    if class == Class::Expired {
                        expiry_reported = true;
                    }
                    // Expiry is always reported; other lifecycle findings
                    // are not duplicated after a structural error.
                    if class == Class::Expired
                        || !had_error.contains(&(host.id.clone(), approval.id.clone()))
                    {
                        push_approval_issue(
                            report,
                            class,
                            &host.id,
                            &approval.id,
                            state.reason.clone().unwrap_or_default(),
                        );
                    }
                }
                if let Some(expires_at) = expired_at {
                    if !expiry_reported {
                        push_approval_issue(
                            report,
                            Class::Expired,
                            &host.id,
                            &approval.id,
                            format!("expired at '{expires_at}'"),
                        );
                    }
                }
            }
        }
    }
    // Transfer / resolution / supersession chains must stay acyclic
    // (KB-R47), reusing the same cycle check as `superseded_by`.
    for cycle in cycle_paths(&approval_edges(ids)) {
        let mut shown = cycle.clone();
        shown.push(cycle[0].clone());
        let host = seen.get(&cycle[0]).cloned().unwrap_or_default();
        push_approval_issue(
            report,
            Class::ChainCycle,
            &host,
            &cycle[0],
            format!(
                "approval chain cycle: {} (transfer/resolution/supersede chain loops)",
                shown.join(" -> ")
            ),
        );
    }
}

/// Refuse bare self-claim methods on `verify`.
fn reject_self_claim(method: &str) -> Result<(), StoreError> {
    let lower = method.to_lowercase();
    // Normalize away separators so trivial renames (selfclaim, SelfClaim,
    // self_report, self.claim, ...) cannot bypass the gate (KBINFRA-03).
    // P2: strip every non-alphanumeric char, not just a 3-char denylist.
    let normalized: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let bare = matches!(normalized.as_str(), "self" | "ai");
    let phrased = normalized.contains("selfclaim") || normalized.contains("selfreport");
    if bare || phrased {
        return Err(StoreError::SelfClaim(
            // P2: never echo the supplied method: it may itself carry a secret.
            "verification method is a bare self-claim; cite an independent method".to_string(),
        ));
    }
    Ok(())
}

/// Build a [`StoreError::Corrupt`] for `path`.
fn corrupt(path: &Path, reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}

/// Fallback label when a file cannot even be statted.
fn path_label(path: &Path) -> String {
    path.display().to_string()
}

/// Refuse symlinks fail-closed using `symlink_metadata` (which never follows
/// links), unlike `is_file` / `is_dir` / `metadata` / `exists`.
///
/// Missing paths are fine (`NotFound` passes); anything that *is* a symlink
/// is an [`StoreError::InvalidPath`], whether dangling or live.
///
/// ACCEPTED_LIMITATION (Windows junctions): `symlink_metadata` reports NTFS
/// symlinks but not directory junctions / mount-point reparse points as
/// symlinks, so a junctioned `.kb` / `.kb/knowledge` directory would not be
/// refused on Windows. Closing that gap needs platform-specific APIs (a new
/// dependency); it is accepted as residual risk in this lane — the primary
/// target is Unix, where `symlink_metadata` covers symlinks fully.
pub(crate) fn reject_symlink(path: &Path) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(StoreError::InvalidPath(format!(
                    "refusing symlinked path: {}",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

/// Write `bytes` to `path` atomically via temp file + rename.
///
/// Exact guarantee scope (deliberately narrow):
/// - The temp file is created with [`OpenOptions::create_new`] (`O_EXCL`):
///   it never clobbers an existing file *or* symlink — a name collision
///   fails instead of overwriting. The destination itself is refused when
///   it is a symlink (see [`reject_symlink`]).
/// - The temp file is removed on any failure before the rename, so failed
///   writes leave no litter (only a temp file this call created is removed;
///   a colliding pre-existing path is left untouched).
/// - The temp file lives in the same directory as `path`, so `rename` is an
///   atomic same-filesystem replacement: concurrent readers see either the
///   old or the new content, never a torn file.
/// - Inter-process mutual exclusion is NOT provided here: that stays with
///   the advisory `.kb/lock` plus the `generation` conflict check on
///   read-modify-write cycles (see [`crate::lock`]).
///
/// What is NOT promised: durability across OS crash / power loss — no
/// `fsync` of the file or its directory is performed, so a crash may lose
/// the whole write (never a torn write).
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    reject_symlink(path)?;
    let dir = path
        .parent()
        .ok_or_else(|| StoreError::InvalidPath(format!("no parent dir for {}", path.display())))?;
    let unique = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = dir.join(format!(
        ".tmp-{}-{}-{}",
        std::process::id(),
        now_secs(),
        unique
    ));
    // `create_new` is `O_EXCL`: fail rather than open an existing file/link.
    let mut tmp_file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let write_outcome = tmp_file.write_all(bytes).and_then(|()| tmp_file.flush());
    drop(tmp_file);
    if let Err(err) = write_outcome {
        let _ = fs::remove_file(&tmp);
        return Err(StoreError::Io(err));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(StoreError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod effectiveness_tests {
    //! Read-path effectiveness matrix (KB-R19..R22). These tests build the
    //! evidence map in memory and call [`assess_effectiveness`] directly,
    //! so every row of the status table plus the depth/cycle/pin rules is
    //! pinned without store I/O.
    use super::*;

    fn test_record(id: &str, status: Status, evidence: &[&str]) -> Record {
        Record {
            id: id.to_string(),
            kind: Kind::Fact,
            title: format!("Title {id}"),
            status,
            project: "p".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            schema_version: CURRENT_SCHEMA_VERSION,
            generation: 0,
            tags: vec![],
            sources: vec![],
            issues: vec![],
            prs: vec![],
            commits: vec![],
            method: (status == Status::Verified).then(|| "lab-notebook".to_string()),
            evidence: evidence.iter().map(|s| s.to_string()).collect(),
            related: vec![],
            supersedes: None,
            superseded_by: None,
            approvals: vec![],
            verification: None,
            effectiveness: None,
            body: format!("Body {id}"),
        }
    }

    /// Attach fresh `(id, generation, content-hash)` pins for every cited
    /// evidence ID, based on the current map content.
    fn attach_fresh_pins(all: &mut BTreeMap<String, Record>, id: &str) {
        let evidence_ids: Vec<String> = all[id].evidence.clone();
        let pins: Vec<EvidencePin> = evidence_ids
            .iter()
            .map(|eid| {
                let evidence = &all[eid.as_str()];
                EvidencePin {
                    id: eid.clone(),
                    generation: evidence.generation,
                    content_hash: content_hash(evidence),
                }
            })
            .collect();
        all.get_mut(id).unwrap().verification = Some(Verification {
            method: "lab-notebook".to_string(),
            verifier: None,
            verified_at: None,
            note: None,
            evidence_pins: Some(pins),
        });
    }

    fn assess(all: &BTreeMap<String, Record>, id: &str) -> Effectiveness {
        assess_effectiveness(&all[id], all)
    }

    /// Verified TOP over one evidence record with `status`; pins fresh.
    fn single_edge(evidence_status: Status) -> (BTreeMap<String, Record>, String) {
        let mut all = BTreeMap::new();
        all.insert(
            "KB-EV".to_string(),
            test_record("KB-EV", evidence_status, &[]),
        );
        all.insert(
            "KB-TOP".to_string(),
            test_record("KB-TOP", Status::Verified, &["KB-EV"]),
        );
        attach_fresh_pins(&mut all, "KB-TOP");
        (all, "KB-TOP".to_string())
    }

    #[test]
    fn r19_disputed_evidence_deadens_reads() {
        // KB-R19: disputed grounds yield ineffective reads; unverified
        // grounds stay usable (no verified-only circularity).
        let (all, top) = single_edge(Status::Disputed);
        let eff = assess(&all, &top);
        assert!(!eff.effective, "{eff:?}");
        let reason = eff.reason.expect("dead record needs a reason");
        assert!(reason.contains("KB-EV"), "{reason}");
        assert!(reason.contains("disputed"), "{reason}");

        let (all, top) = single_edge(Status::Unverified);
        let eff = assess(&all, &top);
        assert!(eff.effective, "{eff:?}");
    }

    #[test]
    fn r19_revoked_and_missing_evidence_table() {
        // KB-R19 status table: revoked (invalidated/superseded) and
        // missing grounds are ineffective; verified-live grounds usable.
        for status in [Status::Invalidated, Status::Superseded] {
            let (all, top) = single_edge(status);
            let eff = assess(&all, &top);
            assert!(!eff.effective, "{status:?}: {eff:?}");
        }
        let mut all = BTreeMap::new();
        all.insert(
            "KB-TOP".to_string(),
            test_record("KB-TOP", Status::Verified, &["KB-GHOST"]),
        );
        // Legacy pins (None): the existence check fires before any pin
        // logic, reporting the missing grounds.
        all.get_mut("KB-TOP").unwrap().verification = Some(Verification {
            method: "lab-notebook".to_string(),
            verifier: None,
            verified_at: None,
            note: None,
            evidence_pins: None,
        });
        let eff = assess(&all, "KB-TOP");
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.reason.unwrap().contains("missing"));

        // Verified evidence that is itself live stays usable.
        let mut all = BTreeMap::new();
        all.insert(
            "KB-BASE".to_string(),
            test_record("KB-BASE", Status::Unverified, &[]),
        );
        all.insert(
            "KB-MID".to_string(),
            test_record("KB-MID", Status::Verified, &["KB-BASE"]),
        );
        all.insert(
            "KB-TOP".to_string(),
            test_record("KB-TOP", Status::Verified, &["KB-MID"]),
        );
        attach_fresh_pins(&mut all, "KB-MID");
        attach_fresh_pins(&mut all, "KB-TOP");
        assert!(assess(&all, "KB-TOP").effective);
    }

    /// Chain of `links` verified records over an unverified base, plus a
    /// verified TOP above them; every pin fresh.
    fn deep_chain(links: usize) -> (BTreeMap<String, Record>, String) {
        let mut all = BTreeMap::new();
        all.insert(
            "KB-BASE".to_string(),
            test_record("KB-BASE", Status::Unverified, &[]),
        );
        let mut below = "KB-BASE".to_string();
        for i in (0..links).rev() {
            let id = format!("KB-C{i:02}");
            all.insert(
                id.clone(),
                test_record(&id, Status::Verified, &[below.as_str()]),
            );
            below = id;
        }
        all.insert(
            "KB-TOP".to_string(),
            test_record("KB-TOP", Status::Verified, &[below.as_str()]),
        );
        let ids: Vec<String> = all
            .iter()
            .filter(|(_, r)| r.status == Status::Verified)
            .map(|(k, _)| k.clone())
            .collect();
        for id in &ids {
            attach_fresh_pins(&mut all, id);
        }
        (all, "KB-TOP".to_string())
    }

    #[test]
    fn r20_depth_cutoff_is_ineffective() {
        // KB-R20: chains within the bound stay effective; a chain past
        // the depth-32 cutoff resolves ineffective (never effective by
        // default) with an explicit reason, without touching status.
        let (all, top) = deep_chain(4);
        assert!(assess(&all, &top).effective);

        let (all, top) = deep_chain(40);
        assert_eq!(all[&top].status, Status::Verified);
        let eff = assess(&all, &top);
        assert!(!eff.effective, "{eff:?}");
        let reason = eff.reason.expect("dead record needs a reason");
        assert!(
            reason.contains("depth limit, unverified beyond"),
            "{reason}"
        );
        assert_eq!(all[&top].status, Status::Verified);
    }

    #[test]
    fn r21_cycle_never_resolves_effective() {
        // KB-R21: a reference cycle terminates and never resolves
        // effective along the cyclic path; the cutoff is conservative
        // (unconfirmed).
        let mut all = BTreeMap::new();
        all.insert(
            "KB-AA".to_string(),
            test_record("KB-AA", Status::Verified, &["KB-BB"]),
        );
        all.insert(
            "KB-BB".to_string(),
            test_record("KB-BB", Status::Verified, &["KB-AA"]),
        );
        attach_fresh_pins(&mut all, "KB-AA");
        attach_fresh_pins(&mut all, "KB-BB");
        for id in ["KB-AA", "KB-BB"] {
            let eff = assess(&all, id);
            assert!(!eff.effective, "{id}: {eff:?}");
            let reason = eff.reason.expect("dead record needs a reason");
            assert!(reason.contains("cycle"), "{id}: {reason}");
            assert!(reason.contains("unconfirmed"), "{id}: {reason}");
        }
    }

    #[test]
    fn r21_pin_checks_run_despite_cycle_cutoff() {
        // KB-R21: pin presence/match/hash run on every edge even when the
        // cycle cutoff stops deeper recursion — a stale pin on a cyclic
        // edge reports the content change, not the cycle.
        let mut all = BTreeMap::new();
        all.insert(
            "KB-AA".to_string(),
            test_record("KB-AA", Status::Verified, &["KB-BB"]),
        );
        all.insert(
            "KB-BB".to_string(),
            test_record("KB-BB", Status::Verified, &["KB-AA"]),
        );
        attach_fresh_pins(&mut all, "KB-AA");
        attach_fresh_pins(&mut all, "KB-BB");
        // Mutate BB's content after AA pinned it (in-memory only).
        all.get_mut("KB-BB").unwrap().body = "Rewritten body.".to_string();
        let eff = assess(&all, "KB-AA");
        assert!(!eff.effective, "{eff:?}");
        let reason = eff.reason.expect("dead record needs a reason");
        assert!(reason.contains("changed since verification"), "{reason}");
    }

    #[test]
    fn r22_pin_set_must_match_evidence_exactly() {
        // KB-R22: Some(pins) requires exact ID correspondence — a missing
        // pin, an extra pin, or a duplicate pin each deaden the reader.
        let mut base = BTreeMap::new();
        base.insert(
            "KB-E1".to_string(),
            test_record("KB-E1", Status::Unverified, &[]),
        );
        base.insert(
            "KB-E2".to_string(),
            test_record("KB-E2", Status::Unverified, &[]),
        );
        base.insert(
            "KB-TOP".to_string(),
            test_record("KB-TOP", Status::Verified, &["KB-E1", "KB-E2"]),
        );

        // Missing pin for KB-E2.
        let mut all = base.clone();
        attach_fresh_pins(&mut all, "KB-TOP");
        all.get_mut("KB-TOP")
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins
            .as_mut()
            .unwrap()
            .retain(|pin| pin.id != "KB-E2");
        let eff = assess(&all, "KB-TOP");
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.reason.unwrap().contains("no verification pin"));

        // Extra pin for an ID the record does not cite.
        let mut all = base.clone();
        attach_fresh_pins(&mut all, "KB-TOP");
        let ghost = EvidencePin {
            id: "KB-GHOST".to_string(),
            generation: 0,
            content_hash: "00".to_string(),
        };
        all.get_mut("KB-TOP")
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins
            .as_mut()
            .unwrap()
            .push(ghost);
        let eff = assess(&all, "KB-TOP");
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.reason.unwrap().contains("does not cite"));

        // Duplicate pin for KB-E1.
        let mut all = base.clone();
        attach_fresh_pins(&mut all, "KB-TOP");
        let dupe = all["KB-TOP"]
            .verification
            .as_ref()
            .unwrap()
            .evidence_pins
            .as_ref()
            .unwrap()[0]
            .clone();
        all.get_mut("KB-TOP")
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins
            .as_mut()
            .unwrap()
            .push(dupe);
        let eff = assess(&all, "KB-TOP");
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.reason.unwrap().contains("duplicate"));

        // Exact set stays effective.
        let mut all = base.clone();
        attach_fresh_pins(&mut all, "KB-TOP");
        assert!(assess(&all, "KB-TOP").effective);
    }

    #[test]
    fn r22_generation_skew_with_same_hash_stays_effective() {
        // KB-R22 compat: generation is not identity (import resets it);
        // the content hash alone decides pin match.
        let (all, _) = single_edge(Status::Unverified);
        let mut skewed = all.clone();
        skewed.get_mut("KB-EV").unwrap().generation += 5;
        skewed.get_mut("KB-TOP").unwrap().generation += 3;
        assert!(assess(&skewed, "KB-TOP").effective);
    }

    #[test]
    fn r22_legacy_records_keep_flag_and_follow_r19_r20() {
        // KB-R22 legacy (pins None): live-status fallback with
        // legacy:true, still subject to R19 (disputed) and R20 (depth).
        let (mut all, top) = single_edge(Status::Unverified);
        all.get_mut(&top)
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins = None;
        let eff = assess(&all, &top);
        assert!(eff.effective, "{eff:?}");
        assert!(eff.legacy, "pin-less verification must report legacy");

        let (mut all, top) = single_edge(Status::Disputed);
        all.get_mut(&top)
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins = None;
        let eff = assess(&all, &top);
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.legacy);
        assert!(eff.reason.unwrap().contains("disputed"));

        let (mut all, top) = deep_chain(40);
        all.get_mut(&top)
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .evidence_pins = None;
        let eff = assess(&all, &top);
        assert!(!eff.effective, "{eff:?}");
        assert!(eff.legacy);
        assert!(eff
            .reason
            .unwrap()
            .contains("depth limit, unverified beyond"));
    }
}
