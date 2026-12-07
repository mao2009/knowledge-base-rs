---
id: DECISION-TOML-001
kind: decision
title: 契約形式に TOML を採用
status: confirmed
summary: knowledge-contract.toml を検証設定の SSOT とする。YAML/JSON ではなく TOML を選ぶ。
rationale: Cargo との親和性、コメント記述、可読性のため。JSON はコメント不可、YAML は仕様が大きくインデント事故を招きやすい。調査した architecture-analyzer-rs は JSON 契約だが、本ツールは人間が編集する前提のため TOML が適切と判断した。
evidence: []
tests: []
impls: ["crates/kb-core/src/contract.rs"]
concepts: [知識契約]
refs: []
---

ADR-0001 に記録。
