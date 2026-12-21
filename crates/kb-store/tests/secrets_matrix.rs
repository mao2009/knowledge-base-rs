//! Lane C (KB-R04) matrix: every persisted free-text field x every write op.
//!
//! The unified [`kb_store::secrets::record_contains_secret`] helper must
//! refuse secret-like content in `title`, `body`, `project`, `tags`,
//! `sources`, `issues`, `prs`, `commits`, `method`,
//! `verification.verifier` and `verification.note` on ALL of
//! `add` / `update` / `verify` / `dispute` / `invalidate` / `import`.
//! `related` / `evidence` / `supersedes` / `superseded_by` are validated
//! record IDs, not free text, and are intentionally not scanned.
//!
//! Every rejection must name only the record ID and never echo the secret
//! content itself.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{
    Kind, NewRecord, Record, Status, Store, UpdateRequest, Verification, VerifyRequest,
    CURRENT_SCHEMA_VERSION,
};

/// Marker that trips the `ghp_` case-sensitive detector.
const SECRET: &str = "ghp_matrix_secret_001";

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "kb-secret-matrix-{name}-{n}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn init_store(name: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    (root, store)
}

fn clean_input(id: &str) -> NewRecord {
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

fn clean_record(id: &str) -> Record {
    Record {
        id: id.to_string(),
        kind: Kind::Fact,
        title: format!("Title {id}"),
        status: Status::Unverified,
        project: "bios".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:00:00Z".to_string(),
        schema_version: CURRENT_SCHEMA_VERSION,
        generation: 0,
        tags: vec!["boot".to_string()],
        sources: vec![format!("src-{id}")],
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
        body: format!("Body of {id} about secure boot order."),
        effectiveness: None,
    }
}

/// Inject `SECRET` into one named field of a [`NewRecord`] for `add`.
fn inject_add(input: &mut NewRecord, field: &str) {
    match field {
        "title" => input.title = format!("tainted {SECRET}"),
        "body" => input.body = format!("tainted {SECRET}"),
        "project" => input.project = format!("tainted {SECRET}"),
        "tags" => input.tags = vec![format!("tainted {SECRET}")],
        "sources" => input.sources = vec![format!("tainted {SECRET}")],
        "issues" => input.issues = vec![format!("ISSUE {SECRET}")],
        "prs" => input.prs = vec![format!("PR {SECRET}")],
        "commits" => input.commits = vec![format!("commit {SECRET}")],
        other => panic!("unknown add field {other}"),
    }
}

/// Build an [`UpdateRequest`] carrying `SECRET` in one named field.
fn update_with(field: &str) -> UpdateRequest {
    let secret = format!("tainted {SECRET}");
    let list = Some(vec![secret.clone()]);
    match field {
        "title" => UpdateRequest {
            title: Some(secret),
            ..Default::default()
        },
        "body" => UpdateRequest {
            body: Some(secret),
            ..Default::default()
        },
        "project" => UpdateRequest {
            project: Some(secret),
            ..Default::default()
        },
        "tags" => UpdateRequest {
            tags: list,
            ..Default::default()
        },
        "sources" => UpdateRequest {
            sources: list,
            ..Default::default()
        },
        "issues" => UpdateRequest {
            issues: list,
            ..Default::default()
        },
        "prs" => UpdateRequest {
            prs: list,
            ..Default::default()
        },
        "commits" => UpdateRequest {
            commits: list,
            ..Default::default()
        },
        "method" => UpdateRequest {
            method: Some(secret),
            ..Default::default()
        },
        other => panic!("unknown update field {other}"),
    }
}

/// Inject `SECRET` into one named field of a [`Record`] for `import`.
fn inject_record(record: &mut Record, field: &str) {
    let secret = format!("tainted {SECRET}");
    match field {
        "title" => record.title = secret,
        "body" => record.body = secret,
        "project" => record.project = secret,
        "tags" => record.tags = vec![secret],
        "sources" => record.sources = vec![secret],
        "issues" => record.issues = vec![secret],
        "prs" => record.prs = vec![secret],
        "commits" => record.commits = vec![secret],
        "method" => record.method = Some(secret.clone()),
        "verifier" => {
            record.verification = Some(Verification {
                method: "external-review".to_string(),
                verifier: Some(secret),
                verified_at: None,
                note: None,
                evidence_pins: None,
            });
        }
        "note" => {
            record.verification = Some(Verification {
                method: "external-review".to_string(),
                verifier: None,
                verified_at: None,
                note: Some(secret),
                evidence_pins: None,
            });
        }
        other => panic!("unknown import field {other}"),
    }
}

/// A `SecretDetected` refusal must name the record ID and never echo content.
fn assert_secret_refusal(err: &kb_store::StoreError, id: &str) {
    assert!(
        matches!(err, kb_store::StoreError::SecretDetected(_)),
        "expected SecretDetected for '{id}', got {err:?}"
    );
    let message = err.to_string();
    assert!(
        message.contains(id),
        "refusal for '{id}' must name the record id: {message}"
    );
    assert!(
        !message.contains(SECRET),
        "refusal for '{id}' must never echo secret content: {message}"
    );
}

fn assert_import_refusal(errors: &[String], id: &str) {
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains(id),
        "import refusal for '{id}' must name the record id: {}",
        errors[0]
    );
    assert!(
        !errors[0].contains(SECRET),
        "import refusal for '{id}' must never echo secret content: {}",
        errors[0]
    );
}

#[test]
fn add_matrix_all_free_text_fields() {
    // `method` / `verifier` / `note` cannot be set via `add` (N/A cells).
    for (i, field) in [
        "title", "body", "project", "tags", "sources", "issues", "prs", "commits",
    ]
    .iter()
    .enumerate()
    {
        let (_root, store) = init_store("add-matrix");
        let id = format!("KB-ADD-{i:02}");
        let mut input = clean_input(&id);
        inject_add(&mut input, field);
        let err = store.add(input.clone(), false).unwrap_err();
        assert_secret_refusal(&err, &id);
        // Explicit opt-in still works.
        let added = store.add(input, true).unwrap();
        assert_eq!(added.id, id, "add field {field}");
    }
}

#[test]
fn update_matrix_all_free_text_fields() {
    // `verifier` / `note` cannot be set via `update` (N/A cells).
    for (i, field) in [
        "title", "body", "project", "tags", "sources", "issues", "prs", "commits", "method",
    ]
    .iter()
    .enumerate()
    {
        let (_root, store) = init_store("update-matrix");
        let id = format!("KB-UPD-{i:02}");
        store.add(clean_input(&id), false).unwrap();
        let err = store.update(&id, update_with(field), false).unwrap_err();
        assert_secret_refusal(&err, &id);
        // Explicit opt-in still works.
        let updated = store.update(&id, update_with(field), true).unwrap();
        assert_eq!(updated.id, id, "update field {field}");
    }
}

#[test]
fn verify_matrix_method_verifier_note() {
    for (i, field) in ["method", "verifier", "note"].iter().enumerate() {
        let (_root, store) = init_store("verify-matrix");
        let id = format!("KB-VFY-{i:02}");
        let ev = format!("KB-EV-{i:02}");
        store.add(clean_input(&id), false).unwrap();
        store.add(clean_input(&ev), false).unwrap();
        let secret = format!("doc-review {SECRET}");
        let req = |allow: bool| VerifyRequest {
            method: if *field == "method" {
                secret.clone()
            } else {
                "doc-review".to_string()
            },
            evidence: vec![ev.clone()],
            verifier: if *field == "verifier" {
                Some(format!("tainted {SECRET}"))
            } else {
                None
            },
            note: if *field == "note" {
                Some(format!("tainted {SECRET}"))
            } else {
                None
            },
            if_generation: None,
            allow_secrets: allow,
        };
        let err = store.verify(&id, req(false)).unwrap_err();
        assert_secret_refusal(&err, &id);
        let ok = store.verify(&id, req(true)).unwrap();
        assert_eq!(ok.status, Status::Verified, "verify field {field}");
    }
}

#[test]
fn dispute_matrix_note() {
    let (_root, store) = init_store("dispute-matrix");
    store.add(clean_input("KB-DSP-01"), false).unwrap();
    let err = store
        .dispute("KB-DSP-01", Some(format!("tainted {SECRET}")), None, false)
        .unwrap_err();
    assert_secret_refusal(&err, "KB-DSP-01");
    let ok = store
        .dispute("KB-DSP-01", Some(format!("tainted {SECRET}")), None, true)
        .unwrap();
    assert_eq!(ok.status, Status::Disputed);
}

#[test]
fn invalidate_matrix_reason() {
    let (_root, store) = init_store("invalidate-matrix");
    store.add(clean_input("KB-INV-01"), false).unwrap();
    let err = store
        .invalidate("KB-INV-01", Some(format!("tainted {SECRET}")), None, false)
        .unwrap_err();
    assert_secret_refusal(&err, "KB-INV-01");
    let ok = store
        .invalidate("KB-INV-01", Some(format!("tainted {SECRET}")), None, true)
        .unwrap();
    assert_eq!(ok.status, Status::Invalidated);
}

#[test]
fn import_matrix_all_free_text_fields() {
    for (i, field) in [
        "title", "body", "project", "tags", "sources", "issues", "prs", "commits", "method",
        "verifier", "note",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("KB-IMP-{i:02}");
        let mut record = clean_record(&id);
        inject_record(&mut record, field);
        let payload = serde_json::to_string(&vec![record]).unwrap();
        let (_root, store) = init_store("import-matrix");
        let report = store.import_json(&payload, false, false).unwrap();
        assert_eq!(report.imported, 0, "import field {field}");
        assert_import_refusal(&report.errors, &id);
        // Explicit opt-in still works.
        let (_root2, store2) = init_store("import-matrix-allow");
        let report = store2.import_json(&payload, true, false).unwrap();
        assert!(report.is_ok(), "import field {field}: {report:?}");
        assert_eq!(report.imported, 1, "import field {field}");
    }
}

#[test]
fn id_only_references_are_not_scanned() {
    // `related` / `evidence` hold validated IDs, not free text: an
    // AKIA-prefixed ID must not trip the scanner on `add`.
    let (_root, store) = init_store("id-refs");
    let mut input = clean_input("KB-IDR-01");
    input.related = vec!["AKIAEXAMPLE123".to_string()];
    let added = store.add(input, false).unwrap();
    assert_eq!(added.related, vec!["AKIAEXAMPLE123".to_string()]);
}
