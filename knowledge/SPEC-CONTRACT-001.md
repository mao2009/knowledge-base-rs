---
id: SPEC-CONTRACT-001
kind: spec
title: knowledge-contract.toml を検証設定の SSOT とする
status: confirmed
summary: knowledge-contract.toml が知識種別・必須項目・根拠義務の唯一の真実の源であり、契約にない種別や語彙は検証失敗とする。
rationale: 設定が複数箇所に分散すると検証基準自体が検証不能になる。TOML 形式の選択理由は DECISION-TOML-001 に記録する。
conditions: 常に適用される。validate 実行時は契約ファイルの存在と schema_version 一致が前提である。
non_conditions: 将来の連携ツールが独自の検査を追加する場合、その検査の正当性は本契約では保証しない。
failure_behavior: 契約が読めない・版が未知・種別が空の場合は検証全体が失敗する（fail closed）。
evidence: [RULE-SSOT-001, DECISION-TOML-001]
tests: [TEST-UNIT-001, TEST-SELF-001]
impls: ["crates/kb-core/src/contract.rs"]
concepts: [知識契約, 確定的検証]
refs:
  - { rel: requires, target: RULE-SSOT-001 }
  - { rel: derived_from, target: DECISION-TOML-001 }
---

契約外の種別・関係・状態は KB001 として報告され、黙って合格することはない。
