//! Lifecycle regression samples (#4): superseded/resolved knowledge must not
//! be returned as currently effective knowledge.
//!
//! Deterministic, generic data only. Covers what kb-store already expresses
//! (default search hides superseded records, effectiveness follows dead
//! evidence) plus the replacement-cycle gap reproduced in `validate`.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{Kind, NewRecord, SearchQuery, Store, VerifyRequest};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "kb-lifecycle-store-{}-{name}-{n}",
        std::process::id()
    ));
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
        body: format!("Body of {id} about boot order."),
    }
}

fn init_store(name: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    (root, store)
}

#[test]
fn superseded_record_disappears_from_default_search() {
    let (_root, store) = init_store("supersede-search");
    store.add(new_record("KB-OLD"), false).unwrap();
    store.add(new_record("KB-NEW"), false).unwrap();
    store.supersede("KB-OLD", "KB-NEW", None).unwrap();

    let hits = store.search(&SearchQuery::default()).unwrap();
    assert!(!hits.iter().any(|h| h.id == "KB-OLD"), "{hits:?}");
    assert!(hits.iter().any(|h| h.id == "KB-NEW"), "{hits:?}");

    // Explicitly asking for terminal states still returns it: the record is
    // hidden from "currently effective" results, not deleted.
    let hits = store
        .search(&SearchQuery {
            include_superseded: true,
            ..Default::default()
        })
        .unwrap();
    assert!(hits.iter().any(|h| h.id == "KB-OLD"), "{hits:?}");
}

#[test]
fn verified_record_with_invalidated_evidence_is_not_effective() {
    let (_root, store) = init_store("dead-evidence");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-MAIN"), false).unwrap();
    store
        .verify(
            "KB-MAIN",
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
    store
        .invalidate("KB-EV", Some("retracted".to_string()), None, false)
        .unwrap();

    let main = store.get("KB-MAIN").unwrap();
    let eff = main
        .effectiveness
        .as_ref()
        .expect("verified record has assessment");
    assert!(!eff.effective, "{main:?}");
    assert!(
        eff.reason
            .as_deref()
            .unwrap_or_default()
            .contains("invalidated"),
        "{main:?}"
    );

    // Search surfaces the same assessment instead of the bare `verified` rank.
    let hits = store
        .search(&SearchQuery {
            text: "KB-MAIN".to_string(),
            ..Default::default()
        })
        .unwrap();
    let hit = hits.iter().find(|h| h.id == "KB-MAIN").expect("hit");
    assert!(!hit.effective, "{hit:?}");
    assert!(
        hit.effectiveness_reason
            .as_deref()
            .unwrap_or_default()
            .contains("invalidated"),
        "{hit:?}"
    );
}

#[test]
fn superseded_by_replacement_cycle_is_reported_by_validate() {
    let (_root, store) = init_store("superseded-by-cycle");
    store.add(new_record("KB-A"), false).unwrap();
    store.add(new_record("KB-B"), false).unwrap();
    // Each record claims the other replaces it: a cycle that makes "what is
    // currently effective" ambiguous.
    store.supersede("KB-A", "KB-B", None).unwrap();
    store.supersede("KB-B", "KB-A", None).unwrap();

    let report = store.validate().unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("superseded_by") && e.contains("cycle")),
        "{report:?}"
    );
}
