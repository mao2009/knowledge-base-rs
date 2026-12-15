//! Lane B (KB-R23/R24) regression tests: validate reporting driven by the
//! shared effectiveness assessment, gate agreement on ineffective grounds,
//! trust-restore effectiveness rows, and import write-failure accounting.
//!
//! Scope: KB-R23/R24 only. The read-time helper (`assess_effectiveness`,
//! KB-R11/R19..R22) is owned by the other lane and is used here as-is;
//! absolute-outcome assertions below cover only rows where the base and
//! R19..R22 semantics agree (revoked, stale pins, legacy, missing,
//! generation-normalized), while rows that differ (disputed, depth cutoff,
//! incomplete pins) are pinned as validate/reads mirror invariants, which
//! hold under both semantics.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{Kind, NewRecord, Status, Store, UpdateRequest, VerifyRequest};

#[cfg(unix)]
use std::os::unix::fs::symlink;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-r23r24-{}-{name}-{n}", std::process::id()));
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
        body: format!("Body of {id} about secure boot order."),
    }
}

fn init_store(name: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    (root, store)
}

fn verify_with(store: &Store, id: &str, evidence: &[&str]) -> kb_store::Record {
    store
        .verify(
            id,
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: evidence.iter().map(|s| s.to_string()).collect(),
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap()
}

fn effectiveness_of(record: &kb_store::Record) -> (bool, Option<String>, bool) {
    let eff = record
        .effectiveness
        .as_ref()
        .unwrap_or_else(|| panic!("record '{}' has no effectiveness", record.id));
    (eff.effective, eff.reason.clone(), eff.legacy)
}

fn record_json(store: &Store, id: &str) -> serde_json::Value {
    serde_json::to_value(store.get(id).unwrap()).unwrap()
}

fn verified_json_like(
    template: &serde_json::Value,
    id: &str,
    evidence: &[&str],
) -> serde_json::Value {
    let mut record = template.clone();
    record["id"] = serde_json::Value::String(id.to_string());
    record["evidence"] = serde_json::Value::Array(
        evidence
            .iter()
            .map(|e| serde_json::Value::String(e.to_string()))
            .collect(),
    );
    record
}

// ---------- KB-R23: validate reuses the shared effectiveness assessment ----------

#[test]
fn r23_stale_pins_warn_reverify_required_not_corrupt() {
    // KB-R23(iii): evidence content changed after verification pins the
    // record ineffective with a re-verify warning — never a corruption
    // error. Re-verifying restores validity and clears the warning.
    let (_root, store) = init_store("r23-stale-pins");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&store, "KB-TOP", &["KB-EV"]);
    assert!(store.validate().unwrap().is_ok());

    // Evidence is unverified, so its content stays editable; the edit
    // changes the content hash the pin captured.
    store
        .update(
            "KB-EV",
            UpdateRequest {
                body: Some("Rewritten evidence body.".to_string()),
                ..Default::default()
            },
            false,
        )
        .unwrap();

    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.warnings.len(), 1, "{report:?}");
    let warning = &report.warnings[0];
    assert!(warning.contains("KB-TOP"), "{warning}");
    assert!(warning.contains("changed since verification"), "{warning}");
    assert!(warning.contains("not served as valid"), "{warning}");
    assert!(warning.contains("re-verify"), "{warning}");
    assert!(!warning.contains("corrupt"), "{warning}");
    assert!(!warning.contains("legacy"), "{warning}");

    // Reads agree: ineffective with the same re-verify reason.
    let top = store.get("KB-TOP").unwrap();
    let (effective, reason, legacy) = effectiveness_of(&top);
    assert!(!effective, "{top:?}");
    assert!(!legacy, "{top:?}");
    assert!(
        reason.unwrap().contains("changed since verification"),
        "{top:?}"
    );

    // Re-verify refreshes the pins and clears the warning.
    verify_with(&store, "KB-TOP", &["KB-EV"]);
    assert!(effectiveness_of(&store.get("KB-TOP").unwrap()).0);
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.warnings.is_empty(), "{report:?}");
}

#[test]
fn r23_r24_legacy_pinless_restore_stays_effective_and_validates_clean() {
    // KB-R23(v) + KB-R24B(legacy row): a verified record predating pins
    // (pins None) restored via `--trust-verified` stays servable with the
    // legacy flag while its grounds are live, and validates clean.
    let (_root, src) = init_store("r23-legacy-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-TOP", &["KB-EV"]);
    let mut records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    for record in &mut records {
        if record["id"] == "KB-TOP" {
            record["verification"]["evidence_pins"] = serde_json::Value::Null;
        }
    }
    let payload = serde_json::to_string(&records).unwrap();

    let (_root2, store) = init_store("r23-legacy");
    let report = store.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(store.get("KB-TOP").unwrap().generation, 0);

    let top = store.get("KB-TOP").unwrap();
    let (effective, _, legacy) = effectiveness_of(&top);
    assert!(effective, "{top:?}");
    assert!(legacy, "pin-less verification must report legacy");

    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.warnings.is_empty(), "{report:?}");
}

#[test]
fn r23_missing_evidence_is_error_plus_ineffective_warning() {
    // Out-of-band file loss is an integrity error (no API deletes
    // canonical files), reported distinctly from corruption; the verified
    // citer additionally gets the ineffectiveness warning. Neither message
    // is corruption-worded and neither presents the record as valid.
    let (root, store) = init_store("r23-missing");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&store, "KB-TOP", &["KB-EV"]);
    assert!(store.validate().unwrap().is_ok());

    fs::remove_file(root.join(".kb/knowledge/KB-EV.md")).unwrap();

    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("KB-TOP") && e.contains("cites missing evidence")),
        "{report:?}"
    );
    assert!(
        report.errors.iter().all(|e| !e.contains("corrupt")),
        "{report:?}"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("KB-TOP")
            && w.contains("missing")
            && w.contains("not served as valid")),
        "{report:?}"
    );

    // Reads agree: the dependent is not served effective.
    let top = store.get("KB-TOP").unwrap();
    let (effective, reason, _) = effectiveness_of(&top);
    assert!(!effective, "{top:?}");
    assert!(reason.unwrap().contains("missing"), "{top:?}");
}

#[test]
fn r23_deep_chain_validate_mirrors_reads() {
    // KB-R23(iv): past the depth bound the grounds are unconfirmed. The
    // shared helper decides the absolute verdict (effective within the
    // bound under base semantics, ineffective past it once the R20 cutoff
    // lands); validate must mirror reads exactly either way — warned iff
    // ineffective — and must never call it corruption.
    let (_root, store) = init_store("r23-depth");
    store.add(new_record("KB-BASE"), false).unwrap();
    let mut below = "KB-BASE".to_string();
    for i in 0..40 {
        let id = format!("KB-C{i:02}");
        store.add(new_record(&id), false).unwrap();
        verify_with(&store, &id, &[below.as_str()]);
        below = id;
    }
    store.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&store, "KB-TOP", &[below.as_str()]);

    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    let top = store.get("KB-TOP").unwrap();
    assert_eq!(top.status, Status::Verified);
    let (effective, _, _) = effectiveness_of(&top);
    let warned = report.warnings.iter().any(|w| w.contains("KB-TOP"));
    assert_eq!(effective, !warned, "{report:?} {top:?}");
    if warned {
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("KB-TOP") && w.contains("depth limit, unverified beyond")),
            "{report:?}"
        );
    }
    assert!(
        report
            .errors
            .iter()
            .chain(report.warnings.iter())
            .all(|m| !m.contains("corrupt")),
        "{report:?}"
    );
}

#[test]
fn r23_index_drift_stays_error_and_says_reindex() {
    // Contract preservation: stale-index drift is an error naming reindex
    // (never re-verify), and drift never affects the servability verdict,
    // which reads canonical files only.
    let (root, store) = init_store("r23-drift");
    store.add(new_record("KB-EV"), false).unwrap();
    store.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&store, "KB-TOP", &["KB-EV"]);
    assert!(store.validate().unwrap().is_ok());

    let mut index: kb_store::Index =
        serde_json::from_str(&fs::read_to_string(root.join(".kb/index.json")).unwrap()).unwrap();
    index.entries.retain(|entry| entry.id != "KB-TOP");
    fs::write(
        root.join(".kb/index.json"),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();

    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("KB-TOP")
            && e.contains("missing from index")
            && e.contains("reindex")),
        "{report:?}"
    );
    // Servability is unaffected by snapshot drift: no warning, reads stay
    // effective, and reindex (not re-verify) recovers.
    assert!(report.warnings.is_empty(), "{report:?}");
    assert!(effectiveness_of(&store.get("KB-TOP").unwrap()).0);
    assert_eq!(store.reindex().unwrap().len(), 2);
    assert!(store.validate().unwrap().is_ok());
}

// ---------- KB-R24A: gates agree on existing-but-ineffective evidence ----------
//
// Finding (agreement, no divergence): `verify`/`re-verify` and the
// `--trust-verified` import gate both check the *direct* status of cited
// evidence (invalidated/superseded/disputed/missing refused, live
// accepted) and never the transitive/read-time verdict. Pinning happens at
// gate time; servability is decided at read time by the shared helper. So
// transitively-ineffective-but-status-live evidence is accepted by every
// gate and demoted by every read — agreement, proved below.

#[test]
fn r24a_verify_reverify_and_trust_import_agree_on_stale_pinned_evidence() {
    // MID is verified, then its evidence changes: MID stays `verified` but
    // reads ineffective (stale pins). Every gate still accepts MID as
    // grounds; every read demotes dependents of MID.
    let (_root, src) = init_store("r24a-stale-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-MID"), false).unwrap();
    verify_with(&src, "KB-MID", &["KB-EV"]);
    src.update(
        "KB-EV",
        UpdateRequest {
            body: Some("Changed after MID was pinned.".to_string()),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    assert!(!effectiveness_of(&src.get("KB-MID").unwrap()).0);

    // Gate 1 (verify): status-live evidence grounds a new verification.
    src.add(new_record("KB-MAIN"), false).unwrap();
    let main = verify_with(&src, "KB-MAIN", &["KB-MID"]);
    assert_eq!(main.status, Status::Verified);
    assert!(
        main.verification
            .as_ref()
            .expect("verify pins")
            .evidence_pins
            .as_ref()
            .expect("verify pins")
            .iter()
            .any(|pin| pin.id == "KB-MID"),
        "{main:?}"
    );
    // ...but reads demote the dependent with the transitive stale reason.
    let main = src.get("KB-MAIN").unwrap();
    let (effective, reason, _) = effectiveness_of(&main);
    assert!(!effective, "{main:?}");
    assert!(
        reason.unwrap().contains("changed since verification"),
        "{main:?}"
    );

    // Gate 2 (trust import): the same stale-pinned evidence restores fine.
    let payload = src.export_json().unwrap();
    let (_root2, dst) = init_store("r24a-stale-dst");
    let report = dst.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 3, "{report:?}");
    for id in ["KB-MID", "KB-MAIN"] {
        let record = dst.get(id).unwrap();
        assert_eq!(record.status, Status::Verified);
        let (effective, reason, _) = effectiveness_of(&record);
        assert!(!effective, "{id}: {record:?}");
        assert!(
            reason.unwrap().contains("changed since verification"),
            "{id}: {record:?}"
        );
    }
    // Validate mirrors reads: warnings (not errors) for both dependents.
    let report = dst.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.warnings.len(), 2, "{report:?}");
}

#[test]
fn r24a_reverify_refuses_revoked_and_disputed_like_fresh_verify() {
    // Re-verify runs the same evidence gate as fresh verify (the gate loop
    // precedes the re-verify branch): revoked and disputed grounds are
    // refused with the same error kinds, never silently re-pinned.
    let (_root, store) = init_store("r24a-reverify-gates");
    for (ev, main) in [("KB-EV1", "KB-MAIN1"), ("KB-EV2", "KB-MAIN2")] {
        store.add(new_record(ev), false).unwrap();
        store.add(new_record(main), false).unwrap();
        verify_with(&store, main, &[ev]);
    }
    store
        .invalidate("KB-EV1", Some("retracted".to_string()), None, false)
        .unwrap();
    store
        .dispute("KB-EV2", Some("contested".to_string()), None, false)
        .unwrap();

    let reverify = |id: &str, ev: &str| {
        store.verify(
            id,
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec![ev.to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
    };
    let err = reverify("KB-MAIN1", "KB-EV1").unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::RevokedEvidence(_)),
        "{err:?}"
    );
    let err = reverify("KB-MAIN2", "KB-EV2").unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::DisputedEvidence(_)),
        "{err:?}"
    );

    // Same kinds as a fresh verification on the same grounds.
    store.add(new_record("KB-FRESH1"), false).unwrap();
    store.add(new_record("KB-FRESH2"), false).unwrap();
    let err = reverify("KB-FRESH1", "KB-EV1").unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::RevokedEvidence(_)),
        "{err:?}"
    );
    let err = reverify("KB-FRESH2", "KB-EV2").unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::DisputedEvidence(_)),
        "{err:?}"
    );
}

#[test]
fn r24a_disputed_evidence_refused_by_both_verify_and_trust_import() {
    // Disputed grounds cannot start (or restore) a verification through
    // either gate: fresh verify refuses, and `--trust-verified` import
    // refuses the dependent while importing everything else.
    let (_root, store) = init_store("r24a-disputed-gates");
    store.add(new_record("KB-EV"), false).unwrap();
    store
        .dispute("KB-EV", Some("contested".to_string()), None, false)
        .unwrap();
    store.add(new_record("KB-TPL"), false).unwrap();
    store.add(new_record("KB-OK"), false).unwrap();
    verify_with(&store, "KB-TPL", &["KB-OK"]);
    let template = record_json(&store, "KB-TPL");

    store.add(new_record("KB-FRESH"), false).unwrap();
    let err = store
        .verify(
            "KB-FRESH",
            VerifyRequest {
                method: "lab-notebook".to_string(),
                evidence: vec!["KB-EV".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(err, kb_store::StoreError::DisputedEvidence(_)),
        "{err:?}"
    );

    let payload =
        serde_json::to_string(&vec![verified_json_like(&template, "V-DIS", &["KB-EV"])]).unwrap();
    let (_root2, dst) = init_store("r24a-disputed-dst");
    dst.add(new_record("KB-EV"), false).unwrap();
    dst.dispute("KB-EV", Some("contested".to_string()), None, false)
        .unwrap();
    let report = dst.import_json(&payload, false, true).unwrap();
    assert_eq!(report.imported, 0, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(
        report.errors[0].contains("V-DIS") && report.errors[0].contains("disputed"),
        "{report:?}"
    );
    assert!(dst.get("V-DIS").is_err());
}

// ---------- KB-R24B: trust-restore effectiveness rows ----------

#[test]
fn r24b_trust_restore_generation_normalized_stays_effective() {
    // Generation reset on import is not identity (the content hash is):
    // a healthy verified record restores effective, pin-complete, with
    // generation 0 and no warnings.
    let (_root, src) = init_store("r24b-gen-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-TOP", &["KB-EV"]);
    let payload = src.export_json().unwrap();

    let (_root2, dst) = init_store("r24b-gen");
    let report = dst.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 2, "{report:?}");

    let top = dst.get("KB-TOP").unwrap();
    assert_eq!(top.status, Status::Verified);
    assert_eq!(top.generation, 0);
    let (effective, reason, legacy) = effectiveness_of(&top);
    assert!(effective, "{top:?}");
    assert!(reason.is_none(), "{top:?}");
    assert!(!legacy, "{top:?}");

    let report = dst.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.warnings.is_empty(), "{report:?}");
}

#[test]
fn r24b_trust_restore_changed_evidence_hash_reads_ineffective_reverify() {
    // Hash-mismatch row: evidence content edited between export and import
    // keeps the importable shape (generation skew alone would stay
    // effective) but the pin no longer matches, so the restored record
    // reads ineffective with the re-verify reason and validates as warning.
    let (_root, src) = init_store("r24b-hash-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-TOP", &["KB-EV"]);
    let mut records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    for record in &mut records {
        if record["id"] == "KB-EV" {
            record["body"] = serde_json::Value::String("Edited after TOP was pinned.".to_string());
        }
    }
    let payload = serde_json::to_string(&records).unwrap();

    let (_root2, dst) = init_store("r24b-hash");
    let report = dst.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 2, "{report:?}");

    let top = dst.get("KB-TOP").unwrap();
    let (effective, reason, _) = effectiveness_of(&top);
    assert!(!effective, "{top:?}");
    assert!(
        reason.unwrap().contains("changed since verification"),
        "{top:?}"
    );

    let report = dst.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(
        report.warnings.iter().any(|w| w.contains("KB-TOP")
            && w.contains("changed since verification")
            && w.contains("re-verify")),
        "{report:?}"
    );
}

#[test]
fn r24b_trust_restore_incomplete_pins_preserved_and_reads_agree_with_validate() {
    // Incomplete-pins row: restore performs no pin-set validation (pins
    // are read-time data, so the import succeeds and the surviving pin is
    // preserved verbatim); servability is whatever the shared helper says,
    // and validate mirrors reads exactly either way.
    let (_root, src) = init_store("r24b-incomplete-src");
    src.add(new_record("KB-E1"), false).unwrap();
    src.add(new_record("KB-E2"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-TOP", &["KB-E1", "KB-E2"]);
    let mut records: Vec<serde_json::Value> =
        serde_json::from_str(&src.export_json().unwrap()).unwrap();
    for record in &mut records {
        if record["id"] == "KB-TOP" {
            let pins = record["verification"]["evidence_pins"]
                .as_array_mut()
                .unwrap();
            pins.retain(|pin| pin["id"] != "KB-E2");
        }
    }
    let payload = serde_json::to_string(&records).unwrap();

    let (_root2, dst) = init_store("r24b-incomplete");
    let report = dst.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 3, "{report:?}");

    // The surviving pin round-trips byte-identical: restore never mends
    // or invents pin data.
    let top = dst.get("KB-TOP").unwrap();
    let pins = top
        .verification
        .as_ref()
        .expect("verification preserved")
        .evidence_pins
        .as_ref()
        .expect("pins preserved");
    assert_eq!(pins.len(), 1, "{top:?}");
    assert_eq!(pins[0].id, "KB-E1", "{top:?}");

    // Mirror invariant: warned iff ineffective (holds whether the helper
    // skips absent pins or deadens on them).
    let (effective, _, _) = effectiveness_of(&top);
    let report = dst.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    let warned = report.warnings.iter().any(|w| w.contains("KB-TOP"));
    assert_eq!(effective, !warned, "{report:?} {top:?}");
}

#[test]
fn r24b_trust_restore_revoked_indirect_cascade_refuses_dependents() {
    // Revoked-indirect row (restore atomicity): a payload whose revoked
    // root fails cannot leave dependents dangling — the dependent of the
    // failed record is itself an error (scrambled order proves
    // order-independence), while the revoked root itself imports as-is.
    let (_root, src) = init_store("r24b-cascade-src");
    src.add(new_record("KB-E"), false).unwrap();
    src.add(new_record("KB-TPL"), false).unwrap();
    verify_with(&src, "KB-TPL", &["KB-E"]);
    let template = record_json(&src, "KB-TPL");

    let mut ev = verified_json_like(&template, "KB-EV", &[]);
    ev["status"] = serde_json::Value::String("invalidated".to_string());
    let mid = verified_json_like(&template, "KB-MID", &["KB-EV"]);
    let top = verified_json_like(&template, "KB-TOP", &["KB-MID"]);
    let payload = serde_json::to_value(vec![top, mid, ev]).unwrap();

    let (_root2, dst) = init_store("r24b-cascade");
    let report = dst
        .import_json(&serde_json::to_string(&payload).unwrap(), false, true)
        .unwrap();
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(report.errors.len(), 2, "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("KB-MID") && e.contains("revoked")),
        "{report:?}"
    );
    // The dependent is refused either way (the fixpoint re-check reports
    // the failed peer as unknown evidence); what matters is that no
    // dangling dependent survives, regardless of payload order.
    assert!(
        report.errors.iter().any(|e| e.contains("KB-TOP")
            && e.contains("KB-MID")
            && (e.contains("failed to import") || e.contains("does not exist"))),
        "{report:?}"
    );
    assert_eq!(dst.get("KB-EV").unwrap().status, Status::Invalidated);
    assert!(dst.get("KB-MID").is_err());
    assert!(dst.get("KB-TOP").is_err());
    // No dangling dependents survived the partial failure.
    assert!(dst.validate().unwrap().is_ok(), "{report:?}");
}

#[test]
fn r24b_trust_restore_post_restore_revocation_transitively_ineffective() {
    // Revoked-indirect row (lifecycle): a healthy triple restores
    // effective, then revoking the root deadens the chain transitively —
    // reads demote every dependent and validate warns (never errors).
    let (_root, src) = init_store("r24b-transitive-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-MID"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-MID", &["KB-EV"]);
    verify_with(&src, "KB-TOP", &["KB-MID"]);
    let payload = src.export_json().unwrap();

    let (_root2, dst) = init_store("r24b-transitive");
    let report = dst.import_json(&payload, false, true).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.imported, 3, "{report:?}");
    assert!(effectiveness_of(&dst.get("KB-TOP").unwrap()).0);
    assert!(dst.validate().unwrap().is_ok());

    dst.invalidate("KB-EV", Some("retracted".to_string()), None, false)
        .unwrap();

    for id in ["KB-MID", "KB-TOP"] {
        let record = dst.get(id).unwrap();
        assert_eq!(record.status, Status::Verified);
        let (effective, reason, _) = effectiveness_of(&record);
        assert!(!effective, "{id}: {record:?}");
        assert!(reason.unwrap().contains("invalidated"), "{id}: {record:?}");
    }
    let report = dst.validate().unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    for id in ["KB-MID", "KB-TOP"] {
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains(id) && w.contains("re-verify")),
            "{report:?}"
        );
    }
}

#[test]
fn r24b_post_restore_dispute_reads_and_validate_agree() {
    // Disputed row (lifecycle): disputing evidence after a trust restore
    // keeps validate and reads in lockstep — warned iff ineffective —
    // with no corruption wording and no presentation as valid.
    let (_root, src) = init_store("r24b-dispute-src");
    src.add(new_record("KB-EV"), false).unwrap();
    src.add(new_record("KB-TOP"), false).unwrap();
    verify_with(&src, "KB-TOP", &["KB-EV"]);

    let (_root2, dst) = init_store("r24b-dispute");
    let report = dst
        .import_json(&src.export_json().unwrap(), false, true)
        .unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert!(effectiveness_of(&dst.get("KB-TOP").unwrap()).0);

    dst.dispute("KB-EV", Some("contested".to_string()), None, false)
        .unwrap();

    let report = dst.validate().unwrap();
    let top = dst.get("KB-TOP").unwrap();
    let (effective, _, _) = effectiveness_of(&top);
    let warned = report
        .warnings
        .iter()
        .any(|w| w.contains("KB-TOP") && w.contains("KB-EV"));
    assert_eq!(effective, !warned, "{report:?} {top:?}");
    assert!(
        report
            .errors
            .iter()
            .chain(report.warnings.iter())
            .all(|m| !m.contains("corrupt")),
        "{report:?}"
    );
}

// ---------- KB-R24C: write-phase failure accounting ----------

#[cfg(unix)]
#[test]
fn r24c_import_write_failure_never_counts_unsaved_as_saved() {
    // Fault injection: a dangling symlink at the evidence canonical path
    // passes pass-1 validation (no file `exists`) but fails the pass-2
    // write (symlinks refused fail-closed). The report must count only
    // the persisted dependent as imported, list the unsaved record as an
    // error (never as saved), surface the knocked-out index refresh as a
    // distinct index error, and the dependent must read ineffective.
    //
    // NO-HOLE note: ImportReport accounting only increments `imported` on
    // a persisted canonical write (or IndexSync, which also persisted);
    // unsaved records land in `errors`; dependents citing the missing
    // grounds read ineffective via the shared helper and are flagged by
    // validate — nothing is silently lost or silently served effective.
    let (root, store) = init_store("r24c-write-fail");
    store.add(new_record("KB-OK"), false).unwrap();
    let template = record_json(&store, "KB-OK");
    let ev = verified_json_like(&template, "KB-EV", &[]);
    let mut main = verified_json_like(&template, "KB-MAIN", &["KB-EV"]);
    main["status"] = serde_json::Value::String("verified".to_string());
    // The unverified template carries no method; a verified record needs one.
    main["method"] = serde_json::Value::String("lab-notebook".to_string());
    let payload = serde_json::to_string(&vec![ev, main]).unwrap();

    // Block the evidence write with a dangling symlink (deterministic
    // without touching permissions; mirrors the index-as-directory trick).
    symlink(
        "r24c-nonexistent-target",
        root.join(".kb/knowledge/KB-EV.md"),
    )
    .unwrap();

    let report = store.import_json(&payload, false, true).unwrap();

    // Accounting: only the persisted dependent counts as imported; the
    // unsaved evidence is an error; the dependent's index refresh (which
    // scans the poisoned directory) is a distinct recoverable index error.
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.errors[0].contains("KB-EV"), "{report:?}");
    assert_eq!(report.index_errors.len(), 1, "{report:?}");
    assert!(
        report.index_errors[0].contains("KB-MAIN") && report.index_errors[0].contains("reindex"),
        "{report:?}"
    );

    // Nothing unsaved is served: the evidence has no record. Remove the
    // block and reindex first: reads scan the knowledge directory, so
    // the poisoned symlink must go before `get` can run.
    assert!(store.get("KB-EV").is_err());
    fs::remove_file(root.join(".kb/knowledge/KB-EV.md")).unwrap();
    store.reindex().unwrap();

    // The dependent reads ineffective with the missing-grounds reason —
    // never served effective despite its `verified` status.
    let dependent = store.get("KB-MAIN").unwrap();
    assert_eq!(dependent.status, Status::Verified);
    let (effective, reason, _) = effectiveness_of(&dependent);
    assert!(!effective, "{dependent:?}");
    let reason = reason.expect("dead record needs a reason");
    assert!(
        reason.contains("missing") && reason.contains("KB-EV"),
        "{dependent:?}"
    );

    // Reporting: validate flags the dangling reference (error) plus the
    // ineffectiveness (warning) — the partial import is neither silent
    // nor served valid.
    let report = store.validate().unwrap();
    assert!(!report.is_ok(), "{report:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("KB-MAIN") && e.contains("cites missing evidence")),
        "{report:?}"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("KB-MAIN") && w.contains("not served as valid")),
        "{report:?}"
    );
}
