//! `kb`: command-line interface for the kb knowledge store.
//!
//! Exit codes: `0` on success, `1` on domain errors (bad IDs, unknown IDs,
//! invalid transitions, conflicts, corrupt data), `2` on CLI usage errors
//! (handled by clap itself).

use std::io::Read;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use kb_store::{
    ApprovalDecision, ApprovalQuery, ApprovalTarget, ApprovalTargetKind, ApproveRequest, Kind,
    ListFilter, NewRecord, SearchQuery, Status, Store, UpdateRequest, VerifyRequest,
};

/// Output format for human (`text`) and machine (`json`) consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
}

/// Record kind as accepted on the command line (`snake_case`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
enum CliKind {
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

impl CliKind {
    fn as_store(self) -> Kind {
        match self {
            Self::Fact => Kind::Fact,
            Self::Observation => Kind::Observation,
            Self::Decision => Kind::Decision,
            Self::Contract => Kind::Contract,
            Self::Hypothesis => Kind::Hypothesis,
            Self::Failure => Kind::Failure,
            Self::Procedure => Kind::Procedure,
            Self::Limitation => Kind::Limitation,
            Self::OpenQuestion => Kind::OpenQuestion,
        }
    }
}

/// Verification status as accepted on the command line (`snake_case`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
enum CliStatus {
    Unverified,
    Verified,
    Disputed,
    Superseded,
    Invalidated,
}

impl CliStatus {
    fn as_store(self) -> Status {
        match self {
            Self::Unverified => Status::Unverified,
            Self::Verified => Status::Verified,
            Self::Disputed => Status::Disputed,
            Self::Superseded => Status::Superseded,
            Self::Invalidated => Status::Invalidated,
        }
    }
}

/// Approval outcome as accepted on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
enum CliDecision {
    Approved,
    Rejected,
    Deferred,
}

impl CliDecision {
    fn as_store(self) -> ApprovalDecision {
        match self {
            Self::Approved => ApprovalDecision::Approved,
            Self::Rejected => ApprovalDecision::Rejected,
            Self::Deferred => ApprovalDecision::Deferred,
        }
    }
}

/// Approval target kind as accepted on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
enum CliTargetKind {
    Record,
    Commit,
}

impl CliTargetKind {
    fn as_store(self) -> ApprovalTargetKind {
        match self {
            Self::Record => ApprovalTargetKind::Record,
            Self::Commit => ApprovalTargetKind::Commit,
        }
    }
}

#[derive(Parser)]
#[command(name = "kb", version, about = "Knowledge store CLI")]
struct Cli {
    /// Store root (directory containing `.kb`).
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
    /// Output format.
    #[arg(long, global = true, value_enum, default_value = "text")]
    format: Format,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new store layout at the root.
    Init {
        /// Target directory (overrides `--root` when given).
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Add a new record (starts `unverified` at generation 0).
    Add {
        #[arg(long)]
        id: String,
        #[arg(long, value_enum)]
        kind: CliKind,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "default")]
        project: String,
        #[arg(long, value_delimiter = ',')]
        tag: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        source: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        issue: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        pr: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        commit: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        related: Vec<String>,
        /// Inline Markdown body.
        #[arg(long)]
        body: Option<String>,
        /// Read the Markdown body from a file.
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Allow secret-like content.
        #[arg(long)]
        allow_secrets: bool,
    },
    /// Print one record by ID.
    Get { id: String },
    /// List records, optionally filtered.
    List {
        #[arg(long, value_enum)]
        kind: Vec<CliKind>,
        #[arg(long, value_enum)]
        status: Vec<CliStatus>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        tag: Option<String>,
    },
    /// Substring search with filters (verified ranks first).
    Search {
        /// Case-insensitive substring over title + body + tags.
        query: Option<String>,
        #[arg(long, value_enum)]
        kind: Vec<CliKind>,
        #[arg(long, value_enum)]
        status: Vec<CliStatus>,
        #[arg(long, value_delimiter = ',')]
        tag: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        issue: Option<String>,
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        sha: Option<String>,
        #[arg(long)]
        related: Option<String>,
        /// Include `superseded`/`invalidated` records.
        #[arg(long)]
        include_superseded: bool,
    },
    /// Edit content fields of a live record.
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<CliKind>,
        #[arg(long, value_delimiter = ',')]
        tag: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        source: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        issue: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        pr: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        commit: Option<Vec<String>>,
        #[arg(long)]
        method: Option<String>,
        #[arg(long, value_delimiter = ',')]
        evidence: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        related: Option<Vec<String>>,
        #[arg(long)]
        if_generation: Option<u64>,
        #[arg(long)]
        allow_secrets: bool,
    },
    /// Promote a record to `verified` (method + evidence required).
    Verify {
        id: String,
        #[arg(long)]
        method: String,
        #[arg(long, value_delimiter = ',')]
        evidence: Vec<String>,
        #[arg(long)]
        verifier: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        if_generation: Option<u64>,
        #[arg(long)]
        allow_secrets: bool,
    },
    /// Mark a record `disputed`.
    Dispute {
        id: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        if_generation: Option<u64>,
        #[arg(long)]
        allow_secrets: bool,
    },
    /// Mark a record `invalidated`.
    Invalidate {
        id: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        if_generation: Option<u64>,
        #[arg(long)]
        allow_secrets: bool,
    },
    /// Mark a record `superseded` by another (existing) record.
    Supersede {
        id: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        if_generation: Option<u64>,
    },
    /// Check every record plus cross-references and the index.
    Validate {
        /// Treat warnings (e.g. re-verify-needed records) as failures.
        #[arg(long)]
        strict: bool,
        /// Clock for approval expiry (UTC RFC 3339); defaults to now.
        #[arg(long)]
        at: Option<String>,
    },
    /// Rebuild `.kb/index.json` from the canonical files.
    Reindex,
    /// Export every record as JSON (to stdout or `--output`).
    Export {
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Import records exported with `export` (from file or stdin).
    Import {
        #[arg(long)]
        input: Option<PathBuf>,
        #[arg(long)]
        allow_secrets: bool,
        /// Preserve `verified` status on import. ONLY for restoring your
        /// own backups: this flag is an explicit operator trust designation,
        /// NOT cryptographic proof of backup authenticity. Anyone holding an
        /// export file can forge its bytes, so never use it for foreign or
        /// otherwise untrusted payloads. Trusted records still face the same
        /// mechanical evidence checks as `verify` (existing, non-revoked,
        /// non-disputed evidence; no self-reference); untrusted imports
        /// demote `verified` to `unverified`.
        #[arg(long)]
        trust_verified: bool,
    },
    /// Record an explicit Owner ruling on a host record (never synthesized).
    Approve {
        /// Record whose front matter hosts the ruling.
        host: String,
        #[arg(long)]
        id: String,
        #[arg(long, value_enum)]
        decision: CliDecision,
        /// Record ids covered by the ruling.
        #[arg(long, value_delimiter = ',')]
        scope: Vec<String>,
        #[arg(long, value_enum)]
        target_kind: CliTargetKind,
        /// Target record id or commit SHA.
        #[arg(long)]
        target_value: String,
        /// Evidence ids pinned as preconditions.
        #[arg(long, value_delimiter = ',')]
        precondition: Vec<String>,
        /// Unauthenticated owner label (a declaration, not proof).
        #[arg(long)]
        granted_by: String,
        /// Grant time (UTC RFC 3339); defaults to now.
        #[arg(long)]
        granted_at: Option<String>,
        #[arg(long)]
        expires_at: Option<String>,
        /// Follow-up target (required for a deferred ruling).
        #[arg(long)]
        transfer: Option<String>,
        #[arg(long, value_delimiter = ',')]
        residual_risk: Vec<String>,
        /// Explicit resolver (approval id or Issue reference).
        #[arg(long)]
        resolved_by: Option<String>,
        #[arg(long)]
        superseded_by: Option<String>,
        #[arg(long)]
        if_generation: Option<u64>,
        #[arg(long)]
        allow_secrets: bool,
    },
    /// List approvals (effective only by default; deferred excluded).
    Approvals {
        /// Include non-pass states (expired/revoked/superseded/ineffective).
        #[arg(long)]
        include_inactive: bool,
        /// Clock for expiry (UTC RFC 3339); defaults to now.
        #[arg(long)]
        at: Option<String>,
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, value_enum)]
        decision: Option<CliDecision>,
    },
    /// Show a record's conclusion -> evidence -> target chain as JSON.
    Chain { id: String },
    /// Classify a record's resolution (technical, deferral, transfer, ...).
    Resolution {
        id: String,
        /// Clock for deferral expiry (UTC RFC 3339); defaults to now.
        #[arg(long)]
        at: Option<String>,
    },
}

fn main() {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("kb: error: {message}");
            std::process::exit(1);
        }
    }
}

fn run(cli: &Cli) -> Result<i32, String> {
    match &cli.cmd {
        Cmd::Init { path } => {
            let target = path.as_ref().unwrap_or(&cli.root);
            Store::init(target).map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::json!({"initialized": target.display().to_string()}),
                &format!("initialized kb store at {}", target.display()),
            );
            Ok(0)
        }
        Cmd::Add {
            id,
            kind,
            title,
            project,
            tag,
            source,
            issue,
            pr,
            commit,
            related,
            body,
            body_file,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .add(
                    NewRecord {
                        id: id.clone(),
                        kind: kind.as_store(),
                        title: title.clone(),
                        project: project.clone(),
                        tags: tag.clone(),
                        sources: source.clone(),
                        issues: issue.clone(),
                        prs: pr.clone(),
                        commits: commit.clone(),
                        related: related.clone(),
                        body: resolve_body(body.as_deref(), body_file.as_deref())?,
                    },
                    *allow_secrets,
                )
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Get { id } => {
            let store = open_store(&cli.root)?;
            let record = store.get(id).map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format_record_text(&record),
            );
            Ok(0)
        }
        Cmd::List {
            kind,
            status,
            project,
            tag,
        } => {
            let store = open_store(&cli.root)?;
            let records = store
                .list(&ListFilter {
                    kinds: kind.iter().map(|k| k.as_store()).collect(),
                    statuses: status.iter().map(|s| s.as_store()).collect(),
                    project: project.clone(),
                    tag: tag.clone(),
                })
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&records).map_err(|err| err.to_string())?,
                &format_list_text(
                    &records
                        .iter()
                        .map(|r| {
                            (
                                r.id.as_str(),
                                r.kind,
                                r.status,
                                r.title.as_str(),
                                r.effectiveness.as_ref().map(|e| e.effective),
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
            );
            Ok(0)
        }
        Cmd::Search {
            query,
            kind,
            status,
            tag,
            project,
            issue,
            pr,
            sha,
            related,
            include_superseded,
        } => {
            let store = open_store(&cli.root)?;
            let hits = store
                .search(&SearchQuery {
                    text: query.clone().unwrap_or_default(),
                    kinds: kind.iter().map(|k| k.as_store()).collect(),
                    statuses: status.iter().map(|s| s.as_store()).collect(),
                    tags: tag.clone(),
                    project: project.clone(),
                    issue: issue.clone(),
                    pr: pr.clone(),
                    sha: sha.clone(),
                    related: related.clone(),
                    include_superseded: *include_superseded,
                })
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &search_hits_json(&hits),
                &format_list_text(
                    &hits
                        .iter()
                        .map(|h| {
                            (
                                h.id.as_str(),
                                h.kind,
                                h.status,
                                h.title.as_str(),
                                Some(h.effective),
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
            );
            Ok(0)
        }
        Cmd::Update {
            id,
            title,
            body,
            body_file,
            project,
            kind,
            tag,
            source,
            issue,
            pr,
            commit,
            method,
            evidence,
            related,
            if_generation,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let resolved_body = match (body, body_file) {
                (Some(_), Some(_)) => {
                    return Err("--body and --body-file are mutually exclusive".to_string());
                }
                (Some(inline), None) => Some(inline.clone()),
                (None, Some(path)) => Some(read_body_file(path)?),
                (None, None) => None,
            };
            let record = store
                .update(
                    id,
                    UpdateRequest {
                        title: title.clone(),
                        body: resolved_body,
                        project: project.clone(),
                        kind: kind.map(|k| k.as_store()),
                        tags: tag.clone(),
                        sources: source.clone(),
                        issues: issue.clone(),
                        prs: pr.clone(),
                        commits: commit.clone(),
                        method: method.clone(),
                        evidence: evidence.clone(),
                        related: related.clone(),
                        if_generation: *if_generation,
                    },
                    *allow_secrets,
                )
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Verify {
            id,
            method,
            evidence,
            verifier,
            note,
            if_generation,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .verify(
                    id,
                    VerifyRequest {
                        method: method.clone(),
                        evidence: evidence.clone(),
                        verifier: verifier.clone(),
                        note: note.clone(),
                        if_generation: *if_generation,
                        allow_secrets: *allow_secrets,
                    },
                )
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Dispute {
            id,
            note,
            if_generation,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .dispute(id, note.clone(), *if_generation, *allow_secrets)
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Invalidate {
            id,
            reason,
            if_generation,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .invalidate(id, reason.clone(), *if_generation, *allow_secrets)
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Supersede {
            id,
            by,
            if_generation,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .supersede(id, by, *if_generation)
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {})",
                    record.id,
                    record.generation,
                    record.status.as_str()
                ),
            );
            Ok(0)
        }
        Cmd::Validate { strict, at } => {
            let store = open_store(&cli.root)?;
            let report = store
                .validate_at(at.as_deref())
                .map_err(|err| err.to_string())?;
            // B-FOLLOW_UP: surface warnings (re-verify/depth/disputed) that
            // reads already enforce; warnings alone keep exit 0 unless
            // --strict (same contract as the knowledge-base CLI).
            let failed = !report.is_ok() || (*strict && !report.warnings.is_empty());
            let value = serde_json::json!({
                "checked": report.checked,
                "ok": !failed,
                "errors": report.errors,
                "warnings": report.warnings,
                "approval_issues": report.approval_issues,
                "expired_approvals": report.expired_approvals,
            });
            if failed {
                emit(
                    cli.format,
                    &value,
                    &format!(
                        "FAIL: {} problem(s), {} warning(s)",
                        report.errors.len(),
                        report.warnings.len()
                    ),
                );
                if matches!(cli.format, Format::Text) {
                    for err in &report.errors {
                        println!("  - {err}");
                    }
                    for warn in &report.warnings {
                        println!("  ! {warn}");
                    }
                }
                Ok(1)
            } else {
                emit(
                    cli.format,
                    &value,
                    &format!("ok: {} records checked", report.checked),
                );
                if matches!(cli.format, Format::Text) && !report.warnings.is_empty() {
                    for warn in &report.warnings {
                        println!("  ! {warn}");
                    }
                }
                Ok(0)
            }
        }
        Cmd::Reindex => {
            let store = open_store(&cli.root)?;
            let index = store.reindex().map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&index).map_err(|err| err.to_string())?,
                &format!("reindexed {} entries", index.len()),
            );
            Ok(0)
        }
        Cmd::Export { output } => {
            let store = open_store(&cli.root)?;
            let payload = store.export_json().map_err(|err| err.to_string())?;
            if let Some(path) = output {
                std::fs::write(path, &payload).map_err(|err| err.to_string())?;
                emit(
                    cli.format,
                    &serde_json::json!({"exported_to": path.display().to_string()}),
                    &format!("exported to {}", path.display()),
                );
            } else {
                println!("{payload}");
            }
            Ok(0)
        }
        Cmd::Import {
            input,
            allow_secrets,
            trust_verified,
        } => {
            let store = open_store(&cli.root)?;
            let payload = match input {
                Some(path) => std::fs::read_to_string(path).map_err(|err| err.to_string())?,
                None => read_stdin()?,
            };
            let report = store
                .import_json(&payload, *allow_secrets, *trust_verified)
                .map_err(|err| err.to_string())?;
            let value = serde_json::json!({
                "imported": report.imported,
                "ok": report.is_ok(),
                "errors": report.errors,
                "index_errors": report.index_errors,
            });
            if report.is_ok() {
                emit(
                    cli.format,
                    &value,
                    &format!("imported {} records", report.imported),
                );
                Ok(0)
            } else {
                // The summary keeps saved-but-stale-index records distinct
                // from unsaved ones: `index_errors` entries persisted
                // canonically and recover via `kb reindex` (never re-import).
                let mut summary = format!("imported {} records", report.imported);
                if !report.errors.is_empty() {
                    summary.push_str(&format!(" with {} error(s)", report.errors.len()));
                }
                if !report.index_errors.is_empty() {
                    summary.push_str(&format!(
                        " with {} index sync error(s): canonical records persisted; re-run `kb reindex`, do not re-import",
                        report.index_errors.len()
                    ));
                }
                emit(cli.format, &value, &summary);
                if matches!(cli.format, Format::Text) {
                    for err in &report.errors {
                        println!("  - {err}");
                    }
                    for err in &report.index_errors {
                        println!("  ! {err}");
                    }
                }
                Ok(1)
            }
        }
        Cmd::Approve {
            host,
            id,
            decision,
            scope,
            target_kind,
            target_value,
            precondition,
            granted_by,
            granted_at,
            expires_at,
            transfer,
            residual_risk,
            resolved_by,
            superseded_by,
            if_generation,
            allow_secrets,
        } => {
            let store = open_store(&cli.root)?;
            let record = store
                .approve(ApproveRequest {
                    host: host.clone(),
                    id: id.clone(),
                    decision: decision.as_store(),
                    scope: scope.clone(),
                    target: ApprovalTarget {
                        kind: target_kind.as_store(),
                        value: target_value.clone(),
                    },
                    preconditions: precondition.clone(),
                    granted_by: granted_by.clone(),
                    granted_at: granted_at.clone(),
                    expires_at: expires_at.clone(),
                    transfer: transfer.clone(),
                    residual_risks: residual_risk.clone(),
                    resolved_by: resolved_by.clone(),
                    superseded_by: superseded_by.clone(),
                    if_generation: *if_generation,
                    allow_secrets: *allow_secrets,
                })
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&record).map_err(|err| err.to_string())?,
                &format!(
                    "{} (generation {}, {} approval(s) declared)",
                    record.id,
                    record.generation,
                    record.approvals.len()
                ),
            );
            Ok(0)
        }
        Cmd::Approvals {
            include_inactive,
            at,
            host,
            scope,
            decision,
        } => {
            let store = open_store(&cli.root)?;
            let views = store
                .approvals(&ApprovalQuery {
                    at: at.clone(),
                    include_inactive: *include_inactive,
                    host: host.clone(),
                    scope: scope.clone(),
                    decision: decision.map(|d| d.as_store()),
                })
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&views).map_err(|err| err.to_string())?,
                &format_approvals_text(&views),
            );
            Ok(0)
        }
        Cmd::Chain { id } => {
            let store = open_store(&cli.root)?;
            let chain = store.evidence_chain(id).map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&chain).map_err(|err| err.to_string())?,
                &format_chain_text(&chain),
            );
            Ok(0)
        }
        Cmd::Resolution { id, at } => {
            let store = open_store(&cli.root)?;
            let resolution = store
                .resolution_at(id, at.as_deref())
                .map_err(|err| err.to_string())?;
            emit(
                cli.format,
                &serde_json::to_value(&resolution).map_err(|err| err.to_string())?,
                &format!(
                    "{}: {}{}",
                    resolution.id,
                    resolution.status.as_str(),
                    resolution
                        .reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default()
                ),
            );
            Ok(0)
        }
    }
}

/// Open an existing store, mapping failures to CLI domain errors.
fn open_store(root: &Path) -> Result<Store, String> {
    Store::open(root).map_err(|err| err.to_string())
}

/// Resolve the record body from `--body` or `--body-file` (never both).
fn resolve_body(body: Option<&str>, body_file: Option<&Path>) -> Result<String, String> {
    match (body, body_file) {
        (Some(_), Some(_)) => Err("--body and --body-file are mutually exclusive".to_string()),
        (Some(inline), None) => Ok(inline.to_string()),
        (None, Some(path)) => read_body_file(path),
        (None, None) => Ok(String::new()),
    }
}

/// Read a body file as UTF-8.
fn read_body_file(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// Read piped stdin fully (used by `import` without `--input`).
fn read_stdin() -> Result<String, String> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|err| format!("cannot read stdin: {err}"))?;
    Ok(buf)
}

/// Print `value` as JSON or `text` line depending on the format.
fn emit(format: Format, value: &serde_json::Value, text: &str) {
    match format {
        Format::Json => println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_default()
        ),
        Format::Text => println!("{text}"),
    }
}

/// Human-readable one-line summary list for `list`/`search` results.
fn format_list_text(rows: &[(&str, Kind, Status, &str, Option<bool>)]) -> String {
    if rows.is_empty() {
        return "(no records)".to_string();
    }
    rows.iter()
        .map(|(id, kind, status, title, effective)| {
            // B-FOLLOW_UP: text summaries must not present ineffective
            // `verified` as currently valid; JSON already carries the flag.
            let standing = match (status, effective) {
                (Status::Verified, Some(false)) => "verified, ineffective",
                _ => status.as_str(),
            };
            format!("{} [{}] {} ({})", id, kind.as_str(), title, standing)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Render search hits as JSON (`SearchHit` has no `Serialize` impl by design,
/// so the snapshot is built field by field). Effectiveness flags (KB-R11)
/// are additive: old consumers ignore the new keys.
fn search_hits_json(hits: &[kb_store::SearchHit]) -> serde_json::Value {
    serde_json::Value::Array(
        hits.iter()
            .map(|hit| {
                let mut item = serde_json::json!({
                    "id": hit.id,
                    "title": hit.title,
                    "kind": hit.kind.as_str(),
                    "status": hit.status.as_str(),
                    "sources": hit.sources,
                    "snippet": hit.snippet,
                    "effective": hit.effective,
                });
                if let Some(reason) = &hit.effectiveness_reason {
                    item["effectiveness_reason"] = serde_json::Value::String(reason.clone());
                }
                item
            })
            .collect(),
    )
}

/// Human-readable text for approval views: state first, then the ruling.
fn format_approvals_text(views: &[kb_store::ApprovalView]) -> String {
    if views.is_empty() {
        return "(no effective approvals)".to_string();
    }
    views
        .iter()
        .map(|view| {
            let state = approval_state_label(view.approval.state.as_ref());
            format!(
                "{}/{} [{}] {} -> {}:{}",
                view.host,
                view.approval.id,
                state,
                view.approval.decision.as_str(),
                view.approval.target.kind.as_str(),
                view.approval.target.value
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compact label for a read-time approval state.
fn approval_state_label(state: Option<&kb_store::ApprovalState>) -> String {
    match state {
        None => "unassessed".to_string(),
        Some(state) => match &state.reason {
            Some(reason) => format!("{}: {reason}", state.status.as_str()),
            None => state.status.as_str().to_string(),
        },
    }
}

/// Human-readable text for a conclusion -> evidence chain.
fn format_chain_text(chain: &kb_store::EvidenceChain) -> String {
    let mut out = format!("{} [{}]", chain.root, chain.status.as_str());
    if let Some(effective) = chain.effective {
        out.push_str(&format!(" effective={effective}"));
    }
    if let Some(reason) = &chain.reason {
        out.push_str(&format!(" ({reason})"));
    }
    for link in &chain.links {
        let status = link
            .status
            .map(|status| format!("[{}] ", status.as_str()))
            .unwrap_or_else(|| "[missing] ".to_string());
        out.push_str(&format!(
            "\n  {}{} <- {}{}",
            "  ".repeat(link.depth.saturating_sub(1)),
            link.to,
            link.from,
            link.reason
                .as_deref()
                .map(|reason| format!(" ({status}{reason})"))
                .unwrap_or_else(|| format!(" ({status}ok)"))
        ));
    }
    out
}

/// Human-readable multi-line rendering for `get`.
fn format_record_text(record: &kb_store::Record) -> String {
    let mut out = format!(
        "{} [{}] {}\nstatus: {} (generation {})\nproject: {}",
        record.id,
        record.kind.as_str(),
        record.title,
        record.status.as_str(),
        record.generation,
        record.project,
    );
    if !record.tags.is_empty() {
        out.push_str(&format!("\ntags: {}", record.tags.join(", ")));
    }
    if !record.sources.is_empty() {
        out.push_str(&format!("\nsources: {}", record.sources.join(", ")));
    }
    if !record.evidence.is_empty() {
        out.push_str(&format!("\nevidence: {}", record.evidence.join(", ")));
    }
    if let Some(method) = &record.method {
        out.push_str(&format!("\nmethod: {method}"));
    }
    if let Some(target) = &record.superseded_by {
        out.push_str(&format!("\nsuperseded_by: {target}"));
    }
    for approval in &record.approvals {
        out.push_str(&format!(
            "\napproval {} [{}] {}",
            approval.id,
            approval_state_label(approval.state.as_ref()),
            approval.decision.as_str()
        ));
    }
    // Read-time currency (KB-R11): only ineffective verifications add a
    // line, so effective records render exactly as before.
    if let Some(effectiveness) = &record.effectiveness {
        if !effectiveness.effective {
            out.push_str(&format!(
                "\neffectiveness: ineffective ({})",
                effectiveness.reason.as_deref().unwrap_or("dead evidence")
            ));
        }
    }
    out.push_str(&format!("\n---\n{}", record.body));
    out
}
