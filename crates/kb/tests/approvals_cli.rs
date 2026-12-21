//! CLI end-to-end coverage for the Owner-ruling commands (Issue #11):
//! `approve`, `approvals`, `chain`, `resolution`, and `validate --at`.
//!
//! The CLI is a thin layer over kb-store; these tests pin the JSON contract
//! (read-time state exposed, deferred excluded, expiry clock injectable).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "kb-approvals-cli-{}-{name}-{n}",
        std::process::id()
    ));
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
    assert!(!out.status.success(), "kb {args:?} unexpectedly succeeded");
    assert_eq!(out.status.code(), Some(1), "expected exit 1: {out:?}");
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn add(root: &Path, id: &str, kind: &str) {
    must_ok(
        root,
        &[
            "add",
            "--id",
            id,
            "--kind",
            kind,
            "--title",
            &format!("Title {id}"),
            "--project",
            "bios",
            "--body",
            &format!("Body of {id}."),
        ],
    );
}

fn approve(root: &Path, extra: &[&str]) {
    let mut args = vec![
        "approve",
        "KB-HOST",
        "--id",
        "AP-001",
        "--scope",
        "KB-TARGET",
        "--target-kind",
        "record",
        "--target-value",
        "KB-TARGET",
        "--precondition",
        "KB-TARGET",
        "--granted-by",
        "owner",
        "--granted-at",
        "2026-01-01T00:00:00Z",
    ];
    if !extra.contains(&"--decision") {
        args.extend(["--decision", "approved"]);
    }
    args.extend(extra.iter().copied());
    must_ok(root, &args);
}

#[test]
fn cli_approval_lifecycle_json_contract() {
    let root = test_root("lifecycle");
    must_ok(&root, &["init"]);
    add(&root, "KB-TARGET", "fact");
    add(&root, "KB-HOST", "decision");
    approve(&root, &[]);

    // get exposes the read-time state in JSON.
    let host = must_ok(&root, &["get", "KB-HOST"]);
    assert_eq!(host["approvals"][0]["id"], "AP-001");
    assert_eq!(host["approvals"][0]["state"]["status"], "active");

    // Effective view contains it; a deferred ruling would not.
    let views = must_ok(&root, &["approvals"]);
    assert_eq!(views.as_array().unwrap().len(), 1, "{views}");
    let views = must_ok(&root, &["approvals", "--scope", "KB-TARGET"]);
    assert_eq!(views.as_array().unwrap().len(), 1, "{views}");

    // Chain JSON exposes conclusion -> evidence edges (none here).
    let chain = must_ok(&root, &["chain", "KB-HOST"]);
    assert_eq!(chain["root"], "KB-HOST");
    assert!(chain["links"].as_array().unwrap().is_empty(), "{chain}");

    // Resolution is unverified: a ruling is not a verification.
    let resolution = must_ok(&root, &["resolution", "KB-TARGET"]);
    assert_eq!(resolution["status"], "unverified", "{resolution}");
}

#[test]
fn cli_deferred_and_expiry_are_not_passes() {
    let root = test_root("deferred");
    must_ok(&root, &["init"]);
    add(&root, "KB-TARGET", "fact");
    add(&root, "KB-HOST", "decision");
    approve(
        &root,
        &[
            "--decision",
            "deferred",
            "--transfer",
            "#41",
            "--expires-at",
            "2099-01-01T00:00:00Z",
        ],
    );

    // Deferred is excluded from the effective view...
    let views = must_ok(&root, &["approvals"]);
    assert!(views.as_array().unwrap().is_empty(), "{views}");
    // ...and shown with a distinct reason when asked.
    let views = must_ok(&root, &["approvals", "--include-inactive"]);
    let reason = views[0]["state"]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("deferred"), "{views}");
    assert!(reason.contains("not a pass"), "{views}");
    assert_eq!(views[0]["state"]["class"], "deferred_not_pass");

    let resolution = must_ok(&root, &["resolution", "KB-TARGET"]);
    assert_eq!(
        resolution["status"], "owner_approved_deferral",
        "{resolution}"
    );

    // Expiry is evaluated against the injected clock, separate from errors.
    let report = must_ok(&root, &["validate", "--at", "2100-01-01T00:00:00Z"]);
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["errors"].as_array().unwrap().len(), 0, "{report}");
    assert_eq!(report["expired_approvals"][0], "KB-HOST/AP-001", "{report}");
    assert!(
        report["approval_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["class"] == "expired"),
        "{report}"
    );
}

#[test]
fn cli_rejects_deferred_without_transfer() {
    let root = test_root("bad-deferred");
    must_ok(&root, &["init"]);
    add(&root, "KB-TARGET", "fact");
    add(&root, "KB-HOST", "decision");
    let err = must_fail(
        &root,
        &[
            "approve",
            "KB-HOST",
            "--id",
            "AP-001",
            "--decision",
            "deferred",
            "--scope",
            "KB-TARGET",
            "--target-kind",
            "record",
            "--target-value",
            "KB-TARGET",
            "--granted-by",
            "owner",
        ],
    );
    assert!(err.contains("transfer"), "{err}");
}
