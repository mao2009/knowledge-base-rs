---
id: RULE-SHP-003
kind: rule
title: 未確定レコードの存在時は確定禁止
status: confirmed
summary: 未確定レコードが1件でも存在する出荷は確定してはならない。
rationale: 未確定内容を含む出荷は請求・在庫の不整合を招く。
evidence: [TERM-SHP-002]
tests: []
impls: []
concepts: [未確定レコード]
refs:
  - { rel: relates_to, target: TERM-SHP-002 }
---

本文なし。
