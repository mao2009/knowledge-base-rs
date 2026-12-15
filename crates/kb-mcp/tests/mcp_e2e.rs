//! MCP end-to-end tests for `kb-mcp` (T5).
//!
//! Drives the real binary over stdio pipes: handshake, `tools/list`,
//! search/get roundtrips, filtered tools, read-only write refusal, and
//! malformed-input handling.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_root(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kb-mcp-test-{}-{name}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    kb_store::Store::init(&dir).unwrap();
    dir
}

/// A live stdio session with the `kb-mcp` binary.
struct Session {
    stdin: Option<ChildStdin>,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    next_id: u64,
    child: Child,
}

impl Session {
    fn spawn(root: &PathBuf, read_only: bool) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_kb-mcp"));
        cmd.arg("--root")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if read_only {
            cmd.arg("--read-only");
        }
        let mut child = cmd.spawn().expect("spawn kb-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let mut session = Self {
            stdin: Some(stdin),
            lines: BufReader::new(stdout).lines(),
            next_id: 1,
            child,
        };
        // MCP handshake: initialize -> response, initialized -> no response.
        let init = session.request("initialize", json!({"protocolVersion": "2024-11-05"}));
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        session.notify("notifications/initialized", json!({}));
        session
    }

    fn send_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin closed");
        stdin.write_all(line.as_bytes()).expect("write stdin");
        stdin.write_all(b"\n").expect("write newline");
        stdin.flush().expect("flush stdin");
    }

    fn recv(&mut self) -> Value {
        let line = self
            .lines
            .next()
            .expect("server closed stdout")
            .expect("read stdout");
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        let response = self.recv();
        assert_eq!(
            response.get("id"),
            Some(&json!(id)),
            "id mismatch: {response}"
        );
        response
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send_raw(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    /// Call one tool; panics on JSON-RPC error, returns the MCP result.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert!(
            response.get("error").is_none(),
            "tools/call {tool} JSON-RPC error: {response}"
        );
        response.get("result").cloned().expect("missing result")
    }

    /// Decode the single text payload of an MCP tool result.
    fn text(result: &Value) -> Value {
        let text = result
            .get("content")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .expect("missing content text");
        serde_json::from_str(text).unwrap_or_else(|_| panic!("payload not JSON: {text}"))
    }

    fn close(mut self) {
        // Closing stdin lets the server observe EOF and exit.
        self.stdin.take();
        let _ = self.child.wait();
    }
}

fn seed(store: &kb_store::Store) {
    use kb_store::{Kind, NewRecord};
    let record = |id: &str, kind: Kind, title: &str, project: &str, body: &str| NewRecord {
        id: id.to_string(),
        kind,
        title: title.to_string(),
        project: project.to_string(),
        tags: Vec::new(),
        sources: Vec::new(),
        issues: Vec::new(),
        prs: Vec::new(),
        commits: Vec::new(),
        related: Vec::new(),
        body: body.to_string(),
    };
    store
        .add(
            record(
                "KB-T5-ONE",
                Kind::Fact,
                "Recovery key phrase",
                "demo",
                "the recovery key phrase unlocks the vault",
            ),
            false,
        )
        .unwrap();
    store
        .add(
            record(
                "KB-T5-TWO",
                Kind::Failure,
                "Vault outage",
                "demo",
                "postmortem of the vault outage",
            ),
            false,
        )
        .unwrap();
}

#[test]
fn tools_list_returns_nine_tools() {
    let root = test_root("list");
    let mut session = Session::spawn(&root, false);
    let response = session.request("tools/list", json!({}));
    let tools = response
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .expect("missing tools array");
    let mut names: Vec<&str> = tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "add_knowledge",
            "get_knowledge",
            "get_known_failures",
            "get_project_context",
            "get_related_knowledge",
            "get_verified_decisions",
            "list_knowledge",
            "search_knowledge",
            "update_knowledge",
        ]
    );
    for tool in tools {
        assert!(tool.get("description").is_some(), "no description: {tool}");
        assert!(tool.get("inputSchema").is_some(), "no inputSchema: {tool}");
    }
    session.close();
}

#[test]
fn search_get_roundtrip() {
    let root = test_root("roundtrip");
    let store = kb_store::Store::open(&root).unwrap();
    seed(&store);
    let mut session = Session::spawn(&root, false);

    let get = session.call("get_knowledge", json!({"id": "KB-T5-ONE"}));
    assert_eq!(
        Session::text(&get).get("title"),
        Some(&json!("Recovery key phrase"))
    );

    let search = session.call("search_knowledge", json!({"query": "recovery key"}));
    let hits = Session::text(&search);
    let ids: Vec<&str> = hits
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h.get("id").and_then(Value::as_str))
        .collect();
    assert!(ids.contains(&"KB-T5-ONE"), "missing hit: {hits}");

    let list = session.call("list_knowledge", json!({}));
    assert_eq!(Session::text(&list).as_array().unwrap().len(), 2);

    let added = session.call(
        "add_knowledge",
        json!({"id": "KB-T5-NEW", "kind": "fact", "title": "Added over MCP",
               "project": "demo", "body": "added via tools/call"}),
    );
    assert_eq!(Session::text(&added).get("id"), Some(&json!("KB-T5-NEW")));

    let updated = session.call(
        "update_knowledge",
        json!({"id": "KB-T5-NEW", "title": "Renamed over MCP"}),
    );
    assert_eq!(
        Session::text(&updated).get("title"),
        Some(&json!("Renamed over MCP"))
    );
    assert_eq!(Session::text(&updated).get("generation"), Some(&json!(1)));

    // Store-level failure surfaces as an MCP isError result, not a crash.
    let missing = session.call("get_knowledge", json!({"id": "KB-T5-NOPE"}));
    assert_eq!(missing.get("isError"), Some(&json!(true)));
    session.close();
}

#[test]
fn related_and_filtered_tools() {
    let root = test_root("filters");
    let store = kb_store::Store::open(&root).unwrap();
    seed(&store);
    use kb_store::{Kind, NewRecord};
    let base = |id: &str, kind: Kind, project: &str| NewRecord {
        id: id.to_string(),
        kind,
        title: format!("title {id}"),
        project: project.to_string(),
        tags: Vec::new(),
        sources: Vec::new(),
        issues: Vec::new(),
        prs: Vec::new(),
        commits: Vec::new(),
        related: Vec::new(),
        body: format!("body {id}"),
    };
    store
        .add(base("KB-T5-EV", Kind::Fact, "demo"), false)
        .unwrap();
    store
        .add(
            NewRecord {
                related: vec!["KB-T5-ONE".to_string()],
                ..base("KB-T5-LINK", Kind::Observation, "demo")
            },
            false,
        )
        .unwrap();
    store
        .add(base("KB-T5-DEC", Kind::Decision, "demo"), false)
        .unwrap();
    store
        .verify(
            "KB-T5-DEC",
            kb_store::VerifyRequest {
                method: "review-board".to_string(),
                evidence: vec!["KB-T5-EV".to_string()],
                verifier: None,
                note: None,
                if_generation: None,
                allow_secrets: false,
            },
        )
        .unwrap();
    let mut session = Session::spawn(&root, false);

    let related = session.call("get_related_knowledge", json!({"id": "KB-T5-ONE"}));
    let payload = Session::text(&related);
    let referencing: Vec<&str> = payload
        .get("referencing")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect();
    assert!(
        referencing.contains(&"KB-T5-LINK"),
        "referencing: {payload}"
    );

    let failures = session.call("get_known_failures", json!({}));
    let failures_value = Session::text(&failures);
    let failure_ids: Vec<&str> = failures_value
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect();
    assert!(
        failure_ids.contains(&"KB-T5-TWO"),
        "failures: {failure_ids:?}"
    );
    assert!(!failure_ids.contains(&"KB-T5-ONE"), "non-failure leaked");

    let decisions = session.call("get_verified_decisions", json!({}));
    let decisions_value = Session::text(&decisions);
    let decision_ids: Vec<&str> = decisions_value
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(decision_ids, vec!["KB-T5-DEC"]);

    // Project filter on the failure/decision tools.
    let scoped = session.call("get_known_failures", json!({"project": "other"}));
    assert!(Session::text(&scoped).as_array().unwrap().is_empty());

    let context = session.call("get_project_context", json!({"project": "demo"}));
    let context = Session::text(&context);
    assert_eq!(context.get("project"), Some(&json!("demo")));
    let summaries = context.get("records").and_then(Value::as_array).unwrap();
    assert!(summaries.len() >= 5, "context: {context}");
    for summary in summaries {
        assert!(summary.get("id").is_some());
        assert!(summary.get("title").is_some());
        assert!(summary.get("kind").is_some());
        assert!(summary.get("status").is_some());
    }
    session.close();
}

#[test]
fn read_only_refuses_writes() {
    let root = test_root("readonly");
    let store = kb_store::Store::open(&root).unwrap();
    seed(&store);
    let mut session = Session::spawn(&root, true);

    // Reads still work.
    let get = session.call("get_knowledge", json!({"id": "KB-T5-ONE"}));
    assert_eq!(Session::text(&get).get("id"), Some(&json!("KB-T5-ONE")));

    for tool in ["add_knowledge", "update_knowledge"] {
        let arguments = if tool == "add_knowledge" {
            json!({"id": "KB-T5-RO", "kind": "fact", "title": "nope", "project": "demo"})
        } else {
            json!({"id": "KB-T5-ONE", "title": "nope"})
        };
        let response = session.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let err = response.get("error").expect("expected JSON-RPC error");
        assert_eq!(
            err.get("code"),
            Some(&json!(-32602)),
            "wrong code: {response}"
        );
    }
    session.close();
}

#[test]
fn malformed_input_handling() {
    let root = test_root("malformed");
    let mut session = Session::spawn(&root, false);

    // Not JSON at all -> Parse error with null id.
    session.send_raw("this is not json");
    let response = session.recv();
    assert_eq!(response.get("id"), Some(&Value::Null));
    assert_eq!(
        response.get("error").and_then(|e| e.get("code")),
        Some(&json!(-32700))
    );

    // Unknown method -> Method not found.
    let response = session.request("tools/bogus", json!({}));
    assert_eq!(
        response.get("error").and_then(|e| e.get("code")),
        Some(&json!(-32601))
    );

    // Missing required tool arg -> Invalid params.
    let response = session.request(
        "tools/call",
        json!({"name": "get_knowledge", "arguments": {}}),
    );
    assert_eq!(
        response.get("error").and_then(|e| e.get("code")),
        Some(&json!(-32602))
    );

    // Unknown tool name -> Invalid params.
    let response = session.request(
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    );
    assert_eq!(
        response.get("error").and_then(|e| e.get("code")),
        Some(&json!(-32602))
    );

    // Notifications (no id) get no response: the next line read must be
    // the response to the request that follows them.
    session.notify("tools/list", json!({}));
    session.notify("notifications/initialized", json!({}));
    let response = session.request("tools/list", json!({}));
    assert!(response.get("result").is_some());
    session.close();
}

#[test]
fn verified_decisions_excludes_dead_evidence() {
    // KB-R11 (MCP surface): get_verified_decisions must not serve verified
    // records whose evidence is dead; get_knowledge still returns them with
    // the dead-evidence reason attached.
    use kb_store::{Kind, NewRecord};
    let root = test_root("dead-evidence");
    let store = kb_store::Store::open(&root).unwrap();
    let record = |id: &str, kind: Kind, body: &str| NewRecord {
        id: id.to_string(),
        kind,
        title: format!("title {id}"),
        project: "demo".to_string(),
        tags: Vec::new(),
        sources: Vec::new(),
        issues: Vec::new(),
        prs: Vec::new(),
        commits: Vec::new(),
        related: Vec::new(),
        body: body.to_string(),
    };
    for (id, kind) in [
        ("KB-D-EV-LIVE", Kind::Fact),
        ("KB-D-EV-DEAD", Kind::Fact),
        ("KB-D-LIVE", Kind::Decision),
        ("KB-D-DEAD", Kind::Decision),
    ] {
        store
            .add(record(id, kind, "shared decision context"), false)
            .unwrap();
    }
    let verify = |store: &kb_store::Store, id: &str, evidence: &str| {
        store
            .verify(
                id,
                kb_store::VerifyRequest {
                    method: "design-review".to_string(),
                    evidence: vec![evidence.to_string()],
                    verifier: None,
                    note: None,
                    if_generation: None,
                    allow_secrets: false,
                },
            )
            .unwrap()
    };
    verify(&store, "KB-D-LIVE", "KB-D-EV-LIVE");
    verify(&store, "KB-D-DEAD", "KB-D-EV-DEAD");
    store
        .invalidate("KB-D-EV-DEAD", Some("retracted".to_string()), None, false)
        .unwrap();

    let mut session = Session::spawn(&root, false);
    let decisions = session.call("get_verified_decisions", json!({}));
    let decisions_value = Session::text(&decisions);
    let ids: Vec<&str> = decisions_value
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(
        ids,
        vec!["KB-D-LIVE"],
        "dead-evidence decision leaked: {ids:?}"
    );

    // The excluded record is still reachable by ID, flagged ineffective
    // with the dead-evidence reason (additive fields only).
    let dead = session.call("get_knowledge", json!({"id": "KB-D-DEAD"}));
    let dead = Session::text(&dead);
    assert_eq!(dead.get("status"), Some(&json!("verified")));
    let effectiveness = dead.get("effectiveness").expect("missing effectiveness");
    assert_eq!(effectiveness.get("effective"), Some(&json!(false)));
    let reason = effectiveness.get("reason").and_then(Value::as_str).unwrap();
    assert!(reason.contains("KB-D-EV-DEAD"), "{reason}");

    // search_knowledge demotes and flags the dead record the same way.
    let search = session.call("search_knowledge", json!({"query": "shared decision"}));
    let items = Session::text(&search);
    let items = items.as_array().unwrap();
    let flagged = items
        .iter()
        .find(|h| h.get("id") == Some(&json!("KB-D-DEAD")))
        .expect("dead record missing from search");
    assert_eq!(flagged.get("effective"), Some(&json!(false)));
    assert!(
        flagged
            .get("effectiveness_reason")
            .and_then(Value::as_str)
            .is_some_and(|r| r.contains("KB-D-EV-DEAD")),
        "{flagged}"
    );
    session.close();
}
