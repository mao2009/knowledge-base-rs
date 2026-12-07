---
id: SPEC-SHP-001
kind: spec
title: 出荷確定
status: confirmed
summary: 積込完了・権限・未確定レコードなしの3条件を満たす場合に限り出荷を確定できる。
rationale: 未確定のまま出荷すると配送事故と請求不整合が発生するため、確定条件を厳密に縛る。
conditions: 積込完了していること。出荷権限を持つこと。未確定レコードが存在しないこと。
non_conditions: 積込未完了・権限なし・未確定レコードありの場合は確定できない。
failure_behavior: 条件不備の確定操作は拒否され、不足条件が返される。確定済み出荷の取消は別仕様とする。
evidence: [RULE-SHP-002, RULE-SHP-003]
tests: [TEST-SHP-001]
impls: ["src/shipment/confirm.rs"]
concepts: [積込完了, 権限, 未確定レコード]
refs:
  - { rel: requires, target: RULE-SHP-002 }
  - { rel: requires, target: RULE-SHP-003 }
---

出荷確定は本システムの最重要操作であり、QA-001 で回帰検証する。
