//! Negative fixtures: each diagnostic rule KB001–KB014 must fire on a
//! crafted violation and the clean baseline must pass.

use kb_core::contract::KnowledgeContract;
use kb_core::loader::KnowledgeBase;
use std::collections::BTreeSet;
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

fn setup(
    tag: &str,
    entries: &[(&str, &str)],
    qa: &[(&str, &str)],
    answers: &[(&str, &str)],
) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kb-neg-{}-{:?}-{}",
        std::process::id(),
        std::thread::current().id(),
        tag
    ));
    std::fs::remove_dir_all(&dir).ok();
    for (sub, files) in [("knowledge", entries), ("qa", qa), ("answers", answers)] {
        let d = dir.join(sub);
        std::fs::create_dir_all(&d).unwrap();
        for (name, text) in files {
            std::fs::write(d.join(name), text).unwrap();
        }
    }
    std::fs::write(dir.join("knowledge-contract.toml"), CONTRACT).unwrap();
    dir
}

fn codes(
    tag: &str,
    entries: &[(&str, &str)],
    qa: &[(&str, &str)],
    answers: &[(&str, &str)],
) -> BTreeSet<String> {
    full_report(tag, entries, qa, answers)
        .diagnostics
        .iter()
        .map(|d| d.rule.clone())
        .collect()
}

fn full_report(
    tag: &str,
    entries: &[(&str, &str)],
    qa: &[(&str, &str)],
    answers: &[(&str, &str)],
) -> kb_core::ValidationReport {
    let dir = setup(tag, entries, qa, answers);
    let kb = KnowledgeBase::load(&dir).unwrap();
    let contract = KnowledgeContract::load(&dir.join("knowledge-contract.toml")).unwrap();
    let report = kb_core::validate::validate(&kb, &contract);
    std::fs::remove_dir_all(&dir).ok();
    report
}

const QA_ONE: &str = "id: QA-1\nquestion: q?\nrequired_evidence: [RULE-1]\nrequired_concepts: []\nallow_speculation: false\n";

const ANSWER_ONE: &str =
    "qa_id: QA-1\nevidence_cited: [RULE-1]\nclaims_confirmed: false\nnote: ok\n";

fn good_spec(id: &str) -> String {
    format!(
        "---\nid: {id}\nkind: spec\ntitle: T\nstatus: confirmed\nsummary: s\nrationale: r\nconditions: c\ntransitions: [\"a -> b\"]\nevidence: [RULE-1]\ntests: [T-1]\nimpls: [\"src/x.rs\"]\n---\nB\n"
    )
}

const RULE: &str = "---\nid: RULE-1\nkind: rule\ntitle: R\nstatus: confirmed\nsummary: s\n---\nB\n";

#[test]
fn kb001_missing_fields_and_unknown_vocab() {
    let c = codes(
        "kb001",
        &[(
            "a.md",
            "---\nkind: mystery\nstatus: weird\nrefs:\n  - { rel: frobnicate, target: X }\n---\nB\n",
        )],
        &[],
        &[],
    );
    assert!(c.contains("KB001"), "{c:?}");
}

#[test]
fn kb002_kb004_kb005_kb007_kb014_fire_together() {
    let c = codes(
        "kb247",
        &[(
            "a.md",
            "---\nid: SPEC-1\nkind: spec\ntitle: T\nstatus: draft\n---\nB\n",
        )],
        &[],
        &[],
    );
    for want in ["KB002", "KB004", "KB005", "KB007", "KB014"] {
        assert!(c.contains(want), "{want} missing in {c:?}");
    }
}

#[test]
fn kb003_explicit_contradiction() {
    let c = codes(
        "kb003",
        &[
            (
                "a.md",
                "---\nid: A\nkind: rule\ntitle: A\nstatus: confirmed\nsummary: s\nrefs:\n  - { rel: contradicts, target: B }\n---\nB\n",
            ),
            ("b.md", "---\nid: B\nkind: rule\ntitle: B\nstatus: confirmed\nsummary: s\n---\nB\n"),
        ],
        &[],
        &[],
    );
    assert!(c.contains("KB003"), "{c:?}");
}

#[test]
fn kb006_undefined_concept() {
    let mut spec = good_spec("SPEC-1");
    spec = spec.replace(
        "impls: [\"src/x.rs\"]",
        "impls: [\"src/x.rs\"]\nconcepts: [未定義語]",
    );
    let c = codes("kb006", &[("a.md", &spec), ("r.md", RULE)], &[], &[]);
    assert!(c.contains("KB006"), "{c:?}");
}

#[test]
fn kb008_confirmed_citing_uncertain() {
    let mut spec = good_spec("SPEC-1");
    spec = spec.replace("evidence: [RULE-1]", "evidence: [U-1]");
    let c = codes(
        "kb008",
        &[
            ("a.md", &spec),
            ("u.md", "---\nid: U-1\nkind: rule\ntitle: U\nstatus: uncertain\nsummary: s\nopen_questions: [\"q\"]\n---\nB\n"),
        ],
        &[],
        &[],
    );
    assert!(c.contains("KB008"), "{c:?}");
}

#[test]
fn kb009_qa_requires_ghost_evidence() {
    let c = codes(
        "kb009",
        &[("r.md", RULE)],
        &[(
            "q.yaml",
            "id: QA-1\nquestion: q?\nrequired_evidence: [GHOST]\nrequired_concepts: []\nallow_speculation: false\n",
        )],
        &[],
    );
    assert!(c.contains("KB009"), "{c:?}");
}

#[test]
fn kb010_invalid_ref_and_cycle() {
    let dangling = codes(
        "kb010a",
        &[(
            "a.md",
            "---\nid: A\nkind: rule\ntitle: A\nstatus: confirmed\nsummary: s\nrefs:\n  - { rel: requires, target: GHOST }\n---\nB\n",
        )],
        &[],
        &[],
    );
    assert!(dangling.contains("KB010"), "{dangling:?}");

    let cyclic = codes(
        "kb010b",
        &[
            (
                "a.md",
                "---\nid: A\nkind: rule\ntitle: A\nstatus: confirmed\nsummary: s\nrefs:\n  - { rel: requires, target: B }\n---\nB\n",
            ),
            (
                "b.md",
                "---\nid: B\nkind: rule\ntitle: B\nstatus: confirmed\nsummary: s\nrefs:\n  - { rel: requires, target: A }\n---\nB\n",
            ),
        ],
        &[],
        &[],
    );
    assert!(cyclic.contains("KB010"), "{cyclic:?}");
}

#[test]
fn kb011_duplicate_id() {
    let c = codes(
        "kb011",
        &[
            (
                "a.md",
                "---\nid: DUP\nkind: rule\ntitle: A\nstatus: draft\nsummary: s\n---\nB\n",
            ),
            (
                "b.md",
                "---\nid: DUP\nkind: rule\ntitle: B\nstatus: draft\nsummary: s\n---\nB\n",
            ),
        ],
        &[],
        &[],
    );
    assert!(c.contains("KB011"), "{c:?}");
}

#[test]
fn kb012_reference_to_retired() {
    let c = codes(
        "kb012",
        &[
            (
                "a.md",
                "---\nid: A\nkind: rule\ntitle: A\nstatus: confirmed\nsummary: s\nrefs:\n  - { rel: relates_to, target: OLD }\n---\nB\n",
            ),
            ("o.md", "---\nid: OLD\nkind: rule\ntitle: O\nstatus: deprecated\nsummary: s\n---\nB\n"),
        ],
        &[],
        &[],
    );
    assert!(c.contains("KB012"), "{c:?}");
}

#[test]
fn kb013_unfounded_answer_and_kb009_missing_coverage() {
    // Unknown cited id -> KB013; missing required coverage -> KB009.
    let c = codes(
        "kb013",
        &[("r.md", RULE)],
        &[(
            "q.yaml",
            "id: QA-1\nquestion: q?\nrequired_evidence: [RULE-1]\nrequired_concepts: []\nallow_speculation: false\n",
        )],
        &[(
            "a.yaml",
            "qa_id: QA-1\nevidence_cited: [GHOST]\nclaims_confirmed: true\nnote: x\n",
        )],
    );
    assert!(c.contains("KB013"), "{c:?}");
    assert!(c.contains("KB009"), "{c:?}");
}

#[test]
fn kb013_certainty_on_retired_evidence() {
    let c = codes(
        "kb013ret",
        &[
            ("r.md", RULE),
            ("o.md", "---\nid: OLD\nkind: rule\ntitle: O\nstatus: deprecated\nsummary: s\n---\nB\n"),
        ],
        &[(
            "q.yaml",
            "id: QA-1\nquestion: q?\nrequired_evidence: [RULE-1]\nrequired_concepts: []\nallow_speculation: false\n",
        )],
        &[(
            "a.yaml",
            "qa_id: QA-1\nevidence_cited: [RULE-1, OLD]\nclaims_confirmed: true\nnote: x\n",
        )],
    );
    assert!(c.contains("KB013"), "{c:?}");
}

#[test]
fn kb009_qa_without_any_answer_is_error() {
    // A QA case with zero recorded answers must fail (exit 1), not pass
    // silently: otherwise the regression contract guards nothing.
    let r = full_report("kb009noans", &[("r.md", RULE)], &[("q.yaml", QA_ONE)], &[]);
    assert!(!r.passed, "uncovered QA must fail validation");
    assert!(
        r.diagnostics.iter().any(|d| d.rule == "KB009"
            && d.severity == kb_core::Severity::Error
            && d.message.contains("no recorded answer")),
        "expected KB009 no-recorded-answer error, got {:?}",
        r.diagnostics
    );
}

#[test]
fn kb009_partial_coverage_reports_only_uncovered_case() {
    // Two QA cases, answer only for QA-1: QA-2 must fail, QA-1 must not.
    let r = full_report(
        "kb009partial",
        &[("r.md", RULE)],
        &[
            ("q1.yaml", QA_ONE),
            (
                "q2.yaml",
                "id: QA-2\nquestion: q2?\nrequired_evidence: [RULE-1]\nrequired_concepts: []\nallow_speculation: false\n",
            ),
        ],
        &[("a1.yaml", ANSWER_ONE)],
    );
    assert!(!r.passed);
    assert!(
        r.diagnostics
            .iter()
            .any(|d| d.rule == "KB009" && d.entry == "QA-2"),
        "expected KB009 for QA-2, got {:?}",
        r.diagnostics
    );
    assert!(
        !r.diagnostics.iter().any(|d| d.rule == "KB009"
            && d.entry == "QA-1"
            && d.message.contains("no recorded answer")),
        "covered QA-1 must not be flagged, got {:?}",
        r.diagnostics
    );
}

#[test]
fn duplicate_answers_are_each_checked_independently() {
    // Two valid answers for one QA case: no diagnostics (duplicates are
    // sane only because every answer is checked on its own).
    let c = codes(
        "dupok",
        &[("r.md", RULE)],
        &[("q.yaml", QA_ONE)],
        &[("a1.yaml", ANSWER_ONE), ("a2.yaml", ANSWER_ONE)],
    );
    assert!(c.is_empty(), "{c:?}");

    // One good + one omitting required evidence: the bad duplicate fails.
    let c = codes(
        "dupbad",
        &[("r.md", RULE)],
        &[("q.yaml", QA_ONE)],
        &[
            ("a1.yaml", ANSWER_ONE),
            (
                "a2.yaml",
                "qa_id: QA-1\nevidence_cited: []\nclaims_confirmed: false\nnote: bad\n",
            ),
        ],
    );
    assert!(c.contains("KB009"), "{c:?}");
}

#[test]
fn clean_baseline_passes() {
    let spec = good_spec("SPEC-1");
    let c = codes("clean", &[("s.md", &spec), ("r.md", RULE)], &[], &[]);
    assert!(c.is_empty(), "{c:?}");
}
