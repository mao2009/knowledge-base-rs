//! Lane A CLI boundary tests: a symlinked store layout is refused with a
//! non-zero exit, and bad IDs are rejected. No verify/import/transition
//! coverage here (other lanes own those paths).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::symlink;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("kb-cli-boundary-{}-{name}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn kb(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_kb"))
        .arg("--root")
        .arg(root)
        .arg("--format")
        .arg("json")
        .args(args)
        .output()
        .expect("run kb binary")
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
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("symlink")
            || stderr.contains("invalid path")
            || stderr.contains("invalid id")
            || stderr.contains("not found"),
        "unexpected error text: {stderr}"
    );
    stderr
}

fn add(root: &Path, id: &str) {
    must_ok(
        root,
        &[
            "add",
            "--id",
            id,
            "--kind",
            "fact",
            "--title",
            &format!("Title {id}"),
            "--project",
            "bios",
            "--body",
            &format!("Body of {id} about secure boot order."),
        ],
    );
}

#[test]
fn cli_healthy_add_get() {
    let root = test_root("healthy");
    must_ok(&root, &["init"]);
    add(&root, "KB-001");
    let record = must_ok(&root, &["get", "KB-001"]);
    assert_eq!(record["id"], "KB-001");
}

#[cfg(unix)]
#[test]
fn cli_rejects_symlinked_kb_dir() {
    let real = test_root("real");
    must_ok(&real, &["init"]);
    add(&real, "KB-001");

    let root = test_root("linked");
    symlink(real.join(".kb"), root.join(".kb")).unwrap();

    must_fail(&root, &["get", "KB-001"]);
    must_fail(&root, &["validate"]);
}

#[cfg(unix)]
#[test]
fn cli_rejects_symlinked_record() {
    let root = test_root("record-link");
    must_ok(&root, &["init"]);
    add(&root, "KB-001");
    add(&root, "KB-002");

    let victim = root.join(".kb/knowledge/KB-001.md");
    let target = root.join(".kb/knowledge/KB-002.md");
    fs::remove_file(&victim).unwrap();
    symlink(&target, &victim).unwrap();

    must_fail(&root, &["get", "KB-001"]);
    must_fail(&root, &["validate"]);
}

#[test]
fn cli_rejects_bad_ids() {
    let root = test_root("bad-id");
    must_ok(&root, &["init"]);
    must_fail(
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
    must_fail(&root, &["get", "../KB-001"]);
}
