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
    can_transition, content_hash, filename_for, is_content_frozen, validate_id, Effectiveness,
    EvidencePin, Kind, Record, Status, Verification, CURRENT_SCHEMA_VERSION, ID_SHAPE_HINT,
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
        if record.status == Status::Verified {
            let all = self.read_all_map()?;
            record.effectiveness = Some(assess_effectiveness(&record, &all));
        }
        Ok(record)
    }

    /// List records matching `filter`, ordered by ID, each `verified`
    /// record carrying its read-time effectiveness (KB-R11). Records are
    /// never excluded here; callers serving limited-verified views (e.g.
    /// MCP `get_verified_decisions`) filter on `effectiveness.effective`.
    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Record>, StoreError> {
        let mut records = self.read_all_sorted()?;
        // Effectiveness evidence must resolve against the whole store, not
        // the filtered subset (a filter may exclude the evidence itself).
        let all: Option<BTreeMap<String, Record>> =
            if records.iter().any(|r| r.status == Status::Verified) {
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
            for record in &mut records {
                if record.status == Status::Verified {
                    record.effectiveness = Some(assess_effectiveness(record, all));
                }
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
        for start in ids.keys() {
            let mut path = vec![start.clone()];
            let mut cur = start.clone();
            while let Some(next) = ids.get(&cur).and_then(|r| r.superseded_by.clone()) {
                if let Some(pos) = path.iter().position(|p| *p == next) {
                    let cycle = &path[pos..];
                    if cycle.iter().min() == Some(start) {
                        let mut shown = cycle.to_vec();
                        shown.push(next);
                        report.errors.push(format!(
                            "superseded_by cycle: {} (replacement chain loops; break it by pointing one record at a live entry)",
                            shown.join(" -> ")
                        ));
                    }
                    break;
                }
                path.push(next.clone());
                cur = next;
            }
        }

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
        let records: Vec<Record> = serde_json::from_str(payload)?;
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
            if record.schema_version != CURRENT_SCHEMA_VERSION {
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
        if record.schema_version != CURRENT_SCHEMA_VERSION {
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
