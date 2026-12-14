//! CLI end-to-end tests for `kb`.
//!
//! T1: init → add → get → search → update → verify → export → import → reindex.
//! T2: generation-conflict refusal via `--if-generation`.
//! T3: bad promotion refusal (bare self-claim verify).
//! T4: invalid input refusal (bad ID, unknown ID).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-cli-test-{}-{name}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn kb(root: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kb"));
    cmd.arg("--root").arg(root).arg("--format").arg("json");
    cmd.args(args);
    cmd.output().expect("run kb binary")
}

fn kb_text(root: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kb"));
    cmd.arg("--root").arg(root);
    cmd.args(args);
    cmd.output().expect("run kb binary")
}

fn must_ok(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = kb(root, args);
    assert!(
        out.status.success(),
        "kb {args:?} failed (code {:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("not JSON: {stdout}"))
}

fn must_fail(root: &Path, args: &[&str]) -> String {
    let out = kb(root, args);
    assert!(
        !out.status.success(),
        "kb {args:?} unexpectedly succeeded: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit code 1, got {:?}",
        out.status
    );
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn add(root: &Path, id: &str, extra: &[&str]) {
    let title = format!("Title {id}");
    let body = format!("Body of {id} about secure boot order.");
    let mut args = vec![
        "add".to_string(),
        "--id".to_string(),
        id.to_string(),
        "--kind".to_string(),
        "fact".to_string(),
        "--title".to_string(),
        title,
        "--project".to_string(),
        "bios".to_string(),
        "--tag".to_string(),
        "boot".to_string(),
        "--body".to_string(),
        body,
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    must_ok(root, &refs);
}

/// T1: full lifecycle through the CLI binary.
#[test]
fn t1_cli_lifecycle() {
    let root = test_root("t1");
    must_ok(&root, &["init"]);
    assert!(root.join(".kb/knowledge").is_dir());

    add(&root, "KB-001", &[]);
    add(&root, "KB-002", &[]);

    // get
    let record = must_ok(&root, &["get", "KB-001"]);
    assert_eq!(record["id"], "KB-001");
    assert_eq!(record["status"], "unverified");

    // search finds both boot records
    let hits = must_ok(&root, &["search", "secure boot"]);
    assert_eq!(hits.as_array().unwrap().len(), 2);

    // update bumps generation
    let updated = must_ok(&root, &["update", "KB-001", "--title", "New title"]);
    assert_eq!(updated["generation"], 1);
    assert_eq!(updated["title"], "New title");

    // verify with real method + existing evidence
    let verified = must_ok(
        &root,
        &[
            "verify",
            "KB-001",
            "--method",
            "hardware-manual",
            "--evidence",
            "KB-002",
        ],
    );
    assert_eq!(verified["status"], "verified");

    // list --status filter
    let listed = must_ok(&root, &["list", "--status", "verified"]);
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], "KB-001");

    // default text output also works
    let out = kb_text(&root, &["get", "KB-001"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("KB-001"));

    // dispute + invalidate on a record that grounds nothing (a verified
    // record must not rest on revoked evidence)
    add(&root, "KB-004", &[]);
    let disputed = must_ok(
        &root,
        &["dispute", "KB-004", "--note", "conflicting manual"],
    );
    assert_eq!(disputed["status"], "disputed");
    let invalid = must_ok(&root, &["invalidate", "KB-004", "--reason", "retracted"]);
    assert_eq!(invalid["status"], "invalidated");

    // supersede: fresh record superseded by KB-001
    add(&root, "KB-003", &[]);
    let old = must_ok(&root, &["supersede", "KB-003", "--by", "KB-001"]);
    assert_eq!(old["status"], "superseded");

    // validate passes on the healthy store (invalidated/superseded are legal states)
    let report = must_ok(&root, &["validate"]);
    assert_eq!(report["ok"], true);

    // export then import into a fresh store
    let export_out = kb(&root, &["export"]);
    assert!(export_out.status.success());
    let payload = String::from_utf8(export_out.stdout).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 4);

    let root2 = test_root("t1-import");
    must_ok(&root2, &["init"]);
    let import_file = root2.join("export.json");
    fs::write(&import_file, &payload).unwrap();
    let report = must_ok(
        &root2,
        &["import", "--input", import_file.to_str().unwrap()],
    );
    assert_eq!(report["imported"], 4);
    let record = must_ok(&root2, &["get", "KB-001"]);
    assert_eq!(record["title"], "New title");

    // reindex rebuilds the snapshot
    fs::remove_file(root.join(".kb/index.json")).unwrap();
    let index = must_ok(&root, &["reindex"]);
    assert_eq!(index["entries"].as_array().unwrap().len(), 4);
}

/// T2: stale `--if-generation` writes are refused.
#[test]
fn t2_generation_conflict_is_refused() {
    let root = test_root("t2");
    must_ok(&root, &["init"]);
    add(&root, "KB-001", &[]);
    add(&root, "KB-002", &[]);

    let updated = must_ok(
        &root,
        &["update", "KB-001", "--title", "v2", "--if-generation", "0"],
    );
    assert_eq!(updated["generation"], 1);

    let err = must_fail(
        &root,
        &[
            "update",
            "KB-001",
            "--title",
            "stale",
            "--if-generation",
            "0",
        ],
    );
    assert!(
        err.contains("conflict") || err.contains("generation"),
        "{err}"
    );

    let err = must_fail(
        &root,
        &[
            "verify",
            "KB-001",
            "--method",
            "audit-log",
            "--evidence",
            "KB-002",
            "--if-generation",
            "0",
        ],
    );
    assert!(
        err.contains("conflict") || err.contains("generation"),
        "{err}"
    );
}

/// T3: bad promotions are refused (bare self-claim, missing evidence).
/// Verified records can be revoked (verified -> invalidated), preserving
/// their verification provenance; their content stays frozen.
#[test]
fn t3_bad_promotion_is_refused() {
    let root = test_root("t3");
    must_ok(&root, &["init"]);
    add(&root, "KB-001", &[]);
    add(&root, "KB-002", &[]);

    // Bare self-claim.
    let err = must_fail(
        &root,
        &[
            "verify",
            "KB-001",
            "--method",
            "self",
            "--evidence",
            "KB-002",
        ],
    );
    assert!(
        err.contains("self-claim") || err.contains("SelfClaim") || err.contains("self"),
        "{err}"
    );

    // Missing evidence.
    let err = must_fail(
        &root,
        &[
            "verify",
            "KB-001",
            "--method",
            "hardware-manual",
            "--evidence",
            "KB-999",
        ],
    );
    assert!(err.contains("evidence") || err.contains("KB-999"), "{err}");

    // Legit verify, then verified -> invalidated revocation is allowed and
    // preserves the verification provenance.
    must_ok(
        &root,
        &[
            "verify",
            "KB-001",
            "--method",
            "hardware-manual",
            "--evidence",
            "KB-002",
        ],
    );
    let revoked = must_ok(&root, &["invalidate", "KB-001", "--reason", "oops"]);
    assert_eq!(revoked["status"], "invalidated");
    assert_eq!(revoked["verification"]["method"], "hardware-manual");

    // Verified content is frozen.
    let err = must_fail(&root, &["update", "KB-001", "--title", "edit after verify"]);
    assert!(
        err.contains("frozen") || err.contains("verified") || err.contains("ReadOnly"),
        "{err}"
    );
}

/// T4: invalid input is refused with exit code 1.
#[test]
fn t4_invalid_input_is_refused() {
    let root = test_root("t4");
    must_ok(&root, &["init"]);

    // Lowercase ID violates ^[A-Z0-9][A-Z0-9_-]{1,63}$.
    let err = must_fail(
        &root,
        &[
            "add",
            "--id",
            "lower",
            "--kind",
            "fact",
            "--title",
            "Bad",
            "--project",
            "bios",
        ],
    );
    assert!(err.contains("invalid id") || err.contains("lower"), "{err}");

    // Unknown ID lookup.
    let err = must_fail(&root, &["get", "KB-404"]);
    assert!(err.contains("not found") || err.contains("KB-404"), "{err}");

    // Unknown ID transition.
    let err = must_fail(&root, &["dispute", "KB-404"]);
    assert!(err.contains("not found") || err.contains("KB-404"), "{err}");
}
