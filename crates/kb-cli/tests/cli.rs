//! CLI integration: init -> validate pass, violation -> exit 1, formats.

use std::path::PathBuf;
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_knowledge-base"))
}

fn fresh_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kb-cli-{}-{:?}-{}",
        std::process::id(),
        std::thread::current().id(),
        tag
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(dir: &std::path::Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(bin())
        .arg("--kb")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(99), text)
}

#[test]
fn init_then_validate_passes() {
    let dir = fresh_dir("init");
    let status = Command::new(bin())
        .arg("init")
        .arg("--path")
        .arg(&dir)
        .status()
        .unwrap();
    assert!(status.success());
    // The scaffold ships without evidence/tests on purpose (fail-closed demo).
    let (code, out) = run(&dir, &["validate"]);
    // Scaffold intentionally violates KB002/KB004 (fail closed demo).
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("KB002"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn json_and_sarif_outputs_parse() {
    let dir = fresh_dir("fmt");
    assert!(Command::new(bin())
        .arg("init")
        .arg("--path")
        .arg(&dir)
        .status()
        .unwrap()
        .success());
    let (code, out) = run(&dir, &["validate", "--format", "json"]);
    assert_eq!(code, 1);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["deterministic_only"], true);
    let out2 = Command::new(bin())
        .arg("--kb")
        .arg(&dir)
        .args(["validate", "--format", "sarif"])
        .output()
        .unwrap();
    let sarif: serde_json::Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn verify_answers_strict_fails_on_qa_warning() {
    // Fresh scaffold ships a QA case without required evidence (KB009 warning).
    // Cover it with an (empty) answer so only the warning remains: default
    // passes, --strict fails. (Uncovered QA cases are KB009 errors since
    // lane-e, so the answer file is required for this warning-only setup.)
    let dir = fresh_dir("strict");
    assert!(Command::new(bin())
        .arg("init")
        .arg("--path")
        .arg(&dir)
        .status()
        .unwrap()
        .success());
    std::fs::create_dir_all(dir.join("answers")).unwrap();
    std::fs::write(
        dir.join("answers").join("QA-EXAMPLE-001.yaml"),
        "qa_id: QA-EXAMPLE-001\nevidence_cited: []\nclaims_confirmed: false\nnote: test\n",
    )
    .unwrap();
    let (code_default, _) = run(&dir, &["verify-answers"]);
    assert_eq!(code_default, 0);
    let (code_strict, out) = run(&dir, &["verify-answers", "--strict"]);
    assert_eq!(code_strict, 1, "{out}");
    assert!(out.contains("KB009"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn validate_contract_rejects_bad_version() {
    let dir = fresh_dir("contract");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("knowledge-contract.toml"), "schema_version = 99\n").unwrap();
    let (code, _) = run(&dir, &["validate-contract"]);
    assert_eq!(code, 1);
    std::fs::remove_dir_all(&dir).ok();
}
