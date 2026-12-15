//! End-to-end store tests: init → add → get → search → update → verify →
//! export → import → reindex, plus conflict, promotion, input, secret, size,
//! schema, and corruption rules.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{
    Index, IndexEntry, Kind, ListFilter, NewRecord, SearchQuery, Status, Store, UpdateRequest,
    VerifyRequest,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-store-test-{}-{name}-{n}", std::process::id()));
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
        body: format!("Body of {id} about secure boot order."),
    }
}

fn init_store(name: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    (root, store)
}

#[test]
fn init_is_idempotent_and_layout_exists() {
    let (root, _) = init_store("init");
    Store::init(&root).unwrap();
    assert!(root.join(".kb/knowledge").is_dir());
    assert!(root.join(".kb/index.json").is_file());
}

#[test]
fn open_refuses_non_store_dir() {
    let root = test_root("open");
    assert!(Store::open(&root).is_err());
}

#[test]
fn add_get_roundtrip() {
    let (_root, store) = init_store("add-get");
    let added = store.add(new_record("KB-001"), false).unwrap();
    assert_eq!(added.generation, 0);
    assert_eq!(added.status, Status::Unverified);
    let fetched = store.get("KB-001").unwrap();
    assert_eq!(fetched, added);
}

#[test]
fn duplicate_add_is_refused() {
    let (_root, store) = init_store("dup");
    store.add(new_record("KB-001"), false).unwrap();
    let err = store.add(new_record("KB-001"), false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::AlreadyExists(_)));
}

#[test]
fn invalid_ids_are_refused() {
    let (_root, store) = init_store("bad-id");
    for id in ["ab", "A", "has space", "../KB-001", "KB/001", "KB.001"] {
        let mut input = new_record(id);
        input.id = id.to_string();
        assert!(store.add(input, false).is_err(), "{id}");
    }
    assert!(store.get("../KB-001").is_err());
}

#[test]
fn update_bumps_generation_and_conflict_is_detected() {
    let (_root, store) = init_store("conflict");
    store.add(new_record("KB-001"), false).unwrap();
    let updated = store
        .update(
            "KB-001",
            UpdateRequest {
                title: Some("New title".to_string()),
                if_generation: Some(0),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    assert_eq!(updated.generation, 1);
    assert_eq!(updated.title, "New title");
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                title: Some("Stale write".to_string()),
                if_generation: Some(0),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    match err {
        kb_store::StoreError::GenerationConflict {
            expected, actual, ..
        } => {
            assert_eq!((expected, actual), (0, 1));
        }
        other => panic!("expected GenerationConflict, got {other:?}"),
    }
}

#[test]
fn verify_enforces_method_and_evidence() {
    let (_root, store) = init_store("verify-rules");
    store.add(new_record("KB-001"), false).unwrap();

    // Missing method.
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "   ".to_string(),
                evidence: vec!["KB-002".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::MissingMethod));

    // Self-claim method.
    for method in [
        "self",
        "self-claim",
        "AI self claim",
        "selfclaim",
        "SelfClaim",
        "self.claim",
        "self/claim",
    ] {
        let err = store
            .verify(
                "KB-001",
                VerifyRequest {
                    method: method.to_string(),
                    evidence: vec!["KB-002".to_string()],
                    verifier: None,
                    note: None,
                    if_generation: None,
                    allow_secrets: false,
                },
            )
            .unwrap_err();
        assert!(
            matches!(err, kb_store::StoreError::SelfClaim(_)),
            "{method}: {err:?}"
        );
    }

    // No evidence.
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec![],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::MissingEvidence));

    // Unknown evidence.
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-999".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::UnknownEvidence(_)));

    // Self evidence.
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-001".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::SelfClaim(_)));
}

#[test]
fn verify_success_and_frozen_update() {
    let (_root, store) = init_store("verify-ok");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    let verified = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-002".to_string()],
                verifier: Some("tech-writer".to_string()),
                note: None,
                if_generation: Some(0),
                allow_secrets: false,
            },
        )
        .unwrap();
    assert_eq!(verified.status, Status::Verified);
    assert_eq!(verified.generation, 1);
    assert!(verified.verification.is_some());

    // Verified records refuse normal updates.
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                title: Some("Edit after verify".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::ReadOnlyStatus(_, _)));

    // Verified records can now be revoked (verified -> invalidated); the
    // body stays frozen and revocation preserves the verification provenance.
    // KB-R17: revoking a verified record requires a non-empty reason.
    let revoked = store
        .invalidate(
            "KB-001",
            Some("superseded by rev C".to_string()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(revoked.status, Status::Invalidated);
}

#[test]
fn dispute_and_invalidate_transitions() {
    let (_root, store) = init_store("dispute");
    store.add(new_record("KB-001"), false).unwrap();
    let disputed = store
        .dispute(
            "KB-001",
            Some("conflicting manual".to_string()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(disputed.status, Status::Disputed);
    let invalid = store
        .invalidate("KB-001", Some("retracted".to_string()), None, false)
        .unwrap();
    assert_eq!(invalid.status, Status::Invalidated);
    assert_eq!(
        invalid.verification.unwrap().note.as_deref(),
        Some("retracted")
    );
}

#[test]
fn supersede_requires_existing_target() {
    let (_root, store) = init_store("supersede");
    store.add(new_record("KB-001"), false).unwrap();
    let err = store.supersede("KB-001", "KB-999", None).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::NotFound(_)));
    store.add(new_record("KB-002"), false).unwrap();
    let old = store.supersede("KB-001", "KB-002", None).unwrap();
    assert_eq!(old.status, Status::Superseded);
    assert_eq!(old.superseded_by.as_deref(), Some("KB-002"));
}

#[test]
fn search_filters_and_verified_first() {
    let (_root, store) = init_store("search");
    let mut first = new_record("KB-001");
    first.body = "secure boot key enrollment".to_string();
    store.add(first, false).unwrap();
    let mut second = new_record("KB-002");
    second.kind = Kind::Hypothesis;
    second.tags = vec!["other".to_string()];
    second.project = "firmware".to_string();
    second.issues = vec!["ISS-7".to_string()];
    second.prs = vec!["PR-8".to_string()];
    second.commits = vec!["abcdef123".to_string()];
    second.body = "SECURE BOOT audit".to_string();
    store.add(second, false).unwrap();
    let mut third = new_record("KB-003");
    third.tags = vec!["unrelated".to_string()];
    third.body = "Quarterly rotation schedule for on-call duties.".to_string();
    store.add(third, false).unwrap();
    // Verify KB-002 so it ranks first among "secure boot" hits.
    store
        .verify(
            "KB-002",
            VerifyRequest {
                method: "audit-log".to_string(),
                evidence: vec!["KB-001".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();

    let hits = store
        .search(&SearchQuery {
            text: "secure boot".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, "KB-002");
    assert_eq!(hits[1].id, "KB-001");
    assert!(!hits[0].sources.is_empty());
    assert_eq!(hits[0].status, Status::Verified);

    // Kind filter.
    let hits = store
        .search(&SearchQuery {
            kinds: vec![Kind::Hypothesis],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "KB-002");

    // Tag / project / issue / pr / sha filters.
    for query in [
        SearchQuery {
            tags: vec!["other".to_string()],
            ..Default::default()
        },
        SearchQuery {
            project: Some("firmware".to_string()),
            ..Default::default()
        },
        SearchQuery {
            issue: Some("ISS-7".to_string()),
            ..Default::default()
        },
        SearchQuery {
            pr: Some("PR-8".to_string()),
            ..Default::default()
        },
        SearchQuery {
            sha: Some("abcdef".to_string()),
            ..Default::default()
        },
        SearchQuery {
            related: Some("KB-001".to_string()),
            ..Default::default()
        },
    ] {
        let hits = store.search(&query).unwrap();
        assert!(hits.iter().any(|h| h.id == "KB-002"), "{query:?}");
    }

    // Supersede KB-003; it must vanish from default search.
    store.supersede("KB-003", "KB-001", None).unwrap();
    let hits = store.search(&SearchQuery::default()).unwrap();
    assert!(!hits.iter().any(|h| h.id == "KB-003"));
    let hits = store
        .search(&SearchQuery {
            include_superseded: true,
            ..Default::default()
        })
        .unwrap();
    assert!(hits.iter().any(|h| h.id == "KB-003"));
}

#[test]
fn list_filters() {
    let (_root, store) = init_store("list");
    store.add(new_record("KB-001"), false).unwrap();
    let mut second = new_record("KB-002");
    second.kind = Kind::Decision;
    store.add(second, false).unwrap();
    let all = store.list(&ListFilter::default()).unwrap();
    assert_eq!(all.len(), 2);
    let filtered = store
        .list(&ListFilter {
            kinds: vec![Kind::Decision],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "KB-002");
    let tagged = store
        .list(&ListFilter {
            tag: Some("boot".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tagged.len(), 2);
}

#[test]
fn secrets_refused_unless_allowed() {
    let (_root, store) = init_store("secrets");
    let mut input = new_record("KB-001");
    input.body = "deploy token ghp_deadbeef123".to_string();
    let err = store.add(input.clone(), false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::SecretDetected(_)));
    let added = store.add(input, true).unwrap();
    assert_eq!(added.id, "KB-001");
}

#[test]
fn oversized_body_is_refused() {
    let (_root, store) = init_store("size");
    let mut input = new_record("KB-001");
    input.body = "x".repeat(256 * 1024 + 1);
    let err = store.add(input, false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::TooLarge(_)));
}

#[test]
fn unknown_schema_fails_closed() {
    let (root, store) = init_store("schema");
    store.add(new_record("KB-001"), false).unwrap();
    let path = root.join(".kb/knowledge/KB-001.md");
    let content = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        content.replace("schema_version: 1", "schema_version: 99"),
    )
    .unwrap();
    let err = store.get("KB-001").unwrap_err();
    assert!(matches!(err, kb_store::StoreError::UnknownSchema(99)));
}

#[test]
fn corrupt_file_is_detected() {
    let (root, store) = init_store("corrupt");
    store.add(new_record("KB-001"), false).unwrap();
    fs::write(
        root.join(".kb/knowledge/KB-001.md"),
        "definitely not front-matter",
    )
    .unwrap();
    let err = store.get("KB-001").unwrap_err();
    assert!(matches!(err, kb_store::StoreError::Corrupt { .. }));
    let report = store.validate().unwrap();
    assert!(!report.is_ok());
}

#[test]
fn reindex_is_regenerable_and_corruption_detected() {
    let (root, store) = init_store("reindex");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    let index = store.reindex().unwrap();
    assert_eq!(index.len(), 2);
    fs::remove_file(root.join(".kb/index.json")).unwrap();
    assert!(store.load_index().is_err());
    let rebuilt = store.reindex().unwrap();
    assert_eq!(rebuilt.len(), 2);
    fs::write(root.join(".kb/index.json"), "{broken json").unwrap();
    let err = store.load_index().unwrap_err();
    assert!(matches!(err, kb_store::StoreError::IndexCorrupt { .. }));
    // Repair via reindex and confirm the snapshot parses again.
    let repaired = store.reindex().unwrap();
    assert_eq!(repaired.len(), 2);
    let loaded: Index = store.load_index().unwrap();
    assert_eq!(loaded.entries.len(), 2);
}

#[test]
fn export_import_roundtrip() {
    let (_root, store) = init_store("export");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    let payload = store.export_json().unwrap();

    let (_root2, store2) = init_store("import");
    let report = store2.import_json(&payload, false, false).unwrap();
    assert!(report.is_ok());
    assert_eq!(report.imported, 2);
    assert_eq!(store2.get("KB-001").unwrap().title, "Title KB-001");

    // Re-importing the same payload reports duplicates.
    let report = store2.import_json(&payload, false, false).unwrap();
    assert!(!report.is_ok());
    assert_eq!(report.imported, 0);
    assert_eq!(report.errors.len(), 2);
}

#[test]
fn lock_contention_and_stale_replacement() {
    let (_root, store) = init_store("lock");
    // A live lock (own PID, fresh timestamp) blocks writers.
    let lock_path = store.lock_path();
    fs::write(
        &lock_path,
        format!("pid={} time={}\n", std::process::id(), kb_now_secs()),
    )
    .unwrap();
    let err = store.add(new_record("KB-001"), false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::Locked(_)));
    // An ancient lock from a dead PID is stale and replaced.
    fs::write(&lock_path, format!("pid={} time=1\n", u32::MAX - 7)).unwrap();
    store.add(new_record("KB-001"), false).unwrap();
    assert!(store.get("KB-001").is_ok());
    // The lock is released after the write.
    assert!(!lock_path.exists());
}

fn kb_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[test]
fn validate_passes_on_healthy_store() {
    let (_root, store) = init_store("healthy");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "manual-review".to_string(),
                evidence: vec!["KB-002".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    assert_eq!(report.checked, 2);
}

#[test]
fn validate_flags_dangling_evidence() {
    let (root, store) = init_store("dangling");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    // Bypass the verify-time existence check by editing the file directly.
    let path = root.join(".kb/knowledge/KB-001.md");
    let content = fs::read_to_string(&path).unwrap();
    fs::write(&path, content.replace("evidence: []", "evidence: [KB-404]")).unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok());
    assert!(report.errors.iter().any(|e| e.contains("KB-404")));
}

#[test]
fn verify_note_secrets_refused_unless_allowed() {
    // KBINFRA-01: promotion/transition note fields are scanned too.
    let (_root, store) = init_store("verify-note-secret");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "doc-review".to_string(),
                evidence: vec!["KB-002".to_string()],
                verifier: None,
                note: Some("token ghp_deadbeef123".to_string()),
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::SecretDetected(_)));
    let ok = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "doc-review".to_string(),
                evidence: vec!["KB-002".to_string()],
                verifier: None,
                note: Some("token ghp_deadbeef123".to_string()),
                if_generation: None,
                allow_secrets: true,
            },
        )
        .unwrap();
    assert_eq!(ok.status, Status::Verified);
    let err = store
        .dispute(
            "KB-002",
            Some("aws_secret_access_key=wJalr".to_string()),
            None,
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::SecretDetected(_)));
    let err = store
        .invalidate(
            "KB-002",
            Some("password = hunter2".to_string()),
            None,
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::SecretDetected(_)));
}

#[test]
fn import_enforces_promotion_invariants() {
    // KBINFRA-02: forged verified/superseded payloads are import errors.
    let (_root, store) = init_store("import-gates");
    store.add(new_record("KB-SEED"), false).unwrap();
    let exported = store.export_json().unwrap();
    let mut records: Vec<serde_json::Value> = serde_json::from_str(&exported).unwrap();
    // Forge: verified without method/evidence.
    records[0]["status"] = serde_json::Value::String("verified".to_string());
    records[0].as_object_mut().unwrap().remove("method");
    records[0]["evidence"] = serde_json::Value::Array(vec![]);
    // Forge: superseded without superseded_by.
    let mut second = records[0].clone();
    second["id"] = serde_json::Value::String("KB-Y".to_string());
    second["status"] = serde_json::Value::String("superseded".to_string());
    let payload = serde_json::to_string(&vec![records[0].clone(), second]).unwrap();
    let (_root2, store2) = init_store("import-gates-2");
    let report = store2.import_json(&payload, false, false).unwrap();
    assert_eq!(report.imported, 0, "{report:?}");
    assert_eq!(report.errors.len(), 2, "{report:?}");
}

#[test]
fn self_claim_normalization_has_no_trivial_bypass() {
    // KBINFRA-03: separator-stripped variants are refused as well.
    let (_root, store) = init_store("selfclaim");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    for method in [
        "selfclaim",
        "SelfClaim",
        "self_report",
        "self report",
        "selfreport",
    ] {
        let err = store
            .verify(
                "KB-001",
                VerifyRequest {
                    method: method.to_string(),
                    evidence: vec!["KB-002".to_string()],
                    verifier: None,
                    note: None,
                    if_generation: None,
                    allow_secrets: false,
                },
            )
            .unwrap_err();
        assert!(
            matches!(err, kb_store::StoreError::SelfClaim(_)),
            "method '{method}' was not refused"
        );
    }
}

#[test]
fn import_demotes_verified_unless_trusted() {
    // KB-R02: a normal import is never a promotion path.
    let (_root, store) = init_store("import-demote-src");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-EV"), false).unwrap();
    store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: Some("tech-writer".to_string()),
                note: Some("checked against rev C".to_string()),
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    store
        .dispute("KB-EV", Some("conflicting errata".to_string()), None, false)
        .unwrap();
    store.add(new_record("KB-OLD"), false).unwrap();
    store.add(new_record("KB-NEW"), false).unwrap();
    store.supersede("KB-OLD", "KB-NEW", None).unwrap();
    let payload = store.export_json().unwrap();

    // Untrusted import: `verified` is demoted, reference data is kept, and
    // bookkeeping is reset; disputed / superseded import as-is.
    let (_root2, store2) = init_store("import-demote");
    let report = store2.import_json(&payload, false, false).unwrap();
    assert!(report.is_ok(), "{report:?}");
    let demoted = store2.get("KB-001").unwrap();
    assert_eq!(demoted.status, Status::Unverified);
    assert_eq!(demoted.generation, 0);
    assert_eq!(demoted.method.as_deref(), Some("hardware-manual"));
    assert_eq!(demoted.evidence, vec!["KB-EV".to_string()]);
    let provenance = demoted.verification.expect("reference data is kept");
    assert_eq!(provenance.method, "hardware-manual");
    assert_eq!(provenance.verifier.as_deref(), Some("tech-writer"));
    assert_eq!(provenance.note.as_deref(), Some("checked against rev C"));
    assert_eq!(store2.get("KB-EV").unwrap().status, Status::Disputed);
    let old = store2.get("KB-OLD").unwrap();
    assert_eq!(old.status, Status::Superseded);
    assert_eq!(old.superseded_by.as_deref(), Some("KB-NEW"));
    assert!(store2.validate().unwrap().is_ok());

    // Trusted restore (own backups only): `verified` is preserved only
    // when its evidence still rests on live grounds (KB-R13): here KB-EV is
    // disputed, so KB-001 is refused while the rest imports, leaving no
    // dangling dependents behind.
    let (_root3, store3) = init_store("import-trusted");
    let report = store3.import_json(&payload, false, true).unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 3, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(
        report.errors[0].contains("KB-001") && report.errors[0].contains("disputed"),
        "{report:?}"
    );
    assert!(store3.get("KB-001").is_err());
    assert_eq!(store3.get("KB-EV").unwrap().status, Status::Disputed);
    assert!(store3.validate().unwrap().is_ok(), "{report:?}");
}

#[test]
fn verify_rejects_revoked_evidence() {
    // KB-R05: evidence is read through the canonical path and revoked
    // records cannot ground a current verification.
    let (root, store) = init_store("verify-revoked-ev");
    store.add(new_record("KB-TARGET"), false).unwrap();
    store.add(new_record("KB-GOOD"), false).unwrap();
    store.add(new_record("KB-BAD-INV"), false).unwrap();
    store.add(new_record("KB-BAD-SUP"), false).unwrap();
    store.add(new_record("KB-NEXT"), false).unwrap();
    store.add(new_record("KB-T2"), false).unwrap();

    // Unverified evidence stays allowed (no verified-only circularity).
    let verified = store
        .verify(
            "KB-TARGET",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-GOOD".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    assert_eq!(verified.status, Status::Verified);

    // Invalidated evidence is refused as current grounds.
    store
        .invalidate("KB-BAD-INV", Some("retracted".to_string()), None, false)
        .unwrap();
    let err = store
        .verify(
            "KB-T2",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-BAD-INV".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::RevokedEvidence(_)),
        "{err:?}"
    );

    // Superseded evidence is refused as current grounds.
    store.supersede("KB-BAD-SUP", "KB-NEXT", None).unwrap();
    let err = store
        .verify(
            "KB-T2",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-BAD-SUP".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::RevokedEvidence(_)),
        "{err:?}"
    );

    // Unparseable evidence is refused (read, not just existence-checked).
    fs::write(
        root.join(".kb/knowledge/KB-GOOD.md"),
        "definitely not front-matter",
    )
    .unwrap();
    let err = store
        .verify(
            "KB-T2",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-GOOD".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::UnknownEvidence(_)),
        "{err:?}"
    );
}

#[test]
fn verified_revocation_preserves_provenance() {
    // KB-R06: verified -> disputed / invalidated keeps the verification
    // method/verifier and only sets the note/reason; the body stays frozen.
    let (_root, store) = init_store("revoke");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-EV"), false).unwrap();
    store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: Some("tech-writer".to_string()),
                note: Some("rev C".to_string()),
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();

    let disputed = store
        .dispute(
            "KB-001",
            Some("conflicting errata".to_string()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(disputed.status, Status::Disputed);
    let provenance = disputed.verification.expect("provenance is kept");
    assert_eq!(provenance.method, "hardware-manual");
    assert_eq!(provenance.verifier.as_deref(), Some("tech-writer"));
    assert_eq!(provenance.note.as_deref(), Some("conflicting errata"));

    let invalid = store
        .invalidate("KB-001", Some("errata confirmed".to_string()), None, false)
        .unwrap();
    assert_eq!(invalid.status, Status::Invalidated);
    let provenance = invalid.verification.expect("provenance is kept");
    assert_eq!(provenance.method, "hardware-manual");
    assert_eq!(provenance.verifier.as_deref(), Some("tech-writer"));
    assert_eq!(provenance.note.as_deref(), Some("errata confirmed"));

    // The body stays frozen through revocation.
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                title: Some("edit after revoke".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::ReadOnlyStatus(_, _)));

    // Direct verified -> invalidated preserves provenance too.
    store.add(new_record("KB-002"), false).unwrap();
    store
        .verify(
            "KB-002",
            VerifyRequest {
                method: "hardware-manual".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: Some("tech-writer".to_string()),
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    let invalid = store
        .invalidate("KB-002", Some("bad batch".to_string()), None, false)
        .unwrap();
    assert_eq!(invalid.status, Status::Invalidated);
    let provenance = invalid.verification.expect("provenance is kept");
    assert_eq!(provenance.method, "hardware-manual");
    assert_eq!(provenance.verifier.as_deref(), Some("tech-writer"));
    assert_eq!(provenance.note.as_deref(), Some("bad batch"));
}

#[test]
fn validate_flags_verified_citing_revoked_evidence() {
    // KB-R05/R06 follow-through, KB-R23 reporting: a verified record
    // whose evidence is later revoked is reported as a *warning* (the
    // record is ineffective but the store is not corrupt), so the report
    // stays `is_ok` while naming the record, the grounds, and the
    // re-verify recovery. Reads agree: the record is not served as valid.
    let (_root, store) = init_store("validate-revoked");
    store.add(new_record("KB-MAIN"), false).unwrap();
    store.add(new_record("KB-EV1"), false).unwrap();
    store.add(new_record("KB-EV2"), false).unwrap();
    store.add(new_record("KB-NEXT"), false).unwrap();
    store
        .verify(
            "KB-MAIN",
            VerifyRequest {
                method: "audit-log".to_string(),
                evidence: vec!["KB-EV1".to_string(), "KB-EV2".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    assert!(store.validate().unwrap().is_ok());

    // Superseded grounds warn the same way (never errors, never corrupt).
    store.supersede("KB-EV2", "KB-NEXT", None).unwrap();
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(
        report.warnings.iter().any(|w| w.contains("KB-MAIN")
            && w.contains("KB-EV2")
            && w.contains("superseded")
            && w.contains("re-verify")),
        "{report:?}"
    );
    assert!(
        report.warnings.iter().all(|w| !w.contains("corrupt")),
        "{report:?}"
    );
    // Reads agree: ineffective, but the canonical status is untouched.
    let main = store.get("KB-MAIN").unwrap();
    assert_eq!(main.status, Status::Verified);
    assert!(!effectiveness_of(&main).0, "{main:?}");

    // With both grounds revoked the first dead edge wins: still exactly
    // one warning, still `is_ok`, still ineffective on reads.
    store
        .invalidate("KB-EV1", Some("retracted".to_string()), None, false)
        .unwrap();
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.warnings.len(), 1, "{report:?}");
    assert!(
        report.warnings[0].contains("KB-MAIN")
            && report.warnings[0].contains("KB-EV1")
            && report.warnings[0].contains("invalidated"),
        "{report:?}"
    );
    assert!(!effectiveness_of(&store.get("KB-MAIN").unwrap()).0);
}

#[test]
fn index_sync_failure_is_distinct_and_recoverable() {
    // KB-R07: the canonical write succeeds but the index refresh fails, so
    // the mutation must surface a distinct error carrying id + generation
    // (not a generic write failure), and a later reindex must recover.
    let (root, store) = init_store("index-sync");
    // Fault injection: block the snapshot path with a directory so the
    // atomic index rewrite fails while the canonical write still succeeds.
    fs::remove_file(root.join(".kb/index.json")).unwrap();
    fs::create_dir(root.join(".kb/index.json")).unwrap();
    let err = store.add(new_record("KB-001"), false).unwrap_err();
    let message = err.to_string();
    match err {
        kb_store::StoreError::IndexSync { id, generation, .. } => {
            assert_eq!(id, "KB-001");
            assert_eq!(generation, 0);
        }
        other => panic!("expected IndexSync, got {other:?}"),
    }
    assert!(message.contains("reindex"), "{message}");
    assert!(message.contains("KB-001"), "{message}");
    // The canonical record persisted despite the index failure: no duplicate
    // registration is needed (retrying the add hits AlreadyExists, and the
    // generation is already bumped on disk).
    let fetched = store.get("KB-001").unwrap();
    assert_eq!(fetched.id, "KB-001");
    assert_eq!(fetched.generation, 0);
    let dup = store.add(new_record("KB-001"), false).unwrap_err();
    assert!(
        matches!(dup, kb_store::StoreError::AlreadyExists(_)),
        "{dup:?}"
    );
    // Recovery: unblock the snapshot path and reindex rebuilds it.
    fs::remove_dir(root.join(".kb/index.json")).unwrap();
    let rebuilt = store.reindex().unwrap();
    assert_eq!(rebuilt.len(), 1);
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
}

#[test]
fn validate_flags_record_missing_from_index() {
    // KB-R08: a record absent from the snapshot is stale-index drift, and
    // reindex (not re-adding) is the recovery.
    let (root, store) = init_store("validate-stale-missing");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();
    assert!(store.validate().unwrap().is_ok());
    // Drop one entry from the snapshot without touching canonical files.
    let mut index: Index =
        serde_json::from_str(&fs::read_to_string(root.join(".kb/index.json")).unwrap()).unwrap();
    index.entries.retain(|entry| entry.id != "KB-002");
    fs::write(
        root.join(".kb/index.json"),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("KB-002")
            && e.contains("missing from index")
            && e.contains("reindex")),
        "{report:?}"
    );
    // Canonical files are untouched and reindex recovers.
    assert_eq!(store.get("KB-002").unwrap().title, "Title KB-002");
    assert_eq!(store.reindex().unwrap().len(), 2);
    assert!(store.validate().unwrap().is_ok());
}

#[test]
fn validate_flags_ghost_index_entry() {
    // KB-R08: a snapshot entry with no canonical file is stale-index drift.
    let (root, store) = init_store("validate-ghost");
    store.add(new_record("KB-001"), false).unwrap();
    assert!(store.validate().unwrap().is_ok());
    let mut index: Index =
        serde_json::from_str(&fs::read_to_string(root.join(".kb/index.json")).unwrap()).unwrap();
    index.entries.push(IndexEntry {
        id: "KB-GHOST".to_string(),
        kind: Kind::Fact,
        status: Status::Unverified,
        title: "Ghost".to_string(),
        project: "bios".to_string(),
        tags: vec![],
        updated_at: "2026-01-01T00:00:00Z".to_string(),
        generation: 0,
    });
    fs::write(
        root.join(".kb/index.json"),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("KB-GHOST")
            && e.contains("no canonical file")
            && e.contains("reindex")),
        "{report:?}"
    );
    // The ghost is not a record: get() still reports it missing, and
    // reindex drops the phantom entry.
    assert!(store.get("KB-GHOST").is_err());
    assert_eq!(store.reindex().unwrap().len(), 1);
    assert!(store.validate().unwrap().is_ok());
}

#[test]
fn validate_flags_generation_mismatch_with_index() {
    // KB-R08: canonical-vs-snapshot generation skew is stale-index drift.
    let (root, store) = init_store("validate-gen-skew");
    store.add(new_record("KB-001"), false).unwrap();
    assert!(store.validate().unwrap().is_ok());
    let mut index: Index =
        serde_json::from_str(&fs::read_to_string(root.join(".kb/index.json")).unwrap()).unwrap();
    index.entries[0].generation = 99;
    fs::write(
        root.join(".kb/index.json"),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("KB-001")
            && e.contains("generation mismatch")
            && e.contains("reindex")),
        "{report:?}"
    );
    // The canonical record is untouched (generation 0) and reindex resyncs.
    assert_eq!(store.get("KB-001").unwrap().generation, 0);
    assert_eq!(store.reindex().unwrap().len(), 1);
    assert!(store.validate().unwrap().is_ok());
}

#[test]
fn validate_flags_corrupt_and_missing_index() {
    // KB-R08: a corrupt or missing snapshot is reported as an actionable
    // error (not a second source of truth), and reindex regenerates it.
    let (root, store) = init_store("validate-index-broken");
    store.add(new_record("KB-001"), false).unwrap();
    assert!(store.validate().unwrap().is_ok());
    // Corrupt snapshot.
    fs::write(root.join(".kb/index.json"), "{broken json").unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("index") && e.contains("reindex")),
        "{report:?}"
    );
    // Missing snapshot.
    fs::remove_file(root.join(".kb/index.json")).unwrap();
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("index") && e.contains("reindex")),
        "{report:?}"
    );
    // Canonical files survived both states and reindex regenerates.
    assert_eq!(store.get("KB-001").unwrap().generation, 0);
    assert_eq!(store.reindex().unwrap().len(), 1);
    assert!(store.validate().unwrap().is_ok());
}

#[test]
fn id_reference_fields_reject_free_text() {
    // P1: evidence/related accept only ID-shaped values on update and import.
    let (_root, store) = init_store("id-refs");
    store.add(new_record("KB-001"), false).unwrap();
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                evidence: Some(vec!["ghp_deadbeef123".to_string()]),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                related: Some(vec!["not an id!".to_string()]),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    // Well-formed IDs still pass.
    store.add(new_record("KB-002"), false).unwrap();
    let ok = store
        .update(
            "KB-001",
            UpdateRequest {
                evidence: Some(vec!["KB-002".to_string()]),
                related: Some(vec!["KB-002".to_string()]),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    assert_eq!(ok.evidence, vec!["KB-002".to_string()]);
    // Import with non-ID references is rejected, not persisted.
    let exported = store.export_json().unwrap();
    let mut records: Vec<serde_json::Value> = serde_json::from_str(&exported).unwrap();
    records[0]["related"] = serde_json::Value::Array(vec![serde_json::Value::String(
        "ghp_deadbeef123".to_string(),
    )]);
    let (_root2, store2) = init_store("id-refs-2");
    let report = store2
        .import_json(&serde_json::to_string(&records).unwrap(), false, false)
        .unwrap();
    // KB-001 (forged related) is rejected; untouched KB-002 imports fine.
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("invalid reference"), "{report:?}");
}

fn verify_with(store: &Store, id: &str, evidence: &[&str]) -> kb_store::Record {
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
        .unwrap()
}

fn effectiveness_of(record: &kb_store::Record) -> (bool, Option<String>, bool) {
    let eff = record
        .effectiveness
        .as_ref()
        .unwrap_or_else(|| panic!("record '{}' has no effectiveness", record.id));
    (eff.effective, eff.reason.clone(), eff.legacy)
}

#[test]
fn r11_invalidated_evidence_deadens_verified_reads() {
    // KB-R11: a verified record whose evidence is later invalidated must
    // not be served as currently-valid Verified on get/list/search.
    let (_root, store) = init_store("r11-inv");
    store.add(new_record("KB-LIVE-EV"), false).unwrap();
    store.add(new_record("KB-DEAD-EV"), false).unwrap();
    store.add(new_record("KB-LIVE"), false).unwrap();
    store.add(new_record("KB-DOOMED"), false).unwrap();
    verify_with(&store, "KB-LIVE", &["KB-LIVE-EV"]);
    verify_with(&store, "KB-DOOMED", &["KB-DEAD-EV"]);
    store
        .invalidate("KB-DEAD-EV", Some("retracted".to_string()), None, false)
        .unwrap();

    // get() flags the dead-evidence reason; canonical status is untouched.
    let doomed = store.get("KB-DOOMED").unwrap();
    assert_eq!(doomed.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&doomed);
    assert!(!effective, "{doomed:?}");
    let reason = reason.expect("dead record needs a reason");
    assert!(reason.contains("KB-DEAD-EV"), "{reason}");
    assert!(reason.contains("invalidated"), "{reason}");
    let live = store.get("KB-LIVE").unwrap();
    assert!(effectiveness_of(&live).0, "{live:?}");

    // list() carries the same flags.
    let listed = store.list(&ListFilter::default()).unwrap();
    let flagged = listed.iter().find(|r| r.id == "KB-DOOMED").expect("listed");
    assert!(!effectiveness_of(flagged).0);

    // search() demotes the ineffective verified hit below live verified
    // hits and flags it; canonical status still reads Verified.
    let hits = store.search(&SearchQuery::default()).unwrap();
    let pos = |id: &str| hits.iter().position(|h| h.id == id).unwrap();
    assert!(
        pos("KB-LIVE") < pos("KB-DOOMED"),
        "live verified must outrank dead-evidence verified: {:?}",
        hits.iter().map(|h| &h.id).collect::<Vec<_>>()
    );
    let doomed_hit = hits.iter().find(|h| h.id == "KB-DOOMED").unwrap();
    assert_eq!(doomed_hit.status, Status::Verified);
    assert!(!doomed_hit.effective);
    let hit_reason = doomed_hit.effectiveness_reason.as_deref().unwrap();
    assert!(hit_reason.contains("KB-DEAD-EV"), "{hit_reason}");
    let live_hit = hits.iter().find(|h| h.id == "KB-LIVE").unwrap();
    assert!(live_hit.effective);
    assert!(live_hit.effectiveness_reason.is_none());
}

#[test]
fn r11_missing_evidence_deadens_verified_reads() {
    // KB-R11: evidence that vanishes (no canonical file) deadens readers.
    let (root, store) = init_store("r11-missing");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    verify_with(&store, "KB-MAIN", &["KB-EV"]);
    assert!(effectiveness_of(&store.get("KB-MAIN").unwrap()).0);
    // Bypass the API (verified records are frozen): remove the evidence
    // canonical file so the cited ID has no backing record. Pins stay
    // exact, so the reader reports the missing grounds (not pin skew).
    fs::remove_file(root.join(".kb/knowledge/KB-EV.md")).unwrap();
    let ghosted = store.get("KB-MAIN").unwrap();
    let (effective, reason, _) = effectiveness_of(&ghosted);
    assert!(!effective, "{ghosted:?}");
    assert!(reason.as_deref().unwrap().contains("KB-EV"), "{reason:?}");
    assert!(reason.unwrap().contains("missing"), "{ghosted:?}");
}

#[test]
fn r11_superseded_evidence_deadens_transitively() {
    // KB-R11: deadness propagates — TOP cites MID, MID cites BASE; once
    // BASE is superseded both MID and TOP read as ineffective.
    let (_root, store) = init_store("r11-transitive");
    store.add(new_record("KB-BASE"), false).unwrap();
    store.add(new_record("KB-MID"), false).unwrap();
    store.add(new_record("KB-TOP"), false).unwrap();
    store.add(new_record("KB-NEXT"), false).unwrap();
    verify_with(&store, "KB-MID", &["KB-BASE"]);
    verify_with(&store, "KB-TOP", &["KB-MID"]);
    assert!(effectiveness_of(&store.get("KB-TOP").unwrap()).0);
    store.supersede("KB-BASE", "KB-NEXT", None).unwrap();

    let mid = store.get("KB-MID").unwrap();
    let (effective, reason, _) = effectiveness_of(&mid);
    assert!(!effective, "{mid:?}");
    assert!(reason.unwrap().contains("KB-BASE"), "{mid:?}");
    let top = store.get("KB-TOP").unwrap();
    let (effective, reason, _) = effectiveness_of(&top);
    assert!(!effective, "{top:?}");
    let reason = reason.unwrap();
    assert!(reason.contains("KB-MID"), "{reason}");
}

#[test]
fn r11_evidence_cycle_cannot_hang_and_never_resolves_effective() {
    // KB-R11/R21: mutually-citing verifications terminate via the
    // visited-set guard instead of recursing forever, and a cycle never
    // resolves effective along the cyclic path — the cutoff is
    // conservative (unconfirmed). Note the pins: verifying KB-BB mutates
    // KB-BB, so KB-AA's earlier pin on KB-BB is genuinely stale (content
    // changed) until KB-AA is re-verified — and pin checks run on every
    // edge even when the cutoff stops deeper recursion.
    let (_root, store) = init_store("r11-cycle");
    store.add(new_record("KB-AA"), false).unwrap();
    store.add(new_record("KB-BB"), false).unwrap();
    verify_with(&store, "KB-AA", &["KB-BB"]);
    verify_with(&store, "KB-BB", &["KB-AA"]);
    // Both reads terminate (no hang) and both are ineffective: each side's
    // pin on the other predates the other's verification mutation.
    for id in ["KB-AA", "KB-BB"] {
        let record = store.get(id).unwrap();
        assert_eq!(record.status, Status::Verified);
        let (effective, reason, _) = effectiveness_of(&record);
        assert!(!effective, "{id}: {record:?}");
        assert!(
            reason.unwrap().contains("changed since verification"),
            "{id}: {record:?}"
        );
    }
    // Re-verifying KB-AA refreshes its pins, so the staleness is gone —
    // but the cycle itself still cannot resolve effective: the cutoff
    // reports the cyclic path as unconfirmed rather than servable.
    // Re-verify touches only `verification`/bookkeeping (excluded from
    // the content hash), so refreshing pins never cascades new staleness.
    verify_with(&store, "KB-AA", &["KB-BB"]);
    for id in ["KB-AA", "KB-BB"] {
        let record = store.get(id).unwrap();
        assert_eq!(record.status, Status::Verified);
        let (effective, reason, _) = effectiveness_of(&record);
        assert!(!effective, "{id}: {record:?}");
        let reason = reason.expect("dead record needs a reason");
        assert!(reason.contains("cycle"), "{id}: {reason}");
        assert!(reason.contains("unconfirmed"), "{id}: {reason}");
    }
    let hits = store.search(&SearchQuery::default()).unwrap();
    for hit in hits.iter().filter(|h| h.id == "KB-AA" || h.id == "KB-BB") {
        assert!(!hit.effective, "{hit:?}");
    }
}

#[test]
fn r12_verify_pins_evidence_identity_and_reverify_restores() {
    // KB-R12: verify pins (id, generation, content-hash); evidence content
    // change deadens readers; re-verify restores validity. The verified
    // body itself stays frozen throughout.
    let (_root, store) = init_store("r12-pins");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    let verified = verify_with(&store, "KB-MAIN", &["KB-EV"]);
    let pins = verified
        .verification
        .as_ref()
        .and_then(|v| v.evidence_pins.as_ref())
        .expect("verify must pin evidence");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].id, "KB-EV");
    assert_eq!(pins[0].generation, 0);
    assert_eq!(
        pins[0].content_hash,
        kb_store::content_hash(&store.get("KB-EV").unwrap())
    );
    assert!(!pins[0].content_hash.is_empty());
    let body_before = verified.body.clone();

    // Content hash is stable for identical content and sensitive to edits.
    let ev = store.get("KB-EV").unwrap();
    assert_eq!(kb_store::content_hash(&ev), pins[0].content_hash);
    store
        .update(
            "KB-EV",
            UpdateRequest {
                body: Some("Rewritten procedure with different steps.".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    assert_ne!(
        kb_store::content_hash(&store.get("KB-EV").unwrap()),
        pins[0].content_hash
    );

    // The verified record now reads as ineffective with a content-change
    // reason; its own body is untouched (frozen).
    let stale = store.get("KB-MAIN").unwrap();
    assert_eq!(stale.body, body_before);
    let (effective, reason, legacy) = effectiveness_of(&stale);
    assert!(!effective, "{stale:?}");
    assert!(!legacy, "pinned records are not legacy");
    let reason = reason.unwrap();
    assert!(reason.contains("KB-EV"), "{reason}");
    assert!(reason.contains("changed since verification"), "{reason}");

    // Re-verify refreshes the pins and restores validity.
    let generation_before = stale.generation;
    let restored = verify_with(&store, "KB-MAIN", &["KB-EV"]);
    assert_eq!(restored.status, Status::Verified);
    assert_eq!(restored.body, body_before);
    assert!(restored.generation > generation_before);
    let new_pins = restored
        .verification
        .as_ref()
        .and_then(|v| v.evidence_pins.as_ref())
        .expect("re-verify must refresh pins");
    assert_eq!(
        new_pins[0].content_hash,
        kb_store::content_hash(&store.get("KB-EV").unwrap())
    );
    let (effective, reason, _) = effectiveness_of(&store.get("KB-MAIN").unwrap());
    assert!(effective, "{reason:?}");
}

#[test]
fn r12_legacy_records_use_live_status_fallback() {
    // KB-R12: verifications written before pinning (evidence_pins absent)
    // keep working via the live-status fallback and report legacy: true.
    let (_root, store) = init_store("r12-legacy-src");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    verify_with(&store, "KB-MAIN", &["KB-EV"]);
    let mut payload: Vec<serde_json::Value> =
        serde_json::from_str(&store.export_json().unwrap()).unwrap();
    for entry in &mut payload {
        // Simulate a pre-pinning file: drop pins and read-time state.
        if let Some(verification) = entry.get_mut("verification") {
            verification
                .as_object_mut()
                .unwrap()
                .remove("evidence_pins");
        }
        entry.as_object_mut().unwrap().remove("effectiveness");
    }
    let (_root2, store2) = init_store("r12-legacy");
    let report = store2
        .import_json(&serde_json::to_string(&payload).unwrap(), false, true)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");

    let main = store2.get("KB-MAIN").unwrap();
    assert!(main.verification.as_ref().unwrap().evidence_pins.is_none());
    let (effective, reason, legacy) = effectiveness_of(&main);
    assert!(effective, "{reason:?}");
    assert!(legacy, "pin-less verification must report legacy");

    // The fallback still deadens on revocation.
    store2
        .invalidate("KB-EV", Some("retracted".to_string()), None, false)
        .unwrap();
    let (effective, reason, legacy) = effectiveness_of(&store2.get("KB-MAIN").unwrap());
    assert!(!effective);
    assert!(reason.unwrap().contains("KB-EV"));
    assert!(legacy);
}

#[test]
fn disputed_evidence_is_refused_for_new_verify_promotions() {
    // Disputed-as-evidence: disputed grounds cannot promote, while
    // unverified grounds stay allowed (no verified-only circularity).
    let (_root, store) = init_store("disputed-verify");
    store.add(new_record("KB-EV-OK"), false).unwrap();
    store.add(new_record("KB-EV-DISP"), false).unwrap();
    store.add(new_record("KB-TARGET"), false).unwrap();
    store
        .dispute(
            "KB-EV-DISP",
            Some("under investigation".to_string()),
            None,
            false,
        )
        .unwrap();

    let err = store
        .verify(
            "KB-TARGET",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-EV-DISP".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::DisputedEvidence(_)),
        "{err:?}"
    );

    // Unverified evidence still promotes.
    let verified = verify_with(&store, "KB-TARGET", &["KB-EV-OK"]);
    assert_eq!(verified.status, Status::Verified);

    // Re-verify onto newly-disputed evidence is refused as well: fresh pins
    // must never ground on disputed records.
    store
        .dispute("KB-EV-OK", Some("second look".to_string()), None, false)
        .unwrap();
    let err = store
        .verify(
            "KB-TARGET",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-EV-OK".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::DisputedEvidence(_)),
        "{err:?}"
    );
}

#[test]
fn disputed_evidence_flagged_by_validate_and_dead_for_reads() {
    // KB-R19 unification: validate reports verified records grounded on
    // disputed evidence (re-verify after the dispute resolves), and reads
    // now deaden too — disputed grounds are unconfirmed, so they yield
    // ineffective (canonical status stays Verified; no mutation).
    let (root, store) = init_store("disputed-validate");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    verify_with(&store, "KB-MAIN", &["KB-EV"]);
    assert!(store.validate().unwrap().is_ok());
    store
        .dispute("KB-EV", Some("conflicting manual".to_string()), None, false)
        .unwrap();

    let report = store.validate().unwrap();
    let main = store.get("KB-MAIN").unwrap();
    assert_eq!(main.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&main);
    let warned = report
        .warnings
        .iter()
        .any(|w| w.contains("KB-MAIN") && w.contains("KB-EV"));
    // Mirror invariant: warned iff ineffective.
    assert_eq!(effective, !warned, "{report:?} {main:?}");
    if warned {
        assert!(
            report.warnings.iter().any(|w| w.contains("KB-MAIN")
                && w.contains("disputed")
                && w.contains("not served as valid")
                && w.contains("re-verify")),
            "{report:?}"
        );
        assert!(!effective, "{reason:?}");
    } else {
        assert!(effective, "{reason:?}");
    }
    // Either way the record is never reported as corrupt.
    assert!(
        report.errors.iter().all(|e| !e.contains("KB-MAIN")),
        "{report:?}"
    );

    // Reads deaden the record: ineffective with a disputed reason, while
    // the canonical status stays Verified and no read-time state persists.
    let main = store.get("KB-MAIN").unwrap();
    assert_eq!(main.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&main);
    assert!(!effective, "{main:?}");
    let reason = reason.expect("dead record needs a reason");
    assert!(reason.contains("KB-EV"), "{reason}");
    assert!(reason.contains("disputed"), "{reason}");
    let content = fs::read_to_string(root.join(".kb/knowledge/KB-MAIN.md")).unwrap();
    assert!(
        !content.contains("effectiveness"),
        "reads must not persist state"
    );
}
// ---------- KB-R13: trust-verified evidence acceptance ----------

fn record_json(store: &Store, id: &str) -> serde_json::Value {
    serde_json::to_value(store.get(id).unwrap()).unwrap()
}

fn verified_json_like(
    template: &serde_json::Value,
    id: &str,
    evidence: &[&str],
) -> serde_json::Value {
    let mut record = template.clone();
    record["id"] = serde_json::Value::String(id.to_string());
    record["evidence"] = serde_json::Value::Array(
        evidence
            .iter()
            .map(|e| serde_json::Value::String(e.to_string()))
            .collect(),
    );
    record
}

#[test]
fn trust_verified_import_rejects_self_missing_and_revoked_evidence() {
    // KB-R13: `--trust-verified` enforces verify-equivalent mechanical
    // conditions per record: no self-reference, every evidence ID exists,
    // and no invalidated / superseded / disputed evidence.
    let (_root, store) = init_store("trust-evidence");
    store.add(new_record("KB-OK"), false).unwrap();
    store.add(new_record("KB-INV"), false).unwrap();
    store.add(new_record("KB-SUP"), false).unwrap();
    store.add(new_record("KB-NEXT"), false).unwrap();
    store.add(new_record("KB-DIS"), false).unwrap();
    store
        .invalidate("KB-INV", Some("retracted".to_string()), None, false)
        .unwrap();
    store.supersede("KB-SUP", "KB-NEXT", None).unwrap();
    store
        .dispute("KB-DIS", Some("contested".to_string()), None, false)
        .unwrap();
    store.add(new_record("KB-TPL"), false).unwrap();
    store
        .verify(
            "KB-TPL",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-OK".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    let template = record_json(&store, "KB-TPL");

    let payload = serde_json::to_value(vec![
        verified_json_like(&template, "V-SELF", &["V-SELF"]),
        verified_json_like(&template, "V-MISS", &["KB-GHOST"]),
        verified_json_like(&template, "V-INV", &["KB-INV"]),
        verified_json_like(&template, "V-SUP", &["KB-SUP"]),
        verified_json_like(&template, "V-DIS", &["KB-DIS"]),
        verified_json_like(&template, "V-GOOD", &["KB-OK"]),
    ])
    .unwrap();
    let report = store
        .import_json(&serde_json::to_string(&payload).unwrap(), false, true)
        .unwrap();
    // Only the record resting on live evidence survives; every other
    // failure is a per-record error, never a silent overwrite.
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(report.errors.len(), 5, "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("V-SELF") && (e.contains("itself") || e.contains("self"))),
        "{report:?}"
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("V-MISS") && e.contains("does not exist")),
        "{report:?}"
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("V-INV") && e.contains("revoked")),
        "{report:?}"
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("V-SUP") && e.contains("revoked")),
        "{report:?}"
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("V-DIS") && e.contains("disputed")),
        "{report:?}"
    );
    let good = store.get("V-GOOD").unwrap();
    assert_eq!(good.status, Status::Verified);
    assert_eq!(good.generation, 0);
    assert!(store.get("V-SELF").is_err());
}

#[test]
fn trust_verified_import_is_order_independent() {
    // KB-R13: evidence resolution covers in-payload peers, so the verifier
    // may be listed before its evidence; pre-existing store records count too.
    let (_root, src) = init_store("trust-order-src");
    src.add(new_record("KB-E"), false).unwrap();
    src.add(new_record("KB-V"), false).unwrap();
    src.verify(
        "KB-V",
        VerifyRequest {
            method: "lab-notebook".to_string(),
            evidence: vec!["KB-E".to_string()],
            verifier: None,
            note: None,
            if_generation: None,
            allow_secrets: false,
        },
    )
    .unwrap();
    let mut records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    records.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
    assert_eq!(records[0]["id"], "KB-V");

    // Verifier-first payload order still imports with `verified` preserved.
    let (_root2, store2) = init_store("trust-order");
    let report = store2
        .import_json(&serde_json::to_string(&records).unwrap(), false, true)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 2);
    assert_eq!(store2.get("KB-V").unwrap().status, Status::Verified);
    assert!(store2.validate().unwrap().is_ok());

    // Evidence already living in the store resolves the same way.
    let (_root3, store3) = init_store("trust-order-store");
    store3.add(new_record("KB-E"), false).unwrap();
    let only_verifier = serde_json::to_string(&vec![records[0].clone()]).unwrap();
    let report = store3.import_json(&only_verifier, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(store3.get("KB-V").unwrap().status, Status::Verified);
}

#[test]
fn trust_verified_import_cascades_dependents_of_failed_records() {
    // KB-R13: partial failure must not leave dependents dangling. The
    // payload is deliberately scrambled; dependents of failed records are
    // themselves errors regardless of position.
    let (_root, src) = init_store("trust-cascade-src");
    src.add(new_record("KB-TPL"), false).unwrap();
    src.add(new_record("KB-E"), false).unwrap();
    src.verify(
        "KB-TPL",
        VerifyRequest {
            method: "lab-notebook".to_string(),
            evidence: vec!["KB-E".to_string()],
            verifier: None,
            note: None,
            if_generation: None,
            allow_secrets: false,
        },
    )
    .unwrap();
    let template = record_json(&src, "KB-TPL");
    let mut bad = verified_json_like(&template, "KB-BAD", &["KB-E"]);
    bad.as_object_mut().unwrap().remove("method");
    bad["evidence"] = serde_json::Value::Array(vec![]);
    let mid = verified_json_like(&template, "KB-MID", &["KB-BAD"]);
    let mut leaf = verified_json_like(&template, "KB-LEAF", &["KB-MID"]);
    leaf["status"] = serde_json::Value::String("unverified".to_string());
    let mut good = verified_json_like(&template, "KB-GOOD", &[]);
    good["status"] = serde_json::Value::String("unverified".to_string());
    good["evidence"] = serde_json::Value::Array(vec![]);
    // Scrambled: dependent first, broken root in the middle.
    let payload = serde_json::to_value(vec![leaf, mid, bad, good]).unwrap();

    let (_root2, store2) = init_store("trust-cascade");
    let report = store2
        .import_json(&serde_json::to_string(&payload).unwrap(), false, true)
        .unwrap();
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(report.errors.len(), 3, "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("KB-BAD")),
        "{report:?}"
    );
    assert!(
        report.errors.iter().any(|e| e.contains("KB-MID")),
        "{report:?}"
    );
    assert!(
        report.errors.iter().any(|e| e.contains("KB-LEAF")
            && (e.contains("failed to import") || e.contains("does not exist"))),
        "{report:?}"
    );
    assert!(store2.get("KB-GOOD").is_ok());
    assert!(store2.get("KB-MID").is_err());
    // No dangling references survived the partial failure.
    assert!(store2.validate().unwrap().is_ok(), "{report:?}");

    // The same payload without trust keeps the legacy behavior: demotion,
    // no cascade, and the broken root alone is refused.
    let (_root3, store3) = init_store("trust-cascade-untrusted");
    let report = store3
        .import_json(&serde_json::to_string(&payload).unwrap(), false, false)
        .unwrap();
    assert_eq!(report.imported, 3, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("KB-BAD"), "{report:?}");
    assert_eq!(store3.get("KB-MID").unwrap().status, Status::Unverified);
}

#[test]
fn normal_import_stays_order_free_and_demotes() {
    // KB-R13: the two-pass restructure must not harden the normal path.
    // A verifier listed before its evidence still imports (demoted).
    let (_root, src) = init_store("normal-order-src");
    src.add(new_record("KB-E"), false).unwrap();
    src.add(new_record("KB-V"), false).unwrap();
    src.verify(
        "KB-V",
        VerifyRequest {
            method: "lab-notebook".to_string(),
            evidence: vec!["KB-E".to_string()],
            verifier: None,
            note: None,
            if_generation: None,
            allow_secrets: false,
        },
    )
    .unwrap();
    let mut records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    records.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
    assert_eq!(records[0]["id"], "KB-V");

    let (_root2, store2) = init_store("normal-order");
    let report = store2
        .import_json(&serde_json::to_string(&records).unwrap(), false, false)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");
    let demoted = store2.get("KB-V").unwrap();
    assert_eq!(demoted.status, Status::Unverified);
    assert_eq!(demoted.evidence, vec!["KB-E".to_string()]);
    assert!(store2.validate().unwrap().is_ok());
}

#[test]
fn import_rejects_within_payload_duplicates_without_overwrite() {
    // KB-R13: a duplicate ID inside one payload is a per-record error, never
    // a silent overwrite; the first occurrence wins.
    let (_root, src) = init_store("dup-payload-src");
    src.add(new_record("KB-DUP"), false).unwrap();
    src.add(new_record("KB-OTHER"), false).unwrap();
    let records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    let mut twin = records[0].clone();
    twin["title"] = serde_json::Value::String("Forged twin title".to_string());
    let payload = serde_json::to_value(vec![records[0].clone(), twin, records[1].clone()]).unwrap();

    let (_root2, store2) = init_store("dup-payload");
    let report = store2
        .import_json(&serde_json::to_string(&payload).unwrap(), false, false)
        .unwrap();
    assert_eq!(report.imported, 2, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(
        report.errors[0].contains("KB-DUP") && report.errors[0].contains("duplicate"),
        "{report:?}"
    );
    // The first occurrence won; the twin did not overwrite it.
    assert_eq!(store2.get("KB-DUP").unwrap().title, "Title KB-DUP");

    // Retrying the same payload hits the duplicate-ID guard (no overwrite,
    // no double-import).
    let retry = store2
        .import_json(&serde_json::to_string(&payload).unwrap(), false, false)
        .unwrap();
    assert_eq!(retry.imported, 0, "{retry:?}");
    assert_eq!(retry.errors.len(), 3, "{retry:?}");
    assert!(
        retry.errors.iter().all(|e| e.contains("duplicate")),
        "{retry:?}"
    );
    assert_eq!(store2.get("KB-DUP").unwrap().generation, 0);
}

// ---------- KB-R14: import index-sync recovery ----------

#[test]
fn import_index_sync_is_recoverable_without_reimport() {
    // KB-R14: when the canonical write succeeded but the index sync failed
    // during import, the record counts as saved (`imported`) and surfaces a
    // distinct recoverable entry pointing at `reindex` (never re-import).
    let (_root, src) = init_store("import-sync-src");
    src.add(new_record("KB-001"), false).unwrap();
    src.add(new_record("KB-002"), false).unwrap();
    let payload = src.export_json().unwrap();

    let (root2, store2) = init_store("import-sync-dst");
    // Fault injection: block the snapshot path with a directory so the
    // atomic index rewrite fails while canonical writes still succeed.
    fs::remove_file(root2.join(".kb/index.json")).unwrap();
    fs::create_dir(root2.join(".kb/index.json")).unwrap();
    let report = store2.import_json(&payload, false, false).unwrap();
    assert!(!report.is_ok(), "{report:?}");
    // Saved, not lost: both records count as imported with no hard errors.
    assert_eq!(report.imported, 2, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.index_errors.len(), 2, "{report:?}");
    for entry in &report.index_errors {
        assert!(entry.contains("reindex"), "{entry}");
        assert!(entry.contains("do not re-import"), "{entry}");
    }
    assert!(
        report.index_errors.iter().any(|e| e.contains("KB-001")),
        "{report:?}"
    );
    assert!(
        report.index_errors.iter().any(|e| e.contains("KB-002")),
        "{report:?}"
    );
    // The canonical records persisted despite the index failure.
    assert_eq!(store2.get("KB-001").unwrap().generation, 0);
    assert_eq!(store2.get("KB-002").unwrap().generation, 0);

    // Retry does not double-import: the duplicate-ID guard holds (no silent
    // overwrite, no second index-sync entry for the same records).
    let retry = store2.import_json(&payload, false, false).unwrap();
    assert_eq!(retry.imported, 0, "{retry:?}");
    assert_eq!(retry.errors.len(), 2, "{retry:?}");
    assert!(
        retry.errors.iter().all(|e| e.contains("duplicate")),
        "{retry:?}"
    );
    assert!(retry.index_errors.is_empty(), "{retry:?}");
    assert_eq!(store2.get("KB-001").unwrap().generation, 0);

    // Recovery: unblock the snapshot path and reindex rebuilds it.
    fs::remove_dir(root2.join(".kb/index.json")).unwrap();
    assert_eq!(store2.reindex().unwrap().len(), 2);
    assert!(store2.validate().unwrap().is_ok());
}

#[test]
fn r16_invalid_id_errors_never_echo_free_text() {
    // KB-R16: every `InvalidId` rejection names the field and the validated
    // record id only; the offending value (which may carry secret-like
    // text) must appear nowhere in the `Display` string.
    const SECRET_EVIDENCE: &str = "ghp_r16_evidence_secret_001";
    const SECRET_RELATED: &str = "AKIA r16 related secret 002";
    const SECRET_TARGET: &str = "ghp_r16_supersede_secret_003";
    const SECRET_LOOKUP: &str = "ghp_r16_lookup_secret_004";
    let (_root, store) = init_store("r16-noecho");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-002"), false).unwrap();

    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                evidence: Some(vec![SECRET_EVIDENCE.to_string()]),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.contains("KB-001"), "{message}");
    assert!(message.contains("evidence"), "{message}");
    assert!(!message.contains(SECRET_EVIDENCE), "{message}");

    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                related: Some(vec![SECRET_RELATED.to_string()]),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.contains("KB-001"), "{message}");
    assert!(message.contains("related"), "{message}");
    assert!(!message.contains(SECRET_RELATED), "{message}");

    // Nothing was persisted through the refused updates.
    let record = store.get("KB-001").unwrap();
    assert!(record.evidence.is_empty(), "{record:?}");
    assert!(record.related.is_empty(), "{record:?}");

    let err = store.supersede("KB-002", SECRET_TARGET, None).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    assert!(!err.to_string().contains(SECRET_TARGET), "{err}");

    // Lookup paths (`record_path` / `add`) echo nothing either.
    let err = store.get(SECRET_LOOKUP).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    assert!(!err.to_string().contains(SECRET_LOOKUP), "{err}");
    let mut input = new_record(SECRET_LOOKUP);
    input.id = SECRET_LOOKUP.to_string();
    let err = store.add(input, false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    assert!(!err.to_string().contains(SECRET_LOOKUP), "{err}");
}

#[test]
fn r16_import_reference_errors_never_echo_free_text() {
    // KB-R16: the `<import>` reference check names the field and the
    // validated record id only; the smuggled value must appear nowhere.
    const SECRET_REF: &str = "ghp_r16_import_secret_005";
    let (_root, store) = init_store("r16-import-noecho");
    store.add(new_record("KB-002"), false).unwrap();
    let exported = store.export_json().unwrap();
    let mut records: Vec<serde_json::Value> = serde_json::from_str(&exported).unwrap();
    records[0]["related"] =
        serde_json::Value::Array(vec![serde_json::Value::String(SECRET_REF.to_string())]);
    let (_root2, store2) = init_store("r16-import-noecho-2");
    let report = store2
        .import_json(&serde_json::to_string(&records).unwrap(), false, false)
        .unwrap();
    assert_eq!(report.imported, 0, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("invalid reference"), "{report:?}");
    assert!(report.errors[0].contains("KB-002"), "{report:?}");
    assert!(!report.errors[0].contains(SECRET_REF), "{report:?}");
}

#[test]
fn r17_revoking_verified_record_requires_reason() {
    // KB-R17: disputing/invalidating a `verified` record without a
    // non-empty reason is refused; `unverified`/`disputed` records stay
    // optional.
    let (_root, store) = init_store("r17-reason");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-PLAIN"), false).unwrap();
    verify_with(&store, "KB-001", &["KB-EV"]);

    for note in [None, Some(String::new()), Some("   ".to_string())] {
        let err = store.dispute("KB-001", note, None, false).unwrap_err();
        assert!(
            matches!(err, kb_store::StoreError::MissingReason(_)),
            "{err:?}"
        );
        assert!(err.to_string().contains("KB-001"), "{err}");
    }
    for reason in [None, Some(String::new()), Some("   ".to_string())] {
        let err = store.invalidate("KB-001", reason, None, false).unwrap_err();
        assert!(
            matches!(err, kb_store::StoreError::MissingReason(_)),
            "{err:?}"
        );
        assert!(err.to_string().contains("KB-001"), "{err}");
    }
    // Refused revocations change nothing.
    assert_eq!(store.get("KB-001").unwrap().status, Status::Verified);

    // Unverified records: reason stays optional on both paths.
    let disputed = store.dispute("KB-PLAIN", None, None, false).unwrap();
    assert_eq!(disputed.status, Status::Disputed);
    let invalid = store.invalidate("KB-PLAIN", None, None, false).unwrap();
    assert_eq!(invalid.status, Status::Invalidated);

    // A disputed (previously verified) record invalidates without a reason:
    // the mandate covers records that are currently `verified`.
    store.add(new_record("KB-002"), false).unwrap();
    verify_with(&store, "KB-002", &["KB-EV"]);
    store
        .dispute("KB-002", Some("needs review".to_string()), None, false)
        .unwrap();
    let invalid = store.invalidate("KB-002", None, None, false).unwrap();
    assert_eq!(invalid.status, Status::Invalidated);
}

#[test]
fn r17_revoke_paths_preserve_provenance_and_freeze_body() {
    // KB-R17: dispute/invalidate preserve method/verifier/verified_at and
    // set only the note; the body stays frozen; return to `verified` goes
    // through `verify` only.
    let (_root, store) = init_store("r17-provenance");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-EV"), false).unwrap();
    let verified = verify_with(&store, "KB-001", &["KB-EV"]);
    let provenance = verified
        .verification
        .clone()
        .expect("verify sets provenance");
    assert!(provenance.verified_at.is_some(), "{verified:?}");
    assert_eq!(verified.body, "Body of KB-001 about secure boot order.");

    let disputed = store
        .dispute(
            "KB-001",
            Some("conflicting errata".to_string()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(disputed.status, Status::Disputed);
    // Not silently back to verified, body untouched, provenance kept.
    assert_ne!(disputed.status, Status::Verified);
    assert_eq!(disputed.body, verified.body, "{disputed:?}");
    assert_eq!(disputed.title, verified.title, "{disputed:?}");
    let provenance = disputed.verification.expect("provenance is kept");
    assert_eq!(provenance.method, "lab-notebook");
    assert_eq!(
        provenance.verified_at,
        verified.verification.as_ref().unwrap().verified_at
    );
    assert_eq!(provenance.note.as_deref(), Some("conflicting errata"));

    // Re-promotion to `verified` goes through `verify` with fresh grounds
    // (no silent return: only the verify path restores it).
    let reverified = verify_with(&store, "KB-001", &["KB-EV"]);
    assert_eq!(reverified.status, Status::Verified);
    assert_eq!(reverified.body, verified.body, "{reverified:?}");

    let invalid = store
        .invalidate("KB-001", Some("errata confirmed".to_string()), None, false)
        .unwrap();
    assert_eq!(invalid.status, Status::Invalidated);
    assert_eq!(invalid.body, verified.body, "{invalid:?}");
    let provenance = invalid.verification.expect("provenance is kept");
    assert_eq!(provenance.method, "lab-notebook");
    assert_eq!(
        provenance.verified_at,
        verified.verification.as_ref().unwrap().verified_at
    );
    assert_eq!(provenance.note.as_deref(), Some("errata confirmed"));

    // Content stays frozen on the revoked record.
    let err = store
        .update(
            "KB-001",
            UpdateRequest {
                body: Some("edited after revoke".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::ReadOnlyStatus(_, _)),
        "{err:?}"
    );

    // `invalidated` is terminal: even `verify` cannot silently revive it.
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::InvalidTransition { .. }),
        "{err:?}"
    );
    assert_eq!(store.get("KB-001").unwrap().status, Status::Invalidated);
}

#[test]
fn verify_evidence_shape_errors_never_echo() {
    // D-1: invalid-shaped evidence IDs are refused as InvalidId without
    // echoing the rejected value (which may carry secret-like content).
    let (_root, store) = init_store("verify-noecho");
    store.add(new_record("KB-001"), false).unwrap();
    let err = store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["ghp_deadbeef123".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, kb_store::StoreError::InvalidId(_)), "{err:?}");
    assert!(!format!("{err}").contains("ghp_deadbeef123"), "{err:?}");
}

#[test]
fn import_invalid_id_errors_never_echo() {
    // D-2: the import error wrapper must not echo a raw foreign id.
    let (_root, store) = init_store("import-noecho");
    store.add(new_record("KB-SEED"), false).unwrap();
    let exported = store.export_json().unwrap();
    let mut records: Vec<serde_json::Value> = serde_json::from_str(&exported).unwrap();
    records[0]["id"] = serde_json::Value::String("ghp_deadbeef123".to_string());
    let (_root2, store2) = init_store("import-noecho-2");
    let payload = serde_json::to_string(&records).unwrap();
    let report = store2.import_json(&payload, false, false).unwrap();
    assert_eq!(report.imported, 0, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("<invalid id>"), "{report:?}");
    assert!(!report.errors[0].contains("ghp_deadbeef123"), "{report:?}");
}

#[test]
fn r19_disputed_evidence_deadens_verified_reads() {
    // KB-R19: disputed grounds yield ineffective on get/list/search with
    // no canonical mutation, while unverified grounds stay usable.
    let (_root, store) = init_store("r19-disputed-reads");
    store.add(new_record("KB-EV-DISP"), false).unwrap();
    store.add(new_record("KB-EV-OK"), false).unwrap();
    store.add(new_record("KB-DOOMED"), false).unwrap();
    store.add(new_record("KB-LIVE"), false).unwrap();
    verify_with(&store, "KB-DOOMED", &["KB-EV-DISP"]);
    verify_with(&store, "KB-LIVE", &["KB-EV-OK"]);
    assert!(effectiveness_of(&store.get("KB-DOOMED").unwrap()).0);
    store
        .dispute(
            "KB-EV-DISP",
            Some("under investigation".to_string()),
            None,
            false,
        )
        .unwrap();

    // get() deadens with a disputed reason; canonical status untouched.
    let doomed = store.get("KB-DOOMED").unwrap();
    assert_eq!(doomed.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&doomed);
    assert!(!effective, "{doomed:?}");
    let reason = reason.expect("dead record needs a reason");
    assert!(reason.contains("KB-EV-DISP"), "{reason}");
    assert!(reason.contains("disputed"), "{reason}");
    // Unverified grounds stay usable.
    assert!(effectiveness_of(&store.get("KB-LIVE").unwrap()).0);

    // list() carries the same flags.
    let listed = store.list(&ListFilter::default()).unwrap();
    assert!(!effectiveness_of(listed.iter().find(|r| r.id == "KB-DOOMED").unwrap()).0);
    assert!(effectiveness_of(listed.iter().find(|r| r.id == "KB-LIVE").unwrap()).0);

    // search() demotes the ineffective verified hit below live verified.
    let hits = store.search(&SearchQuery::default()).unwrap();
    let pos = |id: &str| hits.iter().position(|h| h.id == id).unwrap();
    assert!(pos("KB-LIVE") < pos("KB-DOOMED"), "{hits:?}");
    let hit = hits.iter().find(|h| h.id == "KB-DOOMED").unwrap();
    assert_eq!(hit.status, Status::Verified);
    assert!(!hit.effective);
    assert!(hit
        .effectiveness_reason
        .as_deref()
        .unwrap()
        .contains("disputed"));
}

#[test]
fn r20_deep_chain_cutoff_is_ineffective_with_explicit_reason() {
    // KB-R20: a chain past the depth-32 cutoff resolves ineffective with
    // an explicit reason and no status change; short chains are unaffected.
    let (_root, store) = init_store("r20-depth");
    store.add(new_record("KB-BASE"), false).unwrap();
    // Short chain first: BASE <- S1 <- S2 <- TOP-SHORT stays effective.
    for id in ["KB-S1", "KB-S2", "KB-TOP-SHORT"] {
        store.add(new_record(id), false).unwrap();
    }
    verify_with(&store, "KB-S1", &["KB-BASE"]);
    verify_with(&store, "KB-S2", &["KB-S1"]);
    verify_with(&store, "KB-TOP-SHORT", &["KB-S2"]);
    assert!(effectiveness_of(&store.get("KB-TOP-SHORT").unwrap()).0);

    // Long chain: verify bottom-up so every pin captures final content
    // (verify only touches method/evidence/verification bookkeeping of
    // the record itself, never the content of its evidence).
    const LINKS: usize = 36;
    for i in 0..LINKS {
        store
            .add(new_record(&format!("KB-D{i:02}")), false)
            .unwrap();
    }
    let mut below = "KB-BASE".to_string();
    for i in (0..LINKS).rev() {
        let id = format!("KB-D{i:02}");
        verify_with(&store, &id, &[below.as_str()]);
        below = id;
    }
    store.add(new_record("KB-TOP-DEEP"), false).unwrap();
    verify_with(&store, "KB-TOP-DEEP", &[below.as_str()]);

    let deep = store.get("KB-TOP-DEEP").unwrap();
    assert_eq!(deep.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&deep);
    assert!(!effective, "{deep:?}");
    let reason = reason.expect("dead record needs a reason");
    assert!(
        reason.contains("depth limit, unverified beyond"),
        "{reason}"
    );
    // Canonical status is untouched by the cutoff.
    assert_eq!(store.get("KB-TOP-DEEP").unwrap().status, Status::Verified);
}

#[test]
fn r22_pin_set_completeness_enforced_on_reads() {
    // KB-R22: Some(pins) with a missing pin deadens readers; an intact
    // pin set survives a trust-verified import with generation skew
    // (hash is identity) and stays effective.
    let (_root, store) = init_store("r22-pins-src");
    store.add(new_record("KB-E1"), false).unwrap();
    store.add(new_record("KB-E2"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    verify_with(&store, "KB-MAIN", &["KB-E1", "KB-E2"]);
    // Same-content update bumps generation without changing the hash, so
    // the stored generation skews from the pin while identity holds.
    let body = store.get("KB-E1").unwrap().body.clone();
    store
        .update(
            "KB-E1",
            UpdateRequest {
                body: Some(body),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    assert!(effectiveness_of(&store.get("KB-MAIN").unwrap()).0);

    let payload: Vec<serde_json::Value> =
        serde_json::from_str(&store.export_json().unwrap()).unwrap();
    // Intact payload: trust-verified import stays effective despite the
    // import resetting generations (hash is identity).
    let (_root2, store2) = init_store("r22-pins-intact");
    let report = store2
        .import_json(&serde_json::to_string(&payload).unwrap(), false, true)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(effectiveness_of(&store2.get("KB-MAIN").unwrap()).0);

    // Drop KB-E2's pin: the reader must refuse with a pin-set reason.
    let mut tampered = payload.clone();
    for entry in &mut tampered {
        if entry["id"] == serde_json::Value::String("KB-MAIN".to_string()) {
            let pins = entry["verification"]["evidence_pins"]
                .as_array_mut()
                .unwrap();
            assert_eq!(pins.len(), 2);
            pins.retain(|pin| pin["id"] != serde_json::Value::String("KB-E2".to_string()));
        }
    }
    let (_root3, store3) = init_store("r22-pins-tampered");
    let report = store3
        .import_json(&serde_json::to_string(&tampered).unwrap(), false, true)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");
    let main = store3.get("KB-MAIN").unwrap();
    assert_eq!(main.status, Status::Verified);
    let (effective, reason, legacy) = effectiveness_of(&main);
    assert!(!effective, "{main:?}");
    assert!(!legacy, "tampered record still carries pins");
    let reason = reason.expect("dead record needs a reason");
    assert!(reason.contains("KB-E2"), "{reason}");
    assert!(reason.contains("no verification pin"), "{reason}");
}

#[test]
fn verified_without_evidence_is_ineffective() {
    // A-FOLLOW_UP: a `verified` record with empty evidence (reachable only
    // via out-of-band canonical edit) must not read as effective, even
    // though `verify` refuses to create one.
    let (root, store) = init_store("no-evidence");
    store.add(new_record("KB-001"), false).unwrap();
    store.add(new_record("KB-EV"), false).unwrap();
    store
        .verify(
            "KB-001",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    let path = root.join(".kb/knowledge/KB-001.md");
    let content = fs::read_to_string(&path).unwrap();
    assert!(content.contains("- KB-EV"), "{content}");
    fs::write(&path, content.replace("evidence:\n- KB-EV", "evidence: []")).unwrap();
    let main = store.get("KB-001").unwrap();
    assert_eq!(main.status, Status::Verified);
    let eff = main
        .effectiveness
        .clone()
        .expect("reads attach effectiveness");
    assert!(!eff.effective, "{eff:?}");
    assert!(eff.reason.unwrap().contains("no evidence"), "{main:?}");
}
