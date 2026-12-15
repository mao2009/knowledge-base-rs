//! Lane A boundary tests: symlink refusal (fail closed), temp-file hygiene,
//! and bad-ID rejection.
//!
//! This lane does not touch verify / import / transition / secrets logic.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kb_store::{Kind, NewRecord, Store};

#[cfg(unix)]
use std::os::unix::fs::symlink;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-boundary-{}-{name}-{n}", std::process::id()));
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

fn init_with_record(name: &str, id: &str) -> (PathBuf, Store) {
    let root = test_root(name);
    let store = Store::init(&root).unwrap();
    store.add(new_record(id), false).unwrap();
    (root, store)
}

#[test]
fn healthy_store_passes_boundary() {
    let (root, store) = init_with_record("healthy", "KB-001");
    let fetched = store.get("KB-001").unwrap();
    assert_eq!(fetched.id, "KB-001");
    assert_eq!(store.list(&Default::default()).unwrap().len(), 1);
    assert!(store.load_index().is_ok());
    let report = store.validate().unwrap();
    assert!(report.is_ok(), "{:?}", report.errors);
    // No temp litter and the lock is released after the write.
    assert!(!root.join(".kb/lock").exists());
    assert!(no_tmp_files(&root.join(".kb")));
}

fn no_tmp_files(dir: &PathBuf) -> bool {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .all(|name| !name.starts_with(".tmp-"))
}

#[test]
fn bad_ids_are_rejected() {
    let (_root, store) = init_with_record("bad-id", "KB-001");
    for id in [
        "ab",
        "A",
        "lower",
        "has space",
        "../KB-001",
        "KB/001",
        "KB.001",
    ] {
        let err = store.get(id).unwrap_err();
        assert!(
            matches!(err, kb_store::StoreError::InvalidId(_)),
            "{id}: {err:?}"
        );
    }
    let mut input = new_record("../KB-001");
    input.id = "../KB-001".to_string();
    assert!(matches!(
        store.add(input, false).unwrap_err(),
        kb_store::StoreError::InvalidId(_)
    ));
}

#[cfg(unix)]
#[test]
fn symlinked_kb_dir_is_refused() {
    let (real_root, _real) = init_with_record("kb-link-target", "KB-001");
    let root = test_root("kb-link");
    symlink(real_root.join(".kb"), root.join(".kb")).unwrap();

    let err = Store::open(&root).unwrap_err();
    assert!(is_symlink_refusal(&err), "{err:?}");
    let err = Store::init(&root).unwrap_err();
    assert!(is_symlink_refusal(&err), "{err:?}");
}

#[cfg(unix)]
#[test]
fn symlinked_knowledge_dir_is_refused() {
    let (root, store) = init_with_record("knowledge-link", "KB-001");
    assert!(store.get("KB-001").is_ok());
    // Swap the knowledge dir for a symlink *after* opening: the live handle
    // must still refuse to operate.
    let kb = root.join(".kb");
    fs::rename(kb.join("knowledge"), kb.join("knowledge-real")).unwrap();
    symlink(kb.join("knowledge-real"), kb.join("knowledge")).unwrap();

    assert!(is_symlink_refusal(&store.get("KB-001").unwrap_err()));
    assert!(is_symlink_refusal(
        &store.list(&Default::default()).unwrap_err()
    ));
    assert!(is_symlink_refusal(&Store::open(&root).unwrap_err()));
}

#[cfg(unix)]
#[test]
fn symlinked_record_entry_fails_closed() {
    let (root, store) = init_with_record("record-link", "KB-001");
    store.add(new_record("KB-002"), false).unwrap();
    let victim = root.join(".kb/knowledge/KB-001.md");
    let target = root.join(".kb/knowledge/KB-002.md");
    fs::remove_file(&victim).unwrap();
    symlink(&target, &victim).unwrap();

    assert!(is_symlink_refusal(&store.get("KB-001").unwrap_err()));
    assert!(is_symlink_refusal(
        &store.list(&Default::default()).unwrap_err()
    ));
    assert!(is_symlink_refusal(
        &store.search(&kb_store::SearchQuery::default()).unwrap_err()
    ));
    // validate() surfaces the scan error fail-closed.
    assert!(store.validate().is_err());
}

#[cfg(unix)]
#[test]
fn symlinked_index_is_refused() {
    let (root, store) = init_with_record("index-link", "KB-001");
    let outside = root.join("outside-index.json");
    fs::write(&outside, "{\"version\":1,\"entries\":[]}\n").unwrap();
    let index_path = root.join(".kb/index.json");
    fs::remove_file(&index_path).unwrap();
    symlink(&outside, &index_path).unwrap();

    assert!(is_symlink_refusal(&store.load_index().unwrap_err()));
    assert!(is_symlink_refusal(&store.reindex().unwrap_err()));
    // Writes funnel through the index snapshot, so they fail too: the
    // canonical write succeeds, then the snapshot refresh is refused and
    // surfaces as the distinct IndexSync error (KB-R07) carrying the
    // symlink refusal as its reason.
    let err = store.add(new_record("KB-002"), false).unwrap_err();
    assert!(
        is_symlink_refusal(&err)
            || matches!(&err, kb_store::StoreError::IndexSync { reason, .. } if reason.contains("symlink")),
        "{err:?}"
    );
}

#[cfg(unix)]
#[test]
fn symlinked_lock_is_refused() {
    let (_root, store) = init_with_record("lock-link", "KB-001");
    let kb = store.kb_dir();
    let outside = kb.join("outside-lock");
    fs::write(&outside, "pid=1 time=1\n").unwrap();
    symlink(&outside, store.lock_path()).unwrap();

    let err = store.add(new_record("KB-002"), false).unwrap_err();
    assert!(is_symlink_refusal(&err), "{err:?}");
}

#[test]
fn failed_writes_leave_no_temp_files() {
    let (root, store) = init_with_record("no-tmp", "KB-001");
    let mut oversized = new_record("KB-002");
    oversized.body = "x".repeat(256 * 1024 + 1);
    let err = store.add(oversized, false).unwrap_err();
    assert!(matches!(err, kb_store::StoreError::TooLarge(_)));
    assert!(no_tmp_files(&root.join(".kb")));
    assert!(no_tmp_files(&root.join(".kb/knowledge")));
    // Successful writes clean up their temp files as well.
    store.add(new_record("KB-002"), false).unwrap();
    assert!(no_tmp_files(&root.join(".kb")));
    assert!(no_tmp_files(&root.join(".kb/knowledge")));
}

#[cfg(unix)]
fn is_symlink_refusal(err: &kb_store::StoreError) -> bool {
    matches!(err, kb_store::StoreError::InvalidPath(msg) if msg.contains("symlink"))
}
