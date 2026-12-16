//! `knowledge-base`: enforce knowledge integrity, evidence and QA contracts.

use clap::{Parser, Subcommand, ValueEnum};
use kb_core::{
    contract::KnowledgeContract,
    coverage, explain, graph,
    loader::KnowledgeBase,
    validate::{self, Severity, ValidationReport},
    ErrorClass,
};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
    Sarif,
    Markdown,
}

#[derive(Parser)]
#[command(
    name = "knowledge-base",
    version,
    about = "Knowledge as Contract: explainability enforcement"
)]
struct Cli {
    /// Knowledge base root (contains knowledge-contract.toml).
    #[arg(long, global = true, default_value = ".")]
    kb: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scaffold a new knowledge base layout.
    Init {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Run full deterministic validation (entries + QA + answers).
    Validate {
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
        /// Treat warnings as failures.
        #[arg(long)]
        strict: bool,
    },
    /// Validate knowledge-contract.toml against itself.
    ValidateContract {
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Print coverage statistics.
    Coverage {
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// List entries, optionally filtered by kind.
    List {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Structured explanation of one entry (no LLM generation).
    Explain {
        id: String,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Transitive evidence closure of one entry.
    Evidence {
        id: String,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Entries (transitively) depending on one entry.
    Impact {
        id: String,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Deterministic QA regression check (answers vs QA contract).
    VerifyAnswers {
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
        /// Treat warnings as failures (like `validate --strict`).
        #[arg(long)]
        strict: bool,
    },
}

impl Cmd {
    /// Output format of the selected subcommand (`init` has no format flag).
    fn format(&self) -> Format {
        match self {
            Self::Init { .. } => Format::Text,
            Self::Validate { format, .. }
            | Self::ValidateContract { format }
            | Self::Coverage { format }
            | Self::List { format, .. }
            | Self::Explain { format, .. }
            | Self::Evidence { format, .. }
            | Self::Impact { format, .. }
            | Self::VerifyAnswers { format, .. } => *format,
        }
    }
}

/// Structured CLI failure.
///
/// `kind` is the stable machine-readable contract for consumers; `message`
/// is human-only and may change freely. `exit_code` preserves the historical
/// exit status of each failure site.
#[derive(Debug)]
struct CliError {
    kind: ErrorClass,
    message: String,
    path: Option<String>,
    exit_code: i32,
}

impl CliError {
    fn new(
        kind: ErrorClass,
        message: impl Into<String>,
        path: Option<String>,
        exit_code: i32,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            path,
            exit_code,
        }
    }

    /// One deterministic JSON envelope, emitted on stdout for `--format json`.
    ///
    /// `outcome` uses the same vocabulary as a validation report; envelopes
    /// are always error outcomes, so consumers can switch on it uniformly.
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "outcome": self.kind.outcome(),
            "error": {
                "kind": self.kind.as_str(),
                "message": self.message,
                "path": self.path,
                "exit_code": self.exit_code,
            }
        })
    }
}

fn main() {
    let cli = Cli::parse();
    let format = cli.cmd.format();
    let code = match run(cli) {
        Ok(code) => code,
        Err(e) => {
            // Keep the human line on stderr; JSON consumers get the envelope.
            eprintln!("knowledge-base: error: {}", e.message);
            if matches!(format, Format::Json) {
                println!("{}", serde_json::to_string_pretty(&e.to_json()).unwrap());
            }
            e.exit_code
        }
    };
    std::process::exit(code);
}

fn load_kb(root: &Path) -> Result<(KnowledgeBase, KnowledgeContract), CliError> {
    let kb = KnowledgeBase::load(root).map_err(|e| {
        CliError::new(
            ErrorClass::from_load_error(&e),
            format!("cannot load knowledge base: {e}"),
            Some(e.path().to_string()),
            2,
        )
    })?;
    let contract_path = root.join(kb_core::contract::CONTRACT_FILE_NAME);
    let contract = KnowledgeContract::load(&contract_path).map_err(|e| {
        CliError::new(
            ErrorClass::from_contract_error(&e),
            format!("invalid contract: {e}"),
            Some(contract_path.display().to_string()),
            2,
        )
    })?;
    Ok((kb, contract))
}

fn run(cli: Cli) -> Result<i32, CliError> {
    match cli.cmd {
        Cmd::Init { path } => init(&path),
        Cmd::Validate { format, strict } => {
            let (kb, mut contract) = load_kb(&cli.kb)?;
            if strict {
                contract.validation.deny_warnings = true;
            }
            let report = validate::validate(&kb, &contract);
            print_report(&report, format);
            Ok(exit_code(&report))
        }
        Cmd::ValidateContract { format } => {
            let path = cli.kb.join(kb_core::contract::CONTRACT_FILE_NAME);
            match KnowledgeContract::load(&path) {
                Ok(_) => {
                    emit(
                        format,
                        &serde_json::json!({"contract": path.display().to_string(), "valid": true}),
                    );
                    Ok(0)
                }
                Err(e) => {
                    let error = CliError::new(
                        ErrorClass::from_contract_error(&e),
                        e.to_string(),
                        Some(path.display().to_string()),
                        // Kept at 1 in this PR: aligning it with `validate`
                        // (invalid contract = 2) is an Owner decision.
                        1,
                    );
                    emit(
                        format,
                        &serde_json::json!({
                            "contract": path.display().to_string(),
                            "valid": false,
                            "error": error.message,
                            "error_kind": error.kind.as_str(),
                            "exit_code": error.exit_code,
                        }),
                    );
                    if !matches!(format, Format::Json) {
                        eprintln!("contract invalid: {e}");
                    }
                    Ok(error.exit_code)
                }
            }
        }
        Cmd::Coverage { format } => {
            let (kb, _c) = load_kb(&cli.kb)?;
            let cov = coverage::coverage(&kb);
            emit(format, &serde_json::to_value(&cov).unwrap());
            if matches!(format, Format::Text) {
                println!("entries: {}", cov.entries);
                println!("confirmed: {}", cov.confirmed);
                println!(
                    "with evidence: {} ({:.1}%)",
                    cov.with_evidence, cov.evidence_pct
                );
                println!("with tests: {} ({:.1}%)", cov.with_tests, cov.tests_pct);
                println!("with impls: {} ({:.1}%)", cov.with_impls, cov.impls_pct);
                println!(
                    "qa cases: {} (evidence links: {})",
                    cov.qa_cases, cov.qa_evidence_links
                );
                println!("answers: {}", cov.answers);
            }
            Ok(0)
        }
        Cmd::List { kind, format } => {
            let (kb, _c) = load_kb(&cli.kb)?;
            let items: Vec<_> = kb
                .entries
                .iter()
                .filter(|e| kind.as_deref().map(|k| e.kind() == k).unwrap_or(true))
                .map(|e| {
                    serde_json::json!({
                        "id": e.id(), "kind": e.kind(),
                        "title": e.front.title, "status": e.status_raw(),
                        "file": e.file,
                    })
                })
                .collect();
            emit(format, &serde_json::Value::Array(items.clone()));
            if matches!(format, Format::Text) {
                for e in &kb.entries {
                    if kind.as_deref().map(|k| e.kind() == k).unwrap_or(true) {
                        println!(
                            "{} [{}] {} ({})",
                            e.id(),
                            e.kind(),
                            e.front.title.as_deref().unwrap_or(""),
                            e.status_raw()
                        );
                    }
                }
            }
            Ok(0)
        }
        Cmd::Explain { id, format } => {
            let (kb, _c) = load_kb(&cli.kb)?;
            match explain::explain(&kb, &id) {
                Some(x) => {
                    emit(format, &serde_json::to_value(&x).unwrap());
                    if matches!(format, Format::Text) {
                        print_explain(&x);
                    }
                    Ok(0)
                }
                None => Err(CliError::new(
                    ErrorClass::ExecutionError,
                    format!("unknown knowledge id '{id}' (UNKNOWN: no such entry)"),
                    None,
                    2,
                )),
            }
        }
        Cmd::Evidence { id, format } => {
            let (kb, _c) = load_kb(&cli.kb)?;
            match explain::evidence_closure(&kb, &id) {
                Some(chain) if !chain.is_empty() => {
                    emit(
                        format,
                        &serde_json::json!({"id": id, "evidence_closure": chain}),
                    );
                    if matches!(format, Format::Text) {
                        for c in &chain {
                            println!("{c}");
                        }
                    }
                    Ok(0)
                }
                Some(_) => {
                    emit(
                        format,
                        &serde_json::json!({"id": id, "evidence_closure": [], "note": "INSUFFICIENT_EVIDENCE: no evidence recorded"}),
                    );
                    if matches!(format, Format::Text) {
                        println!("INSUFFICIENT_EVIDENCE: '{id}' records no evidence");
                    }
                    Ok(0)
                }
                None => Err(CliError::new(
                    ErrorClass::ExecutionError,
                    format!("unknown knowledge id '{id}' (UNKNOWN: no such entry)"),
                    None,
                    2,
                )),
            }
        }
        Cmd::Impact { id, format } => {
            let (kb, _c) = load_kb(&cli.kb)?;
            if kb.index().contains_key(id.as_str()) {
                let impacted: Vec<String> =
                    graph::impact_of(&id, &kb.entries).into_iter().collect();
                emit(format, &serde_json::json!({"id": id, "impacted": impacted}));
                if matches!(format, Format::Text) {
                    for i in &impacted {
                        println!("{i}");
                    }
                    if impacted.is_empty() {
                        println!("(no dependents)");
                    }
                }
                Ok(0)
            } else {
                Err(CliError::new(
                    ErrorClass::ExecutionError,
                    format!("unknown knowledge id '{id}' (UNKNOWN: no such entry)"),
                    None,
                    2,
                ))
            }
        }
        Cmd::VerifyAnswers { format, strict } => {
            let (kb, contract) = load_kb(&cli.kb)?;
            let report = validate::validate(&kb, &contract);
            // verify-answers surfaces only QA/answer diagnostics (KB009/KB013).
            let qa_diags: Vec<_> = report
                .diagnostics
                .iter()
                .filter(|d| d.rule == "KB009" || d.rule == "KB013")
                .cloned()
                .collect();
            let errors = qa_diags
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .count();
            let warnings = qa_diags.len() - errors;
            let mut passed = errors == 0;
            if (strict || contract.validation.deny_warnings) && warnings > 0 {
                passed = false;
            }
            // Carry every load error of the run, not only the QA/answer ones:
            // an unreadable knowledge/ dir is invisible in the filtered
            // diagnostics but still means the answers cannot be verified.
            let error_kinds = report.error_kinds.clone();
            // An unverifiable run is never a clean pass and never a plain
            // knowledge violation; it keeps exit 1 (see `exit_code`).
            passed = passed && error_kinds.is_empty();
            let sub = ValidationReport {
                kb_root: report.kb_root.clone(),
                deterministic_only: true,
                entry_count: report.entry_count,
                qa_count: report.qa_count,
                answer_count: report.answer_count,
                errors,
                warnings,
                passed,
                diagnostics: qa_diags,
                error_kinds,
            };
            print_report(&sub, format);
            Ok(exit_code(&sub))
        }
    }
}

/// Exit status of a finished report.
///
/// This is deliberately independent of [`ValidationReport::outcome`]: a
/// report that cannot be verified still exits 1 (it is not a clean pass),
/// and only fatal errors use the exit-2 error envelope. The 0/1/2
/// assignments are unchanged.
fn exit_code(report: &ValidationReport) -> i32 {
    if report.passed {
        0
    } else {
        1
    }
}

fn emit(format: Format, value: &serde_json::Value) {
    match format {
        Format::Json => println!("{}", serde_json::to_string_pretty(value).unwrap()),
        Format::Sarif => println!("{}", to_sarif(value)),
        Format::Markdown => println!("{}", to_markdown(value)),
        Format::Text => {}
    }
}

fn print_report(report: &ValidationReport, format: Format) {
    match format {
        Format::Text => {
            if report.diagnostics.is_empty() {
                println!(
                    "pass: {} entries, {} qa cases, {} answers (deterministic only)",
                    report.entry_count, report.qa_count, report.answer_count
                );
            }
            for d in &report.diagnostics {
                println!(
                    "{} {} {} {}: {} (hint: {})",
                    d.severity.as_str().to_uppercase(),
                    d.rule,
                    d.file,
                    d.entry,
                    d.message,
                    d.hint
                );
            }
            println!(
                "{}: {} errors, {} warnings (deterministic validation only; semantic approval NOT implied)",
                if report.outcome() == "passed" {
                    "pass"
                } else {
                    "FAIL"
                },
                report.errors,
                report.warnings
            );
        }
        Format::Json => {
            // Additive: `outcome` is the stable machine-readable verdict
            // (`passed` | `knowledge_violation` | `error`); every existing key
            // is unchanged. `error` means "cannot verify" (a load error was
            // folded in) and does not change the exit code. Fatal errors never
            // reach a report: they are emitted as the CLI error envelope
            // instead.
            let mut value = serde_json::to_value(report).unwrap();
            if let Some(obj) = value.as_object_mut() {
                obj.insert(
                    "outcome".to_string(),
                    serde_json::Value::String(report.outcome().to_string()),
                );
            }
            println!("{}", serde_json::to_string_pretty(&value).unwrap());
        }
        Format::Sarif => {
            println!("{}", report_to_sarif(report));
        }
        Format::Markdown => {
            println!("# Knowledge validation report\n");
            println!("- kb_root: `{}`", report.kb_root);
            println!("- deterministic_only: {}", report.deterministic_only);
            println!(
                "- entries: {}, qa: {}, answers: {}",
                report.entry_count, report.qa_count, report.answer_count
            );
            println!("- errors: {}, warnings: {}", report.errors, report.warnings);
            println!(
                "- verdict: {}\n",
                if report.outcome() == "passed" {
                    "PASS"
                } else {
                    "FAIL"
                }
            );
            for d in &report.diagnostics {
                println!(
                    "- **{}** `{}` {} `{}`: {}",
                    d.severity.as_str().to_uppercase(),
                    d.rule,
                    d.file,
                    d.entry,
                    d.message
                );
            }
        }
    }
}

fn rule_uri(rule: &str) -> String {
    format!(
        "https://github.com/mao2009/knowledge-base-rs/blob/main/docs/rules.md#{0}",
        rule.to_lowercase()
    )
}

/// Minimal SARIF 2.1.0 for a machine-readable report value.
fn to_sarif(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {"name": "knowledge-base", "rules": []}},
            "results": [],
            "properties": {"data": value}
        }]
    }))
    .unwrap()
}

fn to_markdown(value: &serde_json::Value) -> String {
    format!(
        "```json\n{}\n```",
        serde_json::to_string_pretty(value).unwrap()
    )
}

fn report_to_sarif(report: &ValidationReport) -> String {
    let results: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| {
            serde_json::json!({
                "ruleId": d.rule,
                "level": if d.severity == Severity::Error { "error" } else { "warning" },
                "message": {"text": d.message},
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": {"uri": d.file},
                    },
                    "properties": {"entry": d.entry, "hint": d.hint}
                }],
                "helpUri": rule_uri(&d.rule),
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {
                "name": "knowledge-base",
                "version": env!("CARGO_PKG_VERSION"),
                "rules": [
                    {"id": "KB001"}, {"id": "KB002"}, {"id": "KB003"},
                    {"id": "KB004"}, {"id": "KB005"}, {"id": "KB006"},
                    {"id": "KB007"}, {"id": "KB008"}, {"id": "KB009"},
                    {"id": "KB010"}, {"id": "KB011"}, {"id": "KB012"},
                    {"id": "KB013"}, {"id": "KB014"}
                ]
            }},
            "results": results,
            "properties": {
                "deterministic_only": true,
                "passed": report.passed,
                "entry_count": report.entry_count,
            }
        }]
    }))
    .unwrap()
}

fn print_explain(x: &explain::Explanation) {
    println!("{} [{}] {}", x.id, x.kind, x.title);
    println!(
        "certainty: {} (status: {})",
        x.certainty.label, x.certainty.status
    );
    for (k, v) in &x.items {
        match v {
            Some(t) => println!("{k}: {t}"),
            None => println!("{k}: UNKNOWN"),
        }
    }
    println!(
        "evidence: {}",
        join_or(&x.evidence, "INSUFFICIENT_EVIDENCE")
    );
    println!("tests: {}", join_or(&x.tests, "UNKNOWN"));
    println!("impls: {}", join_or(&x.impls, "UNKNOWN"));
    if !x.open_questions.is_empty() {
        println!("open_questions:");
        for q in &x.open_questions {
            println!("  - {q}");
        }
    }
    if !x.impacted_by_change.is_empty() {
        println!("impacted_by_change: {}", x.impacted_by_change.join(", "));
    }
}

fn join_or(items: &[String], fallback: &str) -> String {
    if items.is_empty() {
        fallback.to_string()
    } else {
        items.join(", ")
    }
}

fn init(path: &Path) -> Result<i32, CliError> {
    let kb_dir = path.join("knowledge");
    let qa_dir = path.join("qa");
    let ans_dir = path.join("answers");
    for d in [&kb_dir, &qa_dir, &ans_dir] {
        std::fs::create_dir_all(d).map_err(|e| {
            CliError::new(
                ErrorClass::IoError,
                format!("cannot create {}: {e}", d.display()),
                Some(d.display().to_string()),
                2,
            )
        })?;
    }
    let contract = path.join(kb_core::contract::CONTRACT_FILE_NAME);
    if !contract.exists() {
        std::fs::write(&contract, SAMPLE_CONTRACT).map_err(|e| {
            CliError::new(
                ErrorClass::IoError,
                format!("cannot write {}: {e}", contract.display()),
                Some(contract.display().to_string()),
                2,
            )
        })?;
    }
    let sample = kb_dir.join("SPEC-EXAMPLE-001.md");
    if !sample.exists() {
        std::fs::write(&sample, SAMPLE_ENTRY).map_err(|e| {
            CliError::new(
                ErrorClass::IoError,
                format!("cannot write {}: {e}", sample.display()),
                Some(sample.display().to_string()),
                2,
            )
        })?;
    }
    let qa = qa_dir.join("QA-EXAMPLE-001.yaml");
    if !qa.exists() {
        std::fs::write(&qa, SAMPLE_QA).map_err(|e| {
            CliError::new(
                ErrorClass::IoError,
                format!("cannot write {}: {e}", qa.display()),
                Some(qa.display().to_string()),
                2,
            )
        })?;
    }
    println!("initialized knowledge base at {}", path.display());
    Ok(0)
}

const SAMPLE_CONTRACT: &str = r#"schema_version = 1

[project]
name = "example"

[kinds.purpose]
description = "System purpose"
required_fields = ["summary"]
explain_fields = ["rationale"]

[kinds.spec]
description = "Functional specification"
required_fields = ["summary"]
explain_fields = ["rationale", "conditions", "non_conditions", "failure_behavior"]
require_evidence = true
require_tests = true

[kinds.rule]
description = "Business rule"
required_fields = ["summary"]
explain_fields = ["rationale"]
require_evidence = true

[kinds.term]
description = "Glossary term"
required_fields = ["term", "summary"]

[kinds.uncertain]
description = "Open question / undetermined matter"
required_fields = ["summary"]
explain_fields = ["open_questions"]

[validation]
deny_warnings = false
"#;

const SAMPLE_ENTRY: &str = r#"---
id: SPEC-EXAMPLE-001
kind: spec
title: Example specification
status: draft
summary: What this feature does, in one paragraph.
rationale: Why it is specified this way.
conditions: When it may run.
non_conditions: When it must not run.
failure_behavior: What happens on failure.
evidence: []
tests: []
impls: []
concepts: []
refs: []
---

Replace this entry with real knowledge. `validate` will report
KB002/KB004 until evidence and tests are recorded (fail closed).
"#;

const SAMPLE_QA: &str = r#"id: QA-EXAMPLE-001
question: What must hold before the example runs?
required_evidence: []
required_concepts: []
allow_speculation: false
"#;
