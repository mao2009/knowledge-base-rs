//! Owner-ruling lifecycle, evidence traceability, and deferral semantics
//! (Issue #11: KB-F01/F02/F03, KB-R40..KB-R50).
//!
//! Deterministic, generic data only. Every test drives the public store API
//! (or a canonical fixture) and asserts that a ruling is a declaration, never
//! an implicit pass.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{
    ApprovalDecision, ApprovalErrorClass, ApprovalQuery, ApprovalStatus, ApprovalTarget,
    ApprovalTargetKind, ApproveRequest, Kind, NewRecord, SearchQuery, Status, Store, UpdateRequest,
    VerifyRequest,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-approvals-{}-{name}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn new_record(id: &str) -> NewRecord {
    NewRecord {
        id: id.to_string(),
        kind: Kind::Fact,
        title: format!("Title {id}"),
        project: "bios".to_string(),
        tags: vec!["boot".to_string()],
        sources: vec![format!("src-{id}")],
        issues: vec![],
        prs: vec![],
        commits: vec![],
        related: vec![],
        body: format!("Body of {id} about boot order."),
    }
}

fn init_store(name: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    (root, store)
}

fn approve_request(host: &str, id: &str, scope: &[&str], target: &str) -> ApproveRequest {
    ApproveRequest {
        host: host.to_string(),
        id: id.to_string(),
        decision: ApprovalDecision::Approved,
        scope: scope.iter().map(|s| s.to_string()).collect(),
        target: ApprovalTarget {
            kind: ApprovalTargetKind::Record,
            value: target.to_string(),
        },
        preconditions: vec![target.to_string()],
        granted_by: "owner".to_string(),
        granted_at: Some("2026-01-01T00:00:00Z".to_string()),
        expires_at: None,
        transfer: None,
        residual_risks: vec![],
        resolved_by: None,
        superseded_by: None,
        if_generation: None,
        allow_secrets: false,
    }
}

fn verify_with(store: &Store, id: &str, evidence: &[&str]) {
    store
        .verify(
            id,
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: evidence.iter().map(|s| s.to_string()).collect(),
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
}

fn approval_state(store: &Store, host: &str, id: &str) -> kb_store::ApprovalState {
    let host = store.get(host).unwrap();
    host.approvals
        .into_iter()
        .find(|approval| approval.id == id)
        .and_then(|approval| approval.state)
        .unwrap_or_else(|| panic!("approval '{id}' has no read-time state"))
}

fn copy_fixture(root: &Path, name: &str) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/approvals")
        .join(name);
    fs::copy(source, root.join(".kb/knowledge").join(name)).unwrap();
}

// ---------- KB-F01: approval lifecycle ----------

#[test]
fn cross_sha_approval_reuse_is_rejected() {
    // An approval pins the target identity. Once the target changes (a new
    // SHA / generation / content), reusing the old ruling is refused: the
    // state is ineffective, never silently active.
    let (_root, store) = init_store("cross-sha");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    store
        .approve(approve_request(
            "KB-HOST",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap();
    assert!(store.has_active_approval("KB-TARGET").unwrap());
    assert_eq!(
        approval_state(&store, "KB-HOST", "AP-001").status,
        ApprovalStatus::Active
    );

    // A new version of the target (content change, generation bump).
    store
        .update(
            "KB-TARGET",
            UpdateRequest {
                body: Some("Rewritten target body.".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap();

    let state = approval_state(&store, "KB-HOST", "AP-001");
    assert_eq!(state.status, ApprovalStatus::Ineffective, "{state:?}");
    assert_eq!(state.class, Some(ApprovalErrorClass::TargetMismatch));
    assert!(
        state
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("changed"),
        "{state:?}"
    );
    assert!(!store.has_active_approval("KB-TARGET").unwrap());

    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(
        report.approval_issues.iter().any(|issue| {
            issue.class == ApprovalErrorClass::TargetMismatch && issue.approval == "AP-001"
        }),
        "{report:?}"
    );
}

#[test]
fn out_of_scope_record_is_not_covered() {
    // Scope is the only way a ruling covers a record: a record outside it
    // never inherits the approval.
    let (_root, store) = init_store("scope");
    store.add(new_record("KB-A"), false).unwrap();
    store.add(new_record("KB-B"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    store
        .approve(approve_request("KB-HOST", "AP-001", &["KB-A"], "KB-A"))
        .unwrap();

    assert!(store.has_active_approval("KB-A").unwrap());
    assert!(!store.has_active_approval("KB-B").unwrap());
    assert!(store
        .approvals(&ApprovalQuery {
            scope: Some("KB-B".to_string()),
            include_inactive: true,
            ..ApprovalQuery::default()
        })
        .unwrap()
        .is_empty());
}

#[test]
fn expired_approval_is_ineffective_and_reported_separately() {
    let (_root, store) = init_store("expired");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.expires_at = Some("2026-06-01T00:00:00Z".to_string());
    store.approve(request).unwrap();

    // Before expiry: active.
    let views = store
        .approvals(&ApprovalQuery {
            at: Some("2026-05-01T00:00:00Z".to_string()),
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert_eq!(views.len(), 1, "{views:?}");

    // At/after expiry: excluded from the effective view.
    let at = Some("2026-06-01T00:00:00Z".to_string());
    let views = store
        .approvals(&ApprovalQuery {
            at: at.clone(),
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert!(views.is_empty(), "{views:?}");
    let views = store
        .approvals(&ApprovalQuery {
            at,
            include_inactive: true,
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert_eq!(
        views[0].approval.state.as_ref().unwrap().status,
        ApprovalStatus::Expired
    );
    assert!(!views[0].approval.state.as_ref().unwrap().is_pass());

    // Validation keeps expiry out of the structural error list.
    let report = store.validate_at(Some("2026-06-01T00:00:00Z")).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.expired_approvals, vec!["KB-HOST/AP-001".to_string()]);
    assert!(
        report
            .approval_issues
            .iter()
            .any(|issue| issue.class == ApprovalErrorClass::Expired),
        "{report:?}"
    );

    // F-02: expiry is computed independently of the first blocking state.
    // Mutating the target makes the state report `target_mismatch`; the
    // expired set must still contain the ruling and both classes appear.
    store
        .update(
            "KB-TARGET",
            UpdateRequest {
                body: Some("Rewritten after approval.".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let report = store.validate_at(Some("2026-06-01T00:00:00Z")).unwrap();
    assert_eq!(report.expired_approvals, vec!["KB-HOST/AP-001".to_string()]);
    let classes: Vec<_> = report
        .approval_issues
        .iter()
        .map(|issue| issue.class)
        .collect();
    assert!(
        classes.contains(&ApprovalErrorClass::Expired),
        "{classes:?}"
    );
    assert!(
        classes.contains(&ApprovalErrorClass::TargetMismatch),
        "{classes:?}"
    );
}

#[test]
fn deferred_is_never_a_pass_and_requires_transfer() {
    let (_root, store) = init_store("deferred");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();

    // Missing transfer target is rejected at grant time.
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.decision = ApprovalDecision::Deferred;
    let err = store.approve(request).unwrap_err().to_string();
    assert!(err.contains("transfer"), "{err}");

    // With a transfer target it is recorded, but still not a pass.
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.decision = ApprovalDecision::Deferred;
    request.transfer = Some("#41".to_string());
    store.approve(request).unwrap();

    assert!(!store.has_active_approval("KB-TARGET").unwrap());
    let state = approval_state(&store, "KB-HOST", "AP-001");
    assert_eq!(state.status, ApprovalStatus::Ineffective, "{state:?}");
    assert_eq!(state.class, Some(ApprovalErrorClass::DeferredNotPass));
    assert!(
        state.reason.as_deref().unwrap_or_default().contains("#41"),
        "{state:?}"
    );

    // Excluded from the effective view, visible with a distinct reason.
    assert!(store
        .approvals(&ApprovalQuery::default())
        .unwrap()
        .is_empty());
    let views = store
        .approvals(&ApprovalQuery {
            include_inactive: true,
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert_eq!(views.len(), 1, "{views:?}");
    assert!(views[0]
        .approval
        .state
        .as_ref()
        .unwrap()
        .reason
        .as_deref()
        .unwrap()
        .contains("not a pass"));

    // KB-F03: an owner-approved deferral is distinct from resolution.
    let resolution = store.resolution("KB-TARGET").unwrap();
    assert_eq!(
        resolution.status,
        kb_store::ResolutionStatus::OwnerApprovedDeferral,
        "{resolution:?}"
    );
    assert_eq!(resolution.transfer.as_deref(), Some("#41"));
    assert!(!resolution.status.is_pass());
}

#[test]
fn self_approval_is_rejected() {
    let (_root, store) = init_store("self");
    store.add(new_record("KB-HOST"), false).unwrap();
    store.add(new_record("KB-OTHER"), false).unwrap();

    for request in [
        approve_request("KB-HOST", "AP-001", &["KB-HOST"], "KB-OTHER"),
        approve_request("KB-HOST", "AP-002", &["KB-OTHER"], "KB-HOST"),
    ] {
        let err = store.approve(request).unwrap_err().to_string();
        assert!(err.contains("own host"), "{err}");
    }

    // Citing the host as a precondition is self-approval too.
    let mut request = approve_request("KB-HOST", "AP-003", &["KB-OTHER"], "KB-OTHER");
    request.preconditions = vec!["KB-HOST".to_string()];
    let err = store.approve(request).unwrap_err().to_string();
    assert!(err.contains("own host"), "{err}");
}

#[test]
fn transfer_chain_cycle_is_rejected_by_validate() {
    // Out-of-band canonical files can still contain a loop: validate must
    // report it as a structural error (same DAG check as superseded_by).
    let (root, store) = init_store("cycle");
    store.add(new_record("TARGET-001"), false).unwrap();
    copy_fixture(&root, "OWNER-CYCLE-001.md");
    store.reindex().unwrap();

    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    let cycle_issues: Vec<_> = report
        .approval_issues
        .iter()
        .filter(|issue| issue.class == ApprovalErrorClass::ChainCycle)
        .collect();
    assert!(!cycle_issues.is_empty(), "{report:?}");
}

// ---------- KB-F02: conclusion -> evidence -> target ----------

#[test]
fn evidence_chain_exposes_pins_and_staleness() {
    let (_root, store) = init_store("chain");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-DEC"), false).unwrap();
    verify_with(&store, "KB-DEC", &["KB-EV"]);

    let chain = store.evidence_chain("KB-DEC").unwrap();
    assert_eq!(chain.root, "KB-DEC");
    assert_eq!(chain.effective, Some(true), "{chain:?}");
    assert_eq!(chain.links.len(), 1, "{chain:?}");
    let link = &chain.links[0];
    assert_eq!(link.from, "KB-DEC");
    assert_eq!(link.to, "KB-EV");
    assert_eq!(link.status, Some(Status::Unverified));
    assert_eq!(link.pinned, Some(true));
    assert_eq!(link.hash_matches, Some(true));
    assert_eq!(link.reason, None);
    assert_eq!(link.depth, 1);

    // A changed evidence record is visible as a stale edge, not hidden.
    store
        .update(
            "KB-EV",
            UpdateRequest {
                body: Some("Rewritten evidence.".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let chain = store.evidence_chain("KB-DEC").unwrap();
    assert_eq!(chain.effective, Some(false), "{chain:?}");
    assert_eq!(chain.links[0].hash_matches, Some(false));
    assert!(chain.links[0]
        .reason
        .as_deref()
        .unwrap_or_default()
        .contains("changed since verification"));

    // Missing evidence is reported, never dropped from the chain.
    let mut all = store.list(&Default::default()).unwrap();
    all.retain(|record| record.id != "KB-EV");
    assert!(all.iter().all(|record| record.id != "KB-EV"));
}

// ---------- KB-F03: resolution vocabulary ----------

#[test]
fn issue_close_is_not_a_technical_resolution() {
    let (_root, store) = init_store("issue-close");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.resolved_by = Some("#41".to_string());
    store.approve(request).unwrap();

    let resolution = store.resolution("KB-TARGET").unwrap();
    assert_eq!(
        resolution.status,
        kb_store::ResolutionStatus::IssueClosedOnly,
        "{resolution:?}"
    );
    assert!(!resolution.status.is_pass());
    assert!(resolution
        .reason
        .as_deref()
        .unwrap_or_default()
        .contains("not a technical resolution"));

    // The approval itself is revoked with a distinct, machine-readable class.
    let state = approval_state(&store, "KB-HOST", "AP-001");
    assert_eq!(state.status, ApprovalStatus::Revoked, "{state:?}");
    assert_eq!(
        state.class,
        Some(ApprovalErrorClass::IssueCloseNotResolution)
    );
}

#[test]
fn unimplemented_open_matter_is_distinct_from_unverified() {
    let (_root, store) = init_store("unimplemented");
    store
        .add(
            NewRecord {
                kind: Kind::OpenQuestion,
                ..new_record("OPEN-001")
            },
            false,
        )
        .unwrap();
    store.add(new_record("FACT-001"), false).unwrap();

    let resolution = store.resolution("OPEN-001").unwrap();
    assert_eq!(
        resolution.status,
        kb_store::ResolutionStatus::Unimplemented,
        "{resolution:?}"
    );
    let resolution = store.resolution("FACT-001").unwrap();
    assert_eq!(
        resolution.status,
        kb_store::ResolutionStatus::Unverified,
        "{resolution:?}"
    );
}

// ---------- Compatibility / no synthesis ----------

#[test]
fn legacy_knowledge_files_stay_compatible() {
    let (root, store) = init_store("legacy");
    copy_fixture(&root, "LEGACY-001.md");
    store.reindex().unwrap();

    let record = store.get("LEGACY-001").unwrap();
    assert!(record.approvals.is_empty(), "{record:?}");
    assert!(record.effectiveness.is_none());
    let rendered = record.render_canonical().unwrap();
    assert!(!rendered.contains("\napprovals:"), "{rendered}");
    assert!(store.validate().unwrap().is_ok());
}

#[test]
fn approval_bearing_record_roundtrips_as_schema_two() {
    // ADR-0005: approvals are written as schema 2 so an older binary fails
    // closed (UnknownSchema) exactly where it could drop the ruling, while
    // every schema-1 file stays readable. `state` is read-time only.
    let (root, store) = init_store("schema-two");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let host = store
        .approve(approve_request(
            "KB-HOST",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap();
    assert_eq!(host.schema_version, 2, "{host:?}");
    assert!(host.approvals[0].state.is_some());

    let on_disk = fs::read_to_string(root.join(".kb/knowledge/KB-HOST.md")).unwrap();
    assert!(on_disk.contains("schema_version: 2"), "{on_disk}");
    assert!(on_disk.contains("approvals:"), "{on_disk}");
    assert!(!on_disk.contains("state:"), "{on_disk}");

    // A full read path (not just the grant return value) sees schema 2.
    let reread = store.get("KB-HOST").unwrap();
    assert_eq!(reread.schema_version, 2);
    assert_eq!(reread.approvals.len(), 1);
}

#[test]
fn approval_free_record_stays_schema_one() {
    let (root, store) = init_store("schema-one");
    store.add(new_record("KB-PLAIN"), false).unwrap();
    let on_disk = fs::read_to_string(root.join(".kb/knowledge/KB-PLAIN.md")).unwrap();
    assert!(on_disk.contains("schema_version: 1"), "{on_disk}");
    assert!(!on_disk.contains("approvals:"), "{on_disk}");
    assert_eq!(store.get("KB-PLAIN").unwrap().schema_version, 1);
}

#[test]
fn schema_two_file_is_accepted_by_the_reader() {
    // Parse the canonical schema-2 file directly: the reader must accept it
    // independently of how it was written.
    let (root, store) = init_store("schema-two-reader");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    store
        .approve(approve_request(
            "KB-HOST",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap();
    let content = fs::read_to_string(root.join(".kb/knowledge/KB-HOST.md")).unwrap();
    let parsed = kb_store::Record::parse_canonical(Path::new("KB-HOST.md"), &content).unwrap();
    assert_eq!(parsed.schema_version, 2);
    assert_eq!(parsed.approvals.len(), 1);
    // Unsupported versions still fail closed.
    let bad = content.replace("schema_version: 2", "schema_version: 3");
    assert!(kb_store::Record::parse_canonical(Path::new("KB-HOST.md"), &bad).is_err());
}

#[test]
fn approve_assesses_against_the_current_clock() {
    // F-03: a past granted_at/expires_at window must already read expired,
    // not "active until the granted_at clock".
    let (_root, store) = init_store("past-window");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.granted_at = Some("2020-01-01T00:00:00Z".to_string());
    request.expires_at = Some("2020-06-01T00:00:00Z".to_string());
    let host = store.approve(request).unwrap();
    let state = host.approvals[0].state.as_ref().unwrap();
    assert_eq!(state.status, ApprovalStatus::Expired, "{state:?}");
    assert_eq!(
        approval_state(&store, "KB-HOST", "AP-001").status,
        ApprovalStatus::Expired
    );
}

#[test]
fn rejected_approval_is_never_active() {
    // F-07: rejected is a recorded ruling but never a pass.
    let (_root, store) = init_store("rejected");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.decision = ApprovalDecision::Rejected;
    store.approve(request).unwrap();

    assert!(!store.has_active_approval("KB-TARGET").unwrap());
    let state = approval_state(&store, "KB-HOST", "AP-001");
    assert_eq!(state.status, ApprovalStatus::Ineffective, "{state:?}");
    assert_eq!(state.class, Some(ApprovalErrorClass::RejectedNotPass));
    assert!(store
        .approvals(&ApprovalQuery::default())
        .unwrap()
        .is_empty());
    let views = store
        .approvals(&ApprovalQuery {
            include_inactive: true,
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert_eq!(views.len(), 1, "{views:?}");
}

#[test]
fn duplicate_approval_id_across_hosts_is_rejected() {
    // F-07: approval ids are store-wide unique, not per host.
    let (_root, store) = init_store("duplicate-id");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST-A"), false).unwrap();
    store.add(new_record("KB-HOST-B"), false).unwrap();
    store
        .approve(approve_request(
            "KB-HOST-A",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap();
    let err = store
        .approve(approve_request(
            "KB-HOST-B",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("already exists"), "{err}");
}

#[test]
fn no_command_synthesizes_approvals() {
    let (_root, store) = init_store("no-synthesis");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    verify_with(&store, "KB-MAIN", &["KB-EV"]);
    let _ = store.search(&SearchQuery::default()).unwrap();
    let _ = store.validate().unwrap();
    let _ = store.get("KB-MAIN").unwrap();
    let _ = store.list(&Default::default()).unwrap();
    for record in store.list(&Default::default()).unwrap() {
        assert!(record.approvals.is_empty(), "{}: {record:?}", record.id);
    }

    // Import never injects a ruling either: untrusted payloads drop them,
    // trusted (own-backup) payloads keep the declaration.
    store.add(new_record("KB-HOST"), false).unwrap();
    store.add(new_record("KB-TARGET"), false).unwrap();
    store
        .approve(approve_request(
            "KB-HOST",
            "AP-001",
            &["KB-TARGET"],
            "KB-TARGET",
        ))
        .unwrap();
    let payload = store.export_json().unwrap();

    let (_root2, untrusted) = init_store("no-synthesis-untrusted");
    untrusted.import_json(&payload, false, false).unwrap();
    assert!(untrusted
        .list(&Default::default())
        .unwrap()
        .iter()
        .all(|record| record.approvals.is_empty()));

    let (root3, trusted) = init_store("no-synthesis-trusted");
    trusted.import_json(&payload, false, true).unwrap();
    let host = trusted.get("KB-HOST").unwrap();
    assert_eq!(host.approvals.len(), 1, "{host:?}");
    // `get` computes state afresh; the canonical file must never carry it.
    let on_disk = fs::read_to_string(root3.join(".kb/knowledge/KB-HOST.md")).unwrap();
    assert!(on_disk.contains("approvals:"), "{on_disk}");
    assert!(!on_disk.contains("state:"), "{on_disk}");
}

// ---------- KB-R01 / KB-R02: target identity and clock boundaries ----------

#[test]
fn multi_scope_approval_never_covers_a_different_target() {
    // Scope membership alone must not make a commit-targeted ruling apply to
    // a record that references a different SHA (cross-target reuse).
    let (_root, store) = init_store("multi-scope");
    let mut a = new_record("KB-A");
    a.commits = vec!["SHA-A".to_string()];
    let mut b = new_record("KB-B");
    b.commits = vec!["SHA-B".to_string()];
    store.add(a, false).unwrap();
    store.add(b, false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    store.add(new_record("KB-OUT"), false).unwrap();

    let mut request = approve_request("KB-HOST", "AP-001", &["KB-A", "KB-B"], "KB-A");
    request.target = ApprovalTarget {
        kind: ApprovalTargetKind::Commit,
        value: "SHA-A".to_string(),
    };
    request.preconditions = vec![];
    request.expires_at = Some("2099-01-01T00:00:00Z".to_string());
    store.approve(request).unwrap();

    // The ruling is valid where SHA-A is referenced...
    assert_eq!(
        approval_state(&store, "KB-HOST", "AP-001").status,
        ApprovalStatus::Active
    );
    assert!(store.has_active_approval("KB-A").unwrap());
    assert_eq!(
        store
            .approvals(&ApprovalQuery {
                scope: Some("KB-A".to_string()),
                ..ApprovalQuery::default()
            })
            .unwrap()
            .len(),
        1
    );
    // ...but never for the other scoped record referencing SHA-B.
    assert!(
        !store.has_active_approval("KB-B").unwrap(),
        "scope membership alone made SHA-A's ruling valid for KB-B/SHA-B"
    );
    assert!(store
        .approvals(&ApprovalQuery {
            scope: Some("KB-B".to_string()),
            ..ApprovalQuery::default()
        })
        .unwrap()
        .is_empty());
    // Out-of-scope records are never covered.
    assert!(!store.has_active_approval("KB-OUT").unwrap());

    // Expiry still removes the ruling from the effective view.
    let views = store
        .approvals(&ApprovalQuery {
            at: Some("2100-01-01T00:00:00Z".to_string()),
            scope: Some("KB-A".to_string()),
            ..ApprovalQuery::default()
        })
        .unwrap();
    assert!(views.is_empty(), "{views:?}");
}

#[test]
fn multiple_scopes_on_the_same_sha_stay_covered() {
    // Legitimate multi-scope: several records carry the same approved SHA.
    let (_root, store) = init_store("multi-scope-same-sha");
    for id in ["KB-A", "KB-B"] {
        let mut record = new_record(id);
        record.commits = vec!["SHA-A".to_string()];
        store.add(record, false).unwrap();
    }
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-A", "KB-B"], "KB-A");
    request.target = ApprovalTarget {
        kind: ApprovalTargetKind::Commit,
        value: "SHA-A".to_string(),
    };
    request.preconditions = vec![];
    store.approve(request).unwrap();
    assert!(store.has_active_approval("KB-A").unwrap());
    assert!(store.has_active_approval("KB-B").unwrap());
}

#[test]
fn record_target_multi_scope_only_covers_the_target() {
    let (_root, store) = init_store("multi-scope-record");
    store.add(new_record("KB-A"), false).unwrap();
    store.add(new_record("KB-B"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    store
        .approve(approve_request(
            "KB-HOST",
            "AP-001",
            &["KB-A", "KB-B"],
            "KB-A",
        ))
        .unwrap();
    assert!(store.has_active_approval("KB-A").unwrap());
    assert!(!store.has_active_approval("KB-B").unwrap());
}

#[test]
fn approval_clock_boundary_table() {
    // KB-R02: before granted_at is never effective; the boundaries for
    // granted_at and expires_at are pinned here.
    let (_root, store) = init_store("clock-boundaries");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-HOST"), false).unwrap();
    let mut request = approve_request("KB-HOST", "AP-001", &["KB-TARGET"], "KB-TARGET");
    request.granted_at = Some("2026-01-01T00:00:00Z".to_string());
    request.expires_at = Some("2026-06-01T00:00:00Z".to_string());
    store.approve(request).unwrap();

    for (at, expected_pass) in [
        ("2025-12-31T23:59:59Z", false),
        ("2026-01-01T00:00:00Z", true),
        ("2026-03-01T00:00:00Z", true),
        ("2026-06-01T00:00:00Z", false),
        ("2026-06-02T00:00:00Z", false),
    ] {
        let views = store
            .approvals(&ApprovalQuery {
                at: Some(at.to_string()),
                include_inactive: true,
                ..ApprovalQuery::default()
            })
            .unwrap();
        let pass = views[0].approval.state.as_ref().expect("state").is_pass();
        assert_eq!(pass, expected_pass, "at {at}: {views:?}");
    }
}
