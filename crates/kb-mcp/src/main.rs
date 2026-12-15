//! `kb-mcp`: stdio JSON-RPC 2.0 server speaking MCP for the kb knowledge store.
//!
//! Transport: one JSON-RPC message per line on stdin, one JSON response per
//! line on stdout. Supported methods:
//! - `initialize` → server capabilities (`{ "tools": {} }`)
//! - `notifications/initialized` (and any `notifications/*`) → absorbed,
//!   never answered
//! - `tools/list` → the 9 knowledge tools
//! - `tools/call` → run one tool against [`kb_store::Store`]
//!
//! Unknown methods answer JSON-RPC *Method not found* (`-32601`); unparsable
//! lines answer *Parse error* (`-32700`, `id: null`); structurally invalid
//! messages answer *Invalid Request* (`-32600`). Messages without an `id`
//! are notifications and never receive a response.
//!
//! Record bodies are quote-only display data: this server only reads/writes
//! canonical files under `<root>/.kb` through the store API and never
//! executes shell commands or touches files outside the store root.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use clap::Parser;
use kb_store::{Kind, ListFilter, NewRecord, SearchQuery, Status, Store, UpdateRequest};
use serde_json::{Map, Value};

/// MCP stdio server for the kb knowledge store.
#[derive(Debug, Parser)]
#[command(name = "kb-mcp", version, about = "MCP stdio server for the kb store")]
struct Args {
    /// Store root (directory containing `.kb`).
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
    /// Refuse the write tools (`add_knowledge`, `update_knowledge`).
    #[arg(long, global = true, default_value_t = false)]
    read_only: bool,
}

/// Server configuration shared by every request on this connection.
#[derive(Debug, Clone)]
struct Server {
    root: PathBuf,
    read_only: bool,
}

impl Server {
    fn open_store(&self) -> Result<Store, String> {
        Store::open(&self.root).map_err(|err| format!("cannot open store: {err}"))
    }

    /// Dispatch one parsed JSON-RPC message. `None` means "notification:
    /// send no response".
    fn handle(&self, msg: &Value) -> Option<Value> {
        let obj = match msg.as_object() {
            Some(obj) => obj,
            None => return Some(invalid_request_null()),
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return id_of(obj).map(invalid_request);
        }
        let method = match obj.get("method").and_then(Value::as_str) {
            Some(method) => method,
            None => return id_of(obj).map(invalid_request),
        };
        // Notifications carry no `id` and never get a response.
        let id = id_of(obj)?;
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(handle_initialize()),
            "tools/list" => Ok(handle_list()),
            "tools/call" => self.handle_call(&params).map_err(Error::params),
            _ if method.starts_with("notifications/") => return None,
            _ => return Some(method_not_found(&id, method)),
        };
        Some(match result {
            Ok(result) => success(&id, result),
            Err(err) => error(&id, err.code, &err.message),
        })
    }

    /// Run `tools/call`. `Err(Error)` is a JSON-RPC error; tool-level
    /// failures (unknown ID, conflicts, frozen records, ...) become an
    /// MCP `isError` result instead.
    fn handle_call(&self, params: &Value) -> Result<Value, String> {
        let obj = params
            .as_object()
            .ok_or_else(|| "params must be an object".to_string())?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required param 'name'".to_string())?;
        let args = obj.get("arguments").cloned().unwrap_or(Value::Null);
        let args_obj: Map<String, Value> = match &args {
            Value::Null => Map::new(),
            Value::Object(map) => map.clone(),
            _ => return Err("'arguments' must be an object".to_string()),
        };
        if self.read_only && (name == "add_knowledge" || name == "update_knowledge") {
            return Err(format!("tool '{name}' is disabled in --read-only mode"));
        }
        match name {
            "search_knowledge" => tool_search(&self.open_store()?, &args_obj),
            "get_knowledge" => tool_get(&self.open_store()?, &args_obj),
            "list_knowledge" => tool_list(&self.open_store()?, &args_obj),
            "add_knowledge" => tool_add(&self.open_store()?, &args_obj),
            "update_knowledge" => tool_update(&self.open_store()?, &args_obj),
            "get_related_knowledge" => tool_related(&self.open_store()?, &args_obj),
            "get_project_context" => tool_project_context(&self.open_store()?, &args_obj),
            "get_known_failures" => tool_known_failures(&self.open_store()?, &args_obj),
            "get_verified_decisions" => tool_verified_decisions(&self.open_store()?, &args_obj),
            _ => Err(format!("unknown tool '{name}'")),
        }
    }
}

/// A JSON-RPC error with its numeric code.
struct Error {
    code: i64,
    message: String,
}

impl Error {
    fn params(message: String) -> Self {
        Self {
            code: -32602,
            message,
        }
    }
}

fn main() {
    let args = Args::parse();
    let server = Server {
        root: args.root,
        read_only: args.read_only,
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => server.handle(&msg),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            let mut out = serde_json::to_string(&response).unwrap_or_else(|_| {
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal error"}}"#.to_string()
            });
            out.push('\n');
            if stdout.write_all(out.as_bytes()).is_err() {
                break;
            }
            let _ = stdout.flush();
        }
    }
}

/// Extract the request `id`, treating missing/null as "notification".
fn id_of(obj: &Map<String, Value>) -> Option<Value> {
    match obj.get("id") {
        None | Some(Value::Null) => None,
        Some(id) => Some(id.clone()),
    }
}

fn success(id: &Value, result: Value) -> Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn invalid_request(id: Value) -> Value {
    error(&id, -32600, "Invalid Request")
}

fn invalid_request_null() -> Value {
    error(&Value::Null, -32600, "Invalid Request")
}

fn method_not_found(id: &Value, method: &str) -> Value {
    error(id, -32601, &format!("Method not found: '{method}'"))
}

fn handle_initialize() -> Value {
    serde_json::json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "kb-mcp", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// Wrap `payload` as an MCP `tools/call` text result.
fn tool_ok(payload: &Value) -> Value {
    serde_json::json!({
        "content": [{"type": "text", "text": payload.to_string()}],
    })
}

/// Wrap a store failure as an MCP `isError` result (still a JSON-RPC
/// success so MCP clients surface it as a tool error).
fn tool_err(message: impl Into<String>) -> Value {
    serde_json::json!({
        "content": [{"type": "text", "text": format!("Error: {}", message.into())}],
        "isError": true,
    })
}

fn handle_list() -> Value {
    serde_json::json!({"tools": tool_definitions()})
}

fn tool_definitions() -> Vec<Value> {
    vec![
        tool_def(
            "search_knowledge",
            "Substring search over knowledge records (verified ranks first).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Case-insensitive substring over title, body and tags."},
                    "kind": {"type": "string", "description": "Record kind filter (snake_case)."},
                    "status": {"type": "string", "description": "Status filter (snake_case)."},
                    "project": {"type": "string"},
                    "tag": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
            }),
        ),
        tool_def(
            "get_knowledge",
            "Read one knowledge record by ID (body is quote-only text).",
            serde_json::json!({
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
            }),
        ),
        tool_def(
            "list_knowledge",
            "List records with optional kind/status/project/tag filters.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string"},
                    "status": {"type": "string"},
                    "project": {"type": "string"},
                    "tag": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
            }),
        ),
        tool_def(
            "add_knowledge",
            "Add a new record (starts unverified at generation 0; refused in --read-only mode).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "kind": {"type": "string"},
                    "title": {"type": "string"},
                    "project": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "sources": {"type": "array", "items": {"type": "string"}},
                    "related": {"type": "array", "items": {"type": "string"}},
                    "body": {"type": "string"}
                },
                "required": ["id", "kind", "title"],
            }),
        ),
        tool_def(
            "update_knowledge",
            "Edit content fields of a live record (refused on frozen statuses and in --read-only mode).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "title": {"type": "string"},
                    "body": {"type": "string"},
                    "project": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "sources": {"type": "array", "items": {"type": "string"}},
                    "related": {"type": "array", "items": {"type": "string"}},
                    "if_generation": {"type": "integer", "minimum": 0}
                },
                "required": ["id"],
            }),
        ),
        tool_def(
            "get_related_knowledge",
            "Fetch a record plus its related, evidence and referencing entries.",
            serde_json::json!({
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
            }),
        ),
        tool_def(
            "get_project_context",
            "Project-filtered summary list (id, title, kind, status) for one project.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
                "required": ["project"],
            }),
        ),
        tool_def(
            "get_known_failures",
            "List records of kind failure, optionally filtered by project.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
            }),
        ),
        tool_def(
            "get_verified_decisions",
            "List records of kind decision with status verified, optionally filtered by project.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
            }),
        ),
    ]
}

fn tool_def(name: &str, description: &str, input_schema: Value) -> Value {
    serde_json::json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

fn tool_search(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let mut kinds = Vec::new();
    if let Some(kind) = opt_string(args, "kind") {
        kinds.push(parse_kind(&kind)?);
    }
    let mut statuses = Vec::new();
    if let Some(status) = opt_string(args, "status") {
        statuses.push(parse_status(&status)?);
    }
    let mut tags = Vec::new();
    if let Some(tag) = opt_string(args, "tag") {
        tags.push(tag);
    }
    let query = SearchQuery {
        text: opt_string(args, "query").unwrap_or_default(),
        kinds,
        statuses,
        tags,
        project: opt_string(args, "project"),
        ..SearchQuery::default()
    };
    let hits = store
        .search(&query)
        .map_err(|err| format!("search failed: {err}"))?;
    let limit = opt_limit(args)?;
    let items: Vec<Value> = hits
        .iter()
        .take(limit)
        .map(|hit| {
            let mut item = serde_json::json!({
                "id": hit.id,
                "title": hit.title,
                "kind": hit.kind.as_str(),
                "status": hit.status.as_str(),
                "sources": hit.sources,
                "snippet": hit.snippet,
                // Read-time effectiveness (KB-R11): ineffective verified
                // hits are demoted in rank and flagged here with the
                // dead-evidence reason.
                "effective": hit.effective,
            });
            if let Some(reason) = &hit.effectiveness_reason {
                item["effectiveness_reason"] = Value::String(reason.clone());
            }
            item
        })
        .collect();
    Ok(tool_ok(&Value::Array(items)))
}

fn tool_get(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let id = req_string(args, "id")?;
    match store.get(&id) {
        Ok(record) => Ok(tool_ok(
            &serde_json::to_value(&record).map_err(|err| format!("encode record: {err}"))?,
        )),
        Err(err) => Ok(tool_err(format!("get '{id}' failed: {err}"))),
    }
}

fn tool_list(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let filter = list_filter(args)?;
    let records = store
        .list(&filter)
        .map_err(|err| format!("list failed: {err}"))?;
    let limit = opt_limit(args)?;
    let items: Vec<Value> = records
        .iter()
        .take(limit)
        .map(|record| serde_json::to_value(record).unwrap_or(Value::String(record.id.clone())))
        .collect();
    Ok(tool_ok(&Value::Array(items)))
}

fn tool_add(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let input = NewRecord {
        id: req_string(args, "id")?,
        kind: parse_kind(&req_string(args, "kind")?)?,
        title: req_string(args, "title")?,
        project: opt_string(args, "project").unwrap_or_else(|| "default".to_string()),
        tags: str_list(args, "tags"),
        sources: str_list(args, "sources"),
        issues: str_list(args, "issues"),
        prs: str_list(args, "prs"),
        commits: str_list(args, "commits"),
        related: str_list(args, "related"),
        body: opt_string(args, "body").unwrap_or_default(),
    };
    match store.add(input, false) {
        Ok(record) => Ok(tool_ok(
            &serde_json::to_value(&record).map_err(|err| format!("encode record: {err}"))?,
        )),
        Err(err) => Ok(tool_err(format!("add failed: {err}"))),
    }
}

fn tool_update(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let id = req_string(args, "id")?;
    let req = UpdateRequest {
        title: opt_string(args, "title"),
        body: opt_string(args, "body"),
        project: opt_string(args, "project"),
        kind: opt_kind(args)?,
        tags: opt_str_list(args, "tags"),
        sources: opt_str_list(args, "sources"),
        issues: opt_str_list(args, "issues"),
        prs: opt_str_list(args, "prs"),
        commits: opt_str_list(args, "commits"),
        method: opt_string(args, "method"),
        evidence: opt_str_list(args, "evidence"),
        related: opt_str_list(args, "related"),
        if_generation: opt_u64(args, "if_generation")?,
    };
    match store.update(&id, req, false) {
        Ok(record) => Ok(tool_ok(
            &serde_json::to_value(&record).map_err(|err| format!("encode record: {err}"))?,
        )),
        Err(err) => Ok(tool_err(format!("update '{id}' failed: {err}"))),
    }
}

fn tool_related(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let id = req_string(args, "id")?;
    let anchor = match store.get(&id) {
        Ok(record) => record,
        Err(err) => return Ok(tool_err(format!("get '{id}' failed: {err}"))),
    };
    let mut linked: Vec<String> = Vec::new();
    for candidate in anchor
        .related
        .iter()
        .chain(anchor.evidence.iter())
        .chain(anchor.supersedes.iter())
        .chain(anchor.superseded_by.iter())
    {
        if !linked.contains(candidate) {
            linked.push(candidate.clone());
        }
    }
    let mut related = Vec::new();
    let mut evidence = Vec::new();
    for target in &linked {
        let Ok(record) = store.get(target) else {
            continue;
        };
        let value = serde_json::to_value(&record).unwrap_or(Value::String(record.id.clone()));
        if anchor.evidence.contains(target) {
            evidence.push(value);
        } else {
            related.push(value);
        }
    }
    let mut referencing = Vec::new();
    match store.list(&ListFilter::default()) {
        Ok(records) => {
            for record in &records {
                if record.id == id {
                    continue;
                }
                let cites = record.related.contains(&id)
                    || record.evidence.contains(&id)
                    || record.supersedes.as_ref() == Some(&id)
                    || record.superseded_by.as_ref() == Some(&id);
                if cites {
                    referencing.push(
                        serde_json::to_value(record).unwrap_or(Value::String(record.id.clone())),
                    );
                }
            }
        }
        Err(err) => return Ok(tool_err(format!("list failed: {err}"))),
    }
    Ok(tool_ok(&serde_json::json!({
        "id": anchor.id,
        "related": related,
        "evidence": evidence,
        "referencing": referencing,
    })))
}

fn tool_project_context(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let project = req_string(args, "project")?;
    let filter = ListFilter {
        project: Some(project.clone()),
        ..ListFilter::default()
    };
    let records = store
        .list(&filter)
        .map_err(|err| format!("list failed: {err}"))?;
    let limit = opt_limit(args)?;
    let items: Vec<Value> = records
        .iter()
        .take(limit)
        .map(|record| {
            // B-FOLLOW_UP: project summaries must carry the effectiveness
            // signal so ineffective `verified` is not presented as valid.
            let mut item = serde_json::json!({
                "id": record.id,
                "title": record.title,
                "kind": record.kind.as_str(),
                "status": record.status.as_str(),
            });
            if let Some(eff) = &record.effectiveness {
                item["effective"] = serde_json::Value::Bool(eff.effective);
                if let Some(reason) = &eff.reason {
                    item["effectiveness_reason"] = serde_json::Value::String(reason.clone());
                }
            }
            item
        })
        .collect();
    Ok(tool_ok(&serde_json::json!({
        "project": project,
        "count": items.len(),
        "records": items,
    })))
}

fn tool_known_failures(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let filter = ListFilter {
        kinds: vec![Kind::Failure],
        project: opt_string(args, "project"),
        ..ListFilter::default()
    };
    let records = store
        .list(&filter)
        .map_err(|err| format!("list failed: {err}"))?;
    let limit = opt_limit(args)?;
    let items: Vec<Value> = records
        .iter()
        .take(limit)
        .map(|record| serde_json::to_value(record).unwrap_or(Value::String(record.id.clone())))
        .collect();
    Ok(tool_ok(&Value::Array(items)))
}

fn tool_verified_decisions(store: &Store, args: &Map<String, Value>) -> Result<Value, String> {
    let filter = ListFilter {
        kinds: vec![Kind::Decision],
        statuses: vec![Status::Verified],
        project: opt_string(args, "project"),
        ..ListFilter::default()
    };
    let records = store
        .list(&filter)
        .map_err(|err| format!("list failed: {err}"))?;
    let limit = opt_limit(args)?;
    // Limited-verified view (KB-R11): records whose evidence is dead are
    // excluded — they must not be served as currently-valid verified.
    // The dead-evidence reason stays available via get_knowledge on the ID.
    let items: Vec<Value> = records
        .iter()
        .filter(|record| {
            record
                .effectiveness
                .as_ref()
                .map_or(true, |effectiveness| effectiveness.effective)
        })
        .take(limit)
        .map(|record| serde_json::to_value(record).unwrap_or(Value::String(record.id.clone())))
        .collect();
    Ok(tool_ok(&Value::Array(items)))
}

fn list_filter(args: &Map<String, Value>) -> Result<ListFilter, String> {
    Ok(ListFilter {
        kinds: opt_kind_list(args, "kind")?,
        statuses: opt_status_list(args, "status")?,
        project: opt_string(args, "project"),
        tag: opt_string(args, "tag"),
    })
}

fn parse_kind(raw: &str) -> Result<Kind, String> {
    match raw {
        "fact" => Ok(Kind::Fact),
        "observation" => Ok(Kind::Observation),
        "decision" => Ok(Kind::Decision),
        "contract" => Ok(Kind::Contract),
        "hypothesis" => Ok(Kind::Hypothesis),
        "failure" => Ok(Kind::Failure),
        "procedure" => Ok(Kind::Procedure),
        "limitation" => Ok(Kind::Limitation),
        "open_question" => Ok(Kind::OpenQuestion),
        _ => Err(format!("invalid kind '{raw}'")),
    }
}

fn parse_status(raw: &str) -> Result<Status, String> {
    match raw {
        "unverified" => Ok(Status::Unverified),
        "verified" => Ok(Status::Verified),
        "disputed" => Ok(Status::Disputed),
        "superseded" => Ok(Status::Superseded),
        "invalidated" => Ok(Status::Invalidated),
        _ => Err(format!("invalid status '{raw}'")),
    }
}

/// Read a string-or-string-list field as a list (absent → empty).
fn str_list(args: &Map<String, Value>, key: &str) -> Vec<String> {
    match args.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn opt_str_list(args: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    match args.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(vec![text.clone()]),
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        _ => None,
    }
}

fn opt_string(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn req_string(args: &Map<String, Value>, key: &str) -> Result<String, String> {
    match args.get(key).and_then(Value::as_str) {
        Some(text) => Ok(text.to_string()),
        None => Err(format!("missing required param '{key}'")),
    }
}

fn opt_kind(args: &Map<String, Value>) -> Result<Option<Kind>, String> {
    match opt_string(args, "kind") {
        Some(raw) => parse_kind(&raw).map(Some),
        None => Ok(None),
    }
}

fn opt_kind_list(args: &Map<String, Value>, key: &str) -> Result<Vec<Kind>, String> {
    let mut kinds = Vec::new();
    for raw in str_list(args, key) {
        kinds.push(parse_kind(&raw)?);
    }
    Ok(kinds)
}

fn opt_status_list(args: &Map<String, Value>, key: &str) -> Result<Vec<Status>, String> {
    let mut statuses = Vec::new();
    for raw in str_list(args, key) {
        statuses.push(parse_status(&raw)?);
    }
    Ok(statuses)
}

fn opt_u64(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("param '{key}' must be a non-negative integer")),
        _ => Err(format!("param '{key}' must be a non-negative integer")),
    }
}

fn opt_limit(args: &Map<String, Value>) -> Result<usize, String> {
    match opt_u64(args, "limit")? {
        Some(0) => Err("param 'limit' must be at least 1".to_string()),
        Some(n) => Ok(n.min(10_000) as usize),
        None => Ok(usize::MAX),
    }
}
