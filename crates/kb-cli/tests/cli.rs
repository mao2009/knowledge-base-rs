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

/// Run and keep stdout/stderr separate so JSON on stdout can be parsed.
fn run_split(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin())
        .arg("--kb")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(99),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_json(dir: &std::path::Path, args: &[&str]) -> (i32, serde_json::Value) {
    let (code, stdout, stderr) = run_split(dir, args);
    let value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("stdout is not one JSON document ({e}): {stdout:?} stderr={stderr:?}")
    });
    (code, value)
}

const VALID_CONTRACT: &str = "schema_version = 1\n[kinds.rule]\nrequired_fields = [\"summary\"]\n";

const VALID_ENTRY: &str =
    "---\nid: RULE-1\nkind: rule\ntitle: R\nstatus: confirmed\nsummary: s\n---\nB\n";

fn setup_valid(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("knowledge")).unwrap();
    std::fs::write(dir.join("knowledge-contract.toml"), VALID_CONTRACT).unwrap();
    std::fs::write(dir.join("knowledge/R.md"), VALID_ENTRY).unwrap();
}

#[test]
fn validate_clean_kb_reports_passed_outcome() {
    let dir = fresh_dir("clean");
    setup_valid(&dir);
    let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"], "passed");
    assert_eq!(v["passed"], true);
    // Existing keys stay unchanged.
    assert_eq!(v["deterministic_only"], true);
    assert!(v["kb_root"].is_string());
    assert!(v["diagnostics"].is_array());
    // Empty error_kinds is omitted from JSON (documented contract).
    assert!(v.get("error_kinds").is_none(), "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn validate_kb002_violation_reports_knowledge_violation_outcome() {
    let dir = fresh_dir("kb002");
    std::fs::create_dir_all(dir.join("knowledge")).unwrap();
    std::fs::write(
        dir.join("knowledge-contract.toml"),
        "schema_version = 1\n[kinds.spec]\nrequired_fields = [\"summary\"]\nrequire_evidence = true\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("knowledge/S.md"),
        "---\nid: SPEC-1\nkind: spec\ntitle: S\nstatus: draft\nsummary: s\n---\nB\n",
    )
    .unwrap();
    let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["outcome"], "knowledge_violation");
    assert_eq!(v["passed"], false);
    assert!(v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["rule"] == "KB002"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Contract failure fixtures shared by `validate` and `validate-contract`.
fn contract_case(tag: &str, content: Option<&str>) -> PathBuf {
    let dir = fresh_dir(tag);
    if let Some(text) = content {
        std::fs::write(dir.join("knowledge-contract.toml"), text).unwrap();
    }
    dir
}

#[test]
fn validate_contract_failures_are_classified_in_json() {
    let cases = [
        ("read-missing", None, "contract_read_error"),
        ("syntax", Some("not = [toml"), "contract_syntax_error"),
        (
            "semantic",
            Some("schema_version = 99\n"),
            "contract_semantic_error",
        ),
        // Parsed fine, but semantically invalid: no [kinds.*] declared.
        (
            "semantic-empty-kinds",
            Some("schema_version = 1\n"),
            "contract_semantic_error",
        ),
    ];
    for (tag, content, want_kind) in cases {
        let dir = contract_case(tag, content);
        let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
        assert_eq!(code, 2, "{tag}: {v}");
        assert_eq!(v["outcome"], "error", "{tag}: {v}");
        assert_eq!(v["error"]["kind"], want_kind, "{tag}: {v}");
        assert_eq!(v["error"]["exit_code"], 2, "{tag}: {v}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
#[cfg(unix)]
fn validate_unreadable_contract_is_a_read_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = contract_case("read-denied", Some(VALID_CONTRACT));
    if !permission_denial_observable(&dir) {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    let path = dir.join("knowledge-contract.toml");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["error"]["kind"], "contract_read_error", "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn validate_contract_json_keeps_legacy_keys_and_adds_error_kind() {
    let cases = [
        ("vc-missing", None, "contract_read_error"),
        ("vc-syntax", Some("not = [toml"), "contract_syntax_error"),
        (
            "vc-semantic",
            Some("schema_version = 99\n"),
            "contract_semantic_error",
        ),
        // Parsed fine, but semantically invalid: no [kinds.*] declared.
        (
            "vc-semantic-empty-kinds",
            Some("schema_version = 1\n"),
            "contract_semantic_error",
        ),
    ];
    for (tag, content, want_kind) in cases {
        let dir = contract_case(tag, content);
        let (code, v) = run_json(&dir, &["validate-contract", "--format", "json"]);
        // Exit code stays 1 for now: aligning it with `validate` (2) is a
        // pending Owner decision (see issue #8 / PR report).
        assert_eq!(code, 1, "{tag}: {v}");
        assert_eq!(v["valid"], false, "{tag}: {v}");
        assert!(v["error"].is_string(), "{tag}: {v}");
        assert!(v["contract"].is_string(), "{tag}: {v}");
        assert_eq!(v["error_kind"], want_kind, "{tag}: {v}");
        assert_eq!(v["exit_code"], 1, "{tag}: {v}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
#[cfg(unix)]
fn validate_contract_unreadable_contract_is_a_read_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = contract_case("vc-read-denied", Some(VALID_CONTRACT));
    if !permission_denial_observable(&dir) {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    let path = dir.join("knowledge-contract.toml");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (code, v) = run_json(&dir, &["validate-contract", "--format", "json"]);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["valid"], false, "{v}");
    assert_eq!(v["error_kind"], "contract_read_error", "{v}");
    assert_eq!(v["exit_code"], 1, "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unknown_id_is_an_execution_error_envelope() {
    let dir = fresh_dir("unknown-id");
    setup_valid(&dir);
    for args in [
        ["explain", "NOPE", "--format", "json"],
        ["impact", "NOPE", "--format", "json"],
    ] {
        let (code, v) = run_json(&dir, &args);
        // Existing exit code is kept (2 = execution failure per README).
        assert_eq!(code, 2, "{args:?}: {v}");
        assert_eq!(v["error"]["kind"], "execution_error", "{args:?}: {v}");
        assert_eq!(v["error"]["exit_code"], 2, "{args:?}: {v}");
        assert_eq!(v["outcome"], "error", "{args:?}: {v}");
        assert!(
            !v["error"]["message"].as_str().unwrap().is_empty(),
            "{args:?}: {v}"
        );
        assert_eq!(v["error"]["path"], serde_json::Value::Null);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn unreadable_entry_file_is_an_io_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("io-entry");
    if !permission_denial_observable(&dir) {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    setup_valid(&dir);
    let path = dir.join("knowledge/R.md");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["error"]["kind"], "io_error", "{v}");
    assert!(
        v["error"]["path"].as_str().unwrap().ends_with("R.md"),
        "{v}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn unreadable_knowledge_dir_records_io_origin_in_error_kinds() {
    // OWNER DECISION PENDING: an unreadable content dir is still a KB001
    // diagnostic with exit 1, because `loader_hardening` pins the KB001
    // behaviour. The I/O origin is now machine-readable in `error_kinds`;
    // reclassifying the outcome/exit code as io_error/2 is left to an Owner
    // ruling instead of being changed silently.
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("io-dir");
    if !permission_denial_observable(&dir) {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    setup_valid(&dir);
    let knowledge = dir.join("knowledge");
    std::fs::set_permissions(&knowledge, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (code, v) = run_json(&dir, &["validate", "--format", "json"]);
    std::fs::set_permissions(&knowledge, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["outcome"], "knowledge_violation", "{v}");
    assert!(
        v["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "KB001"),
        "{v}"
    );
    assert!(
        v["error_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k == "io_error"),
        "I/O origin must stay machine-readable: {v}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
fn permission_denial_observable(dir: &std::path::Path) -> bool {
    // Permission-bit denial cannot be observed as root (or under similar
    // capability bypass), so such tests skip instead of asserting vacuously.
    use std::os::unix::fs::PermissionsExt;
    let probe = dir.join(".permission-probe");
    std::fs::write(&probe, b"x").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o000)).unwrap();
    let observable = std::fs::read(&probe).is_err();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_file(&probe).unwrap();
    observable
}
