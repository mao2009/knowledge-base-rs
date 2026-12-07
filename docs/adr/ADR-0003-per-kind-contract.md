# ADR-0003: 知識種別ごとの契約（per-kind rules）

- Status: accepted
- Date: 2026-12-07

## Context

「すべてを一律に必須とせず、知識の種類ごとに必要な項目を契約で定義」する
必要があった。

## Decision

契約の `[kinds.<name>]` に以下を宣言できるようにする。

- `required_fields`: 欠落で KB001
- `explain_fields`: 欠落で KB014（説明可能性の欠落として区別）
- `require_evidence` / `require_tests` / `require_impls` / `require_transitions`

`id/kind/title/status` は全種別で常に必須（KB001）。

## Rationale

- KB001（構造）と KB014（説明内容）を分離し、「何の説明が足りないか」を
  明示できる。
- 種別追加は契約の編集だけで可能（設定によるルール拡張）。

## Consequences

- 未宣言の種別は fail closed（KB001）。
- 契約自体の検査（`validate-contract`）が必須。
