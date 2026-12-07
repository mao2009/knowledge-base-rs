---
id: SPEC-QA-001
kind: spec
title: QA 契約による回帰テスト
status: confirmed
summary: 仕様の質問と期待される根拠を qa/*.yaml に固定し、回答の根拠カバレッジを確定的に回帰検証する。
rationale: 仕様説明の劣化はレビューでは検出しきれない。根拠 ID の存在・有効性・カバレッジを CI で強制する必要がある。
conditions: qa/*.yaml と answers/*.yaml が存在する場合に verify-answers が検査する。
non_conditions: 回答文の意味的妥当性は検査しない（意味的検証は対象外）。
failure_behavior: 必須根拠の欠落は KB009、未知 ID の引用は KB013 として失敗する。
evidence: [RULE-DET-ONLY-001]
tests: [TEST-UNIT-001]
impls: ["crates/kb-core/src/qa.rs", "crates/kb-core/src/answers.rs"]
concepts: [確定的検証, 意味的検証]
refs:
  - { rel: requires, target: RULE-DET-ONLY-001 }
---

確定的検証の成功を意味的検証の成功として報告してはならない。
