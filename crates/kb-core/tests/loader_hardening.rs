//! Lane E-2: read hardening for `knowledge/`, `qa/`, `answers/`.
//! - Symlinked entries are refused as load errors (fail closed, never
//!   silently skipped and never followed).
//! - Absurdly large files (> [`kb_core::loader::MAX_FILE_BYTES`]) are refused
//!   as load errors instead of being read into memory.
//! - Unknown-schema / unparseable files already surface as load errors
//!   (covered here as a lock-in, not a behaviour change).

use kb_core::contract::KnowledgeContract;
use kb_core::loader::{KnowledgeBase, MAX_FILE_BYTES};
use std::path::PathBuf;

const CONTRACT: &str = r#"
schema_version = 1
[kinds.spec]
required_fields = ["summary", "transitions"]
explain_fields = ["rationale", "conditions"]
require_evidence = true
require_tests = true
require_impls = true
require_transitions = true
[kinds.rule]
required_fields = ["summary"]
[kinds.term]
required_fields = ["term", "summary"]
"#;

const RULE: &str = "---\nid: RULE-1\nkind: rule\ntitle: R\nstatus: confirmed\nsummary: s\n---\nB\n";

const QA_ONE: &str = "id: QA-1\nquestion: q?\nrequired_evidence: [RULE-1]\nrequired_concepts: []\nallow_speculation: false\n";

const ANSWER_ONE: &str =
    "qa_id: QA-1\nevidence_cited: [RULE-1]\nclaims_confirmed: false\nnote: ok\n";

fn setup(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kb-harden-{}-{:?}-{}",
        std::process::id(),
        std::thread::current().id(),
        tag
    ));
    std::fs::remove_dir_all(&dir).ok();
    for sub in ["knowledge", "qa", "answers"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    std::fs::write(dir.join("knowledge-contract.toml"), CONTRACT).unwrap();
    std::fs::write(dir.join("knowledge/R.md"), RULE).unwrap();
    std::fs::write(dir.join("qa/Q1.yaml"), QA_ONE).unwrap();
    std::fs::write(dir.join("answers/A1.yaml"), ANSWER_ONE).unwrap();
    dir
}

fn validate(dir: &std::path::Path) -> kb_core::ValidationReport {
    let kb = KnowledgeBase::load(dir).unwrap();
    let contract = KnowledgeContract::load(&dir.join("knowledge-contract.toml")).unwrap();
    kb_core::validate::validate(&kb, &contract)
}

#[cfg(unix)]
fn symlink(target: &std::path::Path, link: &std::path::Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
#[cfg(unix)]
fn symlinked_qa_entry_is_a_load_error() {
    let dir = setup("symlink-qa");
    // Valid target: the link is refused even though the target would parse.
    symlink(&dir.join("qa/Q1.yaml"), &dir.join("qa/LINK.yaml"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.qa_cases.len(), 1, "symlink must not be loaded");
    assert_eq!(kb.qa_errors.len(), 1, "symlink must be a load error");
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB009"
            && d.severity == kb_core::Severity::Error
            && d.file.ends_with("LINK.yaml")
            && d.message.contains("symlink")),
        "expected KB009 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn symlinked_answer_entry_is_a_load_error() {
    let dir = setup("symlink-answers");
    symlink(&dir.join("answers/A1.yaml"), &dir.join("answers/LINK.yaml"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.answers.len(), 1, "symlink must not be loaded");
    assert_eq!(kb.answer_errors.len(), 1, "symlink must be a load error");
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB013"
            && d.severity == kb_core::Severity::Error
            && d.file.ends_with("LINK.yaml")),
        "expected KB013 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn symlinked_knowledge_entry_is_a_load_error() {
    let dir = setup("symlink-knowledge");
    symlink(&dir.join("knowledge/R.md"), &dir.join("knowledge/LINK.md"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.entries.len(), 1, "symlink must not be loaded");
    assert_eq!(kb.entry_errors.len(), 1, "symlink must be a load error");
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB001"
            && d.severity == kb_core::Severity::Error
            && d.file.ends_with("LINK.md")),
        "expected KB001 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn oversize_answer_file_is_refused_without_reading() {
    let dir = setup("oversize-answers");
    // One byte over the cap; content is irrelevant since size is checked first.
    let big = vec![b'x'; (MAX_FILE_BYTES + 1) as usize];
    std::fs::write(dir.join("answers/BIG.yaml"), big).unwrap();
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.answers.len(), 1, "oversize file must not be loaded");
    assert_eq!(kb.answer_errors.len(), 1);
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.rule == "KB013" && d.message.contains("exceeds cap")),
        "expected KB013 size-cap load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn oversize_knowledge_file_is_refused_without_reading() {
    let dir = setup("oversize-knowledge");
    let big = vec![b'x'; (MAX_FILE_BYTES + 1) as usize];
    std::fs::write(dir.join("knowledge/BIG.md"), big).unwrap();
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.rule == "KB001" && d.message.contains("exceeds cap")),
        "expected KB001 size-cap load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unparseable_files_are_load_errors() {
    // Lock-in: unknown-schema / broken files in all three dirs already fail.
    let dir = setup("parse-failures");
    std::fs::write(dir.join("knowledge/BAD.md"), "---\nnope\n---\n").unwrap();
    std::fs::write(dir.join("qa/BAD.yaml"), "{{{bad yaml").unwrap();
    std::fs::write(dir.join("answers/BAD.yaml"), "{{{bad yaml").unwrap();
    let report = validate(&dir);
    assert!(!report.passed);
    for want in ["KB001", "KB009", "KB013"] {
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.rule == want && d.severity == kb_core::Severity::Error),
            "expected {want} load error, got {:?}",
            report.diagnostics
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn fifo_entries_are_rejected_not_skipped() {
    // F-OPT-1: a FIFO with a matching extension must surface a diagnostic
    // instead of vanishing silently.
    let dir = setup("fifo");
    let fifo = dir.join("knowledge").join("FIFO.md");
    let ret = unsafe {
        extern "C" {
            fn mkfifo(path: *const i8, mode: u32) -> i32;
        }
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        mkfifo(c.as_ptr(), 0o600)
    };
    assert_eq!(ret, 0);
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert!(
        kb.entry_errors
            .iter()
            .any(|e| format!("{e}").contains("non-regular")),
        "{:?}",
        kb.entry_errors
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn extensionless_symlink_dir_is_refused_not_skipped() {
    // KB-R15: the symlink check runs before extension filtering, so an
    // extensionless symlink to a directory is refused instead of vanishing
    // silently through the extension filter. WalkDir never descends into
    // the link, so without refusal its valid target entries would disappear.
    let dir = setup("extensionless-symlink-dir");
    let target = dir.join("outside-real");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("S.md"), RULE).unwrap();
    symlink(&target, &dir.join("knowledge").join("subdir"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.entries.len(), 1, "must not descend into symlinked dir");
    assert_eq!(
        kb.entry_errors.len(),
        1,
        "symlinked dir must be a load error"
    );
    assert!(
        kb.entry_errors
            .iter()
            .all(|e| format!("{e}").contains("symlink")),
        "{:?}",
        kb.entry_errors
    );
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB001"
            && d.severity == kb_core::Severity::Error
            && d.file.ends_with("subdir")
            && d.message.contains("symlink")),
        "expected KB001 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn dangling_symlink_is_refused_not_skipped() {
    // A dangling link (`symlink_metadata` still reports the link itself)
    // is refused as a symlink load error: never skipped, never followed.
    let dir = setup("dangling-symlink");
    symlink(
        &dir.join("does-not-exist.yaml"),
        &dir.join("qa").join("DANGLING.yaml"),
    );
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.qa_cases.len(), 1, "dangling link must not be loaded");
    assert_eq!(kb.qa_errors.len(), 1, "dangling link must be a load error");
    assert!(
        kb.qa_errors
            .iter()
            .all(|e| format!("{e}").contains("symlink")),
        "{:?}",
        kb.qa_errors
    );
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB009"
            && d.severity == kb_core::Severity::Error
            && d.file.ends_with("DANGLING.yaml")),
        "expected KB009 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn dir_level_symlinks_refused_in_qa_and_answers() {
    // Dir-level symlinks in `qa/` and `answers/` are refused like entries:
    // WalkDir never descends into them, so refusal keeps them diagnosed.
    let dir = setup("dir-symlink-qa-answers");
    let target = dir.join("outside-real");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("Q.yaml"), QA_ONE).unwrap();
    std::fs::write(target.join("A.yaml"), ANSWER_ONE).unwrap();
    symlink(&target, &dir.join("qa").join("subdir"));
    symlink(&target, &dir.join("answers").join("subdir"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.qa_cases.len(), 1, "must not descend into symlinked dir");
    assert_eq!(kb.answers.len(), 1, "must not descend into symlinked dir");
    assert_eq!(kb.qa_errors.len(), 1);
    assert_eq!(kb.answer_errors.len(), 1);
    let report = validate(&dir);
    assert!(!report.passed);
    for want in ["KB009", "KB013"] {
        assert!(
            report.diagnostics.iter().any(|d| d.rule == want
                && d.severity == kb_core::Severity::Error
                && d.message.contains("symlink")),
            "expected {want} symlink load error, got {:?}",
            report.diagnostics
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn symlinked_root_dir_is_refused_not_followed() {
    // WalkDir root behavior: a symlinked content root would otherwise be
    // descended into, loading files through the link. Refuse fail closed.
    let dir = setup("symlink-root");
    let target = dir.join("outside-real");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("S.md"), RULE).unwrap();
    std::fs::remove_dir_all(dir.join("knowledge")).unwrap();
    symlink(&target, &dir.join("knowledge"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.entries.len(), 0, "must not load through symlinked root");
    assert_eq!(
        kb.entry_errors.len(),
        1,
        "symlinked root must be a load error"
    );
    assert!(
        kb.entry_errors
            .iter()
            .all(|e| format!("{e}").contains("symlink")),
        "{:?}",
        kb.entry_errors
    );
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB001"
            && d.severity == kb_core::Severity::Error
            && d.message.contains("symlink")),
        "expected KB001 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_content_dir_is_silent_empty() {
    // KB-R25 lock-in: a genuinely missing content dir (NotFound) stays a
    // silent empty result -- no entries, no diagnostics. Absent and
    // unreadable must not look alike.
    let dir = setup("missing-dir");
    std::fs::remove_dir_all(dir.join("knowledge")).unwrap();
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.entries.len(), 0);
    assert!(
        kb.entry_errors.is_empty(),
        "missing dir must be silent, got {:?}",
        kb.entry_errors
    );
    // The other buckets are unaffected.
    assert_eq!(kb.qa_cases.len(), 1);
    assert_eq!(kb.answers.len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn unreadable_root_is_an_io_diagnostic_not_empty() {
    // KB-R25: a metadata failure other than NotFound (here PermissionDenied
    // from a permission-stripped root) is an explicit `Io` diagnostic, not
    // a silent empty set. `symlink_metadata` on each content dir fails
    // with EACCES once the root loses its search bit, so every bucket must
    // report instead of vanishing.
    use std::os::unix::fs::PermissionsExt;
    let dir = setup("unreadable-root");
    // Capability probe (independent of the loader): if this environment
    // bypasses permission bits (e.g. running as root), chmod-based denial
    // cannot be observed here -- skip instead of asserting vacuously.
    let probe = dir.join("probe-noaccess");
    std::fs::create_dir_all(probe.join("sub")).unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o000)).unwrap();
    let bypasses_perms = std::fs::symlink_metadata(probe.join("sub")).is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&probe).unwrap();
    if bypasses_perms {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    let contract = KnowledgeContract::load(&dir.join("knowledge-contract.toml")).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let kb = KnowledgeBase::load(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(kb.entries.len(), 0);
    assert_eq!(kb.qa_cases.len(), 0);
    assert_eq!(kb.answers.len(), 0);
    for (bucket, errors) in [
        ("knowledge", &kb.entry_errors),
        ("qa", &kb.qa_errors),
        ("answers", &kb.answer_errors),
    ] {
        assert_eq!(
            errors.len(),
            1,
            "{bucket} metadata failure must be exactly one diagnostic, got {errors:?}"
        );
        assert!(
            format!("{}", errors[0]).contains("io error"),
            "{bucket} diagnostic must be an Io error, got {:?}",
            errors[0]
        );
    }
    let report = kb_core::validate::validate(&kb, &contract);
    assert!(!report.passed);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn dangling_root_symlink_is_refused_not_followed() {
    // KB-R25 lock-in: a dangling content-root symlink still hits the
    // symlink-refusal arm (`symlink_metadata` reports the link itself),
    // never the NotFound-silent path and never the Io path.
    let dir = setup("dangling-root");
    std::fs::remove_dir_all(dir.join("knowledge")).unwrap();
    symlink(&dir.join("does-not-exist"), &dir.join("knowledge"));
    let kb = KnowledgeBase::load(&dir).unwrap();
    assert_eq!(kb.entries.len(), 0, "must not load through a dangling root");
    assert_eq!(
        kb.entry_errors.len(),
        1,
        "dangling root must be a load error"
    );
    assert!(
        kb.entry_errors
            .iter()
            .all(|e| format!("{e}").contains("symlink")),
        "{:?}",
        kb.entry_errors
    );
    let report = validate(&dir);
    assert!(!report.passed);
    assert!(
        report.diagnostics.iter().any(|d| d.rule == "KB001"
            && d.severity == kb_core::Severity::Error
            && d.message.contains("symlink")),
        "expected KB001 symlink load error, got {:?}",
        report.diagnostics
    );
    std::fs::remove_dir_all(&dir).ok();
}
