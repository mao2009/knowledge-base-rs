---
id: RULE-DET-ONLY-001
kind: rule
title: 確定的検証と意味的検証の分離
status: confirmed
summary: 確定的検証の成功を意味的検証の成功として報告してはならない。通常の CI は LLM なしで完結する。
rationale: 混同は「検証済み」という誤った安心を生む。意味的妥当性には人または LLM の判断が別途必要である。
evidence: []
tests: []
impls: []
concepts: [確定的検証, 意味的検証]
refs: []
---

関連: SPEC-QA-001。
