---
id: SPEC-EXPLAIN-001
kind: spec
title: explain は検証済み知識を構造化して返す
status: confirmed
summary: explain コマンドは検証済みの知識・根拠を固定構造で返し、LLM による自然言語生成を必須としない。欠落は UNKNOWN または INSUFFICIENT_EVIDENCE として返す。
rationale: 生成文は検証不能な断定を混入させやすい。構造化返却であれば引用 ID の有効性を機械的に再検証できる。
conditions: 対象 ID が存在する場合に回答を返す。
non_conditions: 対象 ID が存在しない場合は回答を生成しない（UNKNOWN として失敗する）。
failure_behavior: 根拠が空の場合は INSUFFICIENT_EVIDENCE を明示し、推測で補完しない。
evidence: [RULE-NO-GUESS-001]
tests: [TEST-UNIT-001]
impls: ["crates/kb-core/src/explain.rs"]
concepts: [根拠]
refs:
  - { rel: requires, target: RULE-NO-GUESS-001 }
---

確定的状態・推測・未確定・観測された挙動の区別は certainty ラベルで明示する。
