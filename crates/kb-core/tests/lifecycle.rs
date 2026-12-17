//! Lifecycle regression samples (#4): resolved or superseded knowledge must
//! never be presented as currently effective knowledge.
//!
//! These are deterministic samples over minimal, generic data. They pin the
//! lifecycle diagnostics that kb-core already expresses:
//! - a live entry referencing retired knowledge warns (KB012),
//! - a `supersedes` migration edge is exempt from that warning,
//! - a dangling `superseded_by` target fails (KB010),
//! - a `superseded_by` replacement cycle fails (KB010).

use kb_core::contract::KnowledgeContract;
use kb_core::loader::KnowledgeBase;
use std::collections::BTreeSet;
use std::path::PathBuf;

const CONTRACT: &str = r#"
schema_version = 1
[kinds.rule]
required_fields = ["summary"]
"#;

fn setup(tag: &str, entries: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kb-lifecycle-core-{}-{:?}-{}",
        std::process::id(),
        std::thread::current().id(),
        tag
    ));
    std::fs::remove_dir_all(&dir).ok();
    let knowledge = dir.join("knowledge");
    std::fs::create_dir_all(&knowledge).unwrap();
    for (name, text) in entries {
        std::fs::write(knowledge.join(name), text).unwrap();
    }
    std::fs::write(dir.join("knowledge-contract.toml"), CONTRACT).unwrap();
    dir
}

fn codes(tag: &str, entries: &[(&str, &str)]) -> BTreeSet<String> {
    let dir = setup(tag, entries);
    let kb = KnowledgeBase::load(&dir).unwrap();
    let contract = KnowledgeContract::load(&dir.join("knowledge-contract.toml")).unwrap();
    let report = kb_core::validate::validate(&kb, &contract);
    std::fs::remove_dir_all(&dir).ok();
    report.diagnostics.iter().map(|d| d.rule.clone()).collect()
}

fn entry(id: &str, status: &str, extra: &str) -> String {
    format!(
        "---\nid: {id}\nkind: rule\ntitle: {id}\nstatus: {status}\nsummary: s\n{extra}---\nBody\n"
    )
}

#[test]
fn live_rule_referencing_superseded_knowledge_warns_kb012() {
    // OLD is retired; LIVE still points at it with a non-migration edge.
    let old = entry("OLD", "superseded", "");
    let live = entry(
        "LIVE",
        "confirmed",
        "refs:\n  - { rel: relates_to, target: OLD }\n",
    );
    let c = codes("kb012-superseded", &[("old.md", &old), ("live.md", &live)]);
    assert!(c.contains("KB012"), "{c:?}");
}

#[test]
fn supersedes_migration_edge_to_retired_knowledge_does_not_warn_kb012() {
    // NEW supersedes OLD: migration is intended, so KB012 must stay silent.
    let old = entry("OLD", "superseded", "");
    let new = entry(
        "NEW",
        "confirmed",
        "refs:\n  - { rel: supersedes, target: OLD }\n",
    );
    let c = codes("kb012-exempt", &[("old.md", &old), ("new.md", &new)]);
    assert!(!c.contains("KB012"), "{c:?}");
}

#[test]
fn dangling_superseded_by_is_kb010() {
    let a = entry("A", "superseded", "superseded_by: GHOST\n");
    let c = codes("kb010-dangling-superseded-by", &[("a.md", &a)]);
    assert!(c.contains("KB010"), "{c:?}");
}

#[test]
fn superseded_by_replacement_cycle_is_kb010() {
    let a = entry("A", "superseded", "superseded_by: B\n");
    let b = entry("B", "superseded", "superseded_by: A\n");
    let c = codes("kb010-superseded-by-cycle", &[("a.md", &a), ("b.md", &b)]);
    assert!(c.contains("KB010"), "{c:?}");
}
