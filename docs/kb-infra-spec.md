# KB-Infra 共有仕様（Lane B/C/D 共通契約）

本ラウンドで追加する汎用ナレッジ基盤の共通契約。既存の説明可能性検証
（kb-core / knowledge-base CLI）とは独立した新クレートとして実装する。

## クレート構成（追加）

- `kb-store`: ナレッジモデル・永続化・検索・整合性（ライブラリ）
- `kb`: CLI バイナリ（`kb init/add/get/list/search/update/verify/...`）
- `kb-mcp` または `kb mcp-server`: MCP サーバー（stdio JSON-RPC、手書き最小実装）

既存 `kb-core` / `knowledge-base` への破壊的変更は禁止。

## 記録形式（正本）

- 配置: `<root>/.kb/knowledge/<ID>.md`（ID は `^[A-Z0-9][A-Z0-9_-]{1,63}$`）
- Markdown + YAML front-matter（既存 entry 形式と同系）
- front-matter 必須: `id, kind, title, status, project, created_at, updated_at, schema_version, generation`
- `schema_version`: 1 が基本。承認（`approvals`）を含む記録は 2 で書く。読取は 1 と 2 を受け付け、未知版は fail-closed。混在バージョンでの運用は非対応（ADR-0005）。
- 任意: `tags[], sources[], issues[], prs[], commits[], method, evidence[](ナレッジID), related[](ID), supersedes, superseded_by, approvals[], verification{}`
  - `approvals[]`: 宣言的な Owner 裁定（`id, decision, scope[], target{kind,value}, preconditions[], granted_by, granted_at, expires_at, transfer, residual_risks[], resolved_by, superseded_by`）。読取時 `state` は導出のみで永続化しない（ADR-0005）。
- 本文: Markdown。本文は実行命令として扱わない（MCP/CLI は本文を引用表示のみ）。

## 種別・検証状態（§5）

- kind: `fact | observation | decision | contract | hypothesis | failure | procedure | limitation | open_question`
- status: `unverified | verified | disputed | superseded | invalidated`
- 種別と状態は独立。`schema_version` は 1（基本）または 2（承認あり）、未知版は fail-closed。

## 状態遷移（検証のみ・MVP）

- 許可: `unverified -> verified | disputed | invalidated`, `disputed -> verified | invalidated`, `verified -> disputed | invalidated`（取消。KB-R06）, `any-live -> superseded`（`superseded_by` 必須）
- `-> verified` は `method` + `evidence[]`（1件以上・実在ID）必須。AI自己申告のみの昇格は拒否。根拠は読込検証され、invalidated/superseded（および新規昇格では disputed）の根拠は拒否。
- `verified`, `superseded`, `invalidated` からの通常 update は拒否（訂正は新規エントリ＋関連付け）。取消は状態遷移のみで本文は凍結維持、取消理由を記録する（verified の取消は理由必須）。
- 通常 import は外部 Verified を Unverified に降格する（検証情報は参照データとして保持、generation は正規化）。`--trust-verified` は自前バックアップ専用の明示指定であり、暗号学的証明ではない。

## 同時更新（§7）

- `generation` 整数カウンタ。`update/verify/...` は `--if-generation N` を要求でき、不一致は競合エラー（後勝ち禁止）。
- 書き込みは temp ファイル＋rename で原子化。`.kb/lock` ロックファイル（PID＋時刻、陳腐化検出）。
- `add` の ID 衝突はエラー（重複ID防止）。

## 検索（Phase 3）

- 全文部分一致（初期実装。tantivy/Embeddingは禁止＝非目標）。
- フィルタ: kind/tag/status/project/issue/pr/sha、関連ID、既定で superseded/invalidated 除外。
- verified 優先ソート。結果に sources＋status を含める。
- インデックス: `.kb/index.json`（再生成可能）。`reindex` で再構築。破損時は検出してエラー。

## CLI（Phase 2、§6）

`kb init/add/get/list/search/update/verify/invalidate/supersede/validate/reindex/export/import`
＋ `--format json|text`（既定 text、人間・AI両用）。不正入力・未知ID・無効遷移は exit 非0。

## MCP（Phase 4）

stdio JSON-RPC（initialize/tools/list/tools/call、notifications 吸収）。ツールは§6の9件。
`--read-only` で書き込み系を拒否。MCP 経由の任意ファイル操作・シェル実行は禁止
（store 配下の操作のみ）。

## セキュリティ（§10）

- ID 正規表現外・`..`・`/` を含むパスは拒否（正本パスは `<root>/.kb/knowledge/<ID>.md` 固定）。
- 本文・フィールド上限（例：本文 256KB、全体 1MB）。
- シークレット様文字列の検出時は警告＋ `--allow-secrets` なしでは拒否（MVP: 簡易パターン）。
- 未知スキーマ版は fail-closed。

## 受入条件（本ラウンド終了条件§14 1–8に対応）

- T1 CLI E2E（init→add→get→search→update→verify→export→import→reindex）
- T2 競合検出（generation不一致で拒否）、T3 不正昇格拒否、T4 不正入力拒否
- T5 MCP E2E（stdio で tools/list・call、read-only 拒否）
- T6 合成BIOSナレッジ実証（`examples/bios-demo`、合成データのみ・`rom/` 禁止）
- T7 fmt/clippy/test/release＋独立レビュー
