---
id: PURPOSE-KB-001
kind: purpose
title: knowledge-base-rs の目的
status: confirmed
summary: AI駆動開発において、仕様・業務ルール・設計判断を検証可能な根拠に基づいて説明できる状態を強制する。
rationale: 根拠のない仕様説明は実装の誤りを生む。説明可能性をコードとして検証することで、推測による実装を禁止する。
concepts: [根拠, 確定的検証]
refs:
  - { rel: requires, target: RULE-NO-GUESS-001 }
---

knowledge-base-rs はドキュメント管理や RAG 基盤ではない。
Explainability as Code と Knowledge as Contract を基本理念とする。
