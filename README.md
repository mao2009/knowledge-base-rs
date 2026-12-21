# knowledge-base-rs

Rust 製の、AI 駆動開発における知識管理・仕様説明可能性検証ツール。

単なるドキュメント管理・全文検索・RAG ではない。
**Explainability as Code** と **Knowledge as Contract** を基本理念とし、
AI エージェントが仕様・業務ルール・設計判断を検証可能な根拠に基づいて
説明できる状態を CI で強制する。

関連プロジェクトの責務分担:

- `architecture-analyzer-rs`: アーキテクチャの強制
- `documentation-analyzer-rs`: 文書構造・記述規則の強制
- **knowledge-base-rs（本リポジトリ）**: 知識の整合性・根拠・仕様説明可能性の強制

既存ツールへの必須依存はなく、独立に利用できる。

## 設計思想（関連プロジェクトから継承）

- Contract as Single Source of Truth（`knowledge-contract.toml`）
- Fail Closed（未知は黙認せず失敗）
- 明示的な診断 ID（KB001–KB014）
- 機械可読な検証結果（JSON / SARIF / Markdown）
- CI による品質強制
- 決定論的な検証（LLM なしで CI 完結）
- 設定によるルール拡張
- 過剰設計の抑制

## クイックスタート

```sh
cargo build --workspace --release
./target/release/knowledge-base --kb examples/sample-shipping validate
```

新規に知識ベースを作る:

```sh
knowledge-base init --path ./my-kb
knowledge-base --kb ./my-kb validate
```

## CLI

```sh
knowledge-base init --path ./my-kb      # 雛形生成
knowledge-base --kb . validate          # 完全検証（終了コード: 0=合格 1=違反 2=実行異常）
knowledge-base --kb . validate-contract # 契約自体の検査
knowledge-base --kb . coverage          # カバレッジ集計
knowledge-base --kb . list [--kind spec]# エントリ一覧
knowledge-base --kb . explain SPEC-001  # 構造化された説明（LLM生成なし）
knowledge-base --kb . evidence SPEC-001 # 根拠の推移的閉包
knowledge-base --kb . impact SPEC-001   # 変更影響範囲（推移的被参照）
knowledge-base --kb . verify-answers    # QA回帰検査（KB009/KB013のみ）
```

出力形式: `--format text|json|sarif|markdown`（`--strict` で warning も失敗扱い、`verify-answers` にも `--strict` あり）。
SARIF は `validate` / `verify-answers` 向けの正式形式であり、
他コマンドの `--format sarif` はデータ運搬用のラッパー（`results` は空、`properties.data` に JSON）を返す。

`explain` は検証済み知識を固定構造で返すのみで、自然言語生成はしない。
欠落は `UNKNOWN` / `INSUFFICIENT_EVIDENCE` として返す。

## 知識ベースの構成

```text
<root>/
  knowledge-contract.toml  # 検証設定のSSOT（ADR-0001）
  knowledge/*.md           # 知識エントリ（Markdown + YAML front-matter）
  qa/*.yaml                # QA契約（質問と必須根拠）
  answers/*.yaml           # 記録された回答（回帰対象）
```

エントリ関係: `requires / implements / verifies / explains / supersedes /
contradicts / relates_to / derived_from`。

## 診断規則

KB001–KB014。詳細は [`docs/rules.md`](docs/rules.md)。
意味的判定が必要な規則は確定的コアのみ実装する（ADR-0004）。
限界は [`docs/limitations.md`](docs/limitations.md) に明記。

## 機械可読なエラー契約（error kind / outcome / exit code）

`--format json` の出力は次の 3 形状のいずれか。`message` は人間専用で、
消費側は `kind` / `error_kind` / `outcome` のみに依存する。

1. 検証レポート（`validate` / `verify-answers`）: 既存キー＋
   `outcome`（`passed` | `knowledge_violation` | `error`）。
   `error_kinds` は診断に畳み込まれた読み込みエラーの分類
   （名前順・重複なし・空なら省略）。`io_error` は I/O/ポリシー由来を表し、
   KB001/KB009/KB013 は知識整合性の症状であって知識の主張ではない。
   `outcome` が `error` のときは「不能検証（cannot verify）」を意味する:
   `error_kinds` が空でない限り、`passed` が真でも KB 診断付きでも
   `error` が優先される（診断と `error_kinds` はすべて保持される）。
2. エラー envelope（契約不正・I/O 例外・実行例外）:
   `{"outcome":"error","error":{"kind","message","path","exit_code"}}`。
3. `validate-contract`: `{"contract","valid","error","error_kind","exit_code"}`
   （不正時。`error` は人間専用）。

`ErrorClass`（snake_case、安定名）:

| 値 | 意味 |
|---|---|
| `success` | 成功 |
| `knowledge_violation` | KB001–KB014 の知識違反 |
| `contract_read_error` | 契約を読めない（不在・権限なし） |
| `contract_syntax_error` | 契約が TOML として不正 |
| `contract_semantic_error` | 契約内容が不正（schema_version 不一致、kinds 空、予約フィールド等） |
| `io_error` | OS/ファイルシステム由来（読めないファイル・ディレクトリ、symlink/サイズ上限の拒否、walk 失敗） |
| `execution_error` | 実行不能（未知 ID、無効遷移、ストア競合等） |
| `usage_error` | コマンド自体の不正 |

終了コード:

| 状況 | 終了コード |
|---|---|
| 成功 | 0 |
| 知識違反（KB001–KB014。warning は `--strict` 時のみ失敗） | 1 |
| `validate`: 契約不正（読込/構文/意味）・I/O 例外・実行例外 | 2 |
| `validate-contract`: 契約不正 | 1（`validate` の 2 と揃える案は **Owner 判断待ち**） |
| 読めない content dir（KB001 診断） | 1（`outcome` は `error`＝不能検証、`error_kinds` に `io_error`） |
| `explain` / `impact` 等の未知 ID | 2 |

`outcome` と終了コードは別の意味を持つ。`outcome` は「検証できたか」の判定、
終了コードはコマンド結果（0=成功、1=違反または不能検証、2=致命的エラー）である。
したがって `outcome=error` かつ終了コード 1 は正常な組み合わせである
（致命的契約エラーの envelope は `outcome=error` かつ終了コード 2）。
本変更で 0/1/2 の割当は変えない。

現時点で `validate-contract` の 1 と `validate` の 2 は不一致であり、
「2=実行異常」に統一するかは未決定（本変更では変更しない）。
`kb`（汎用ナレッジストア）CLI のエラー JSON は別 follow-up
（issue #8 は `knowledge-base` CLI を対象）。

## 自己検証（self-check）

本リポジトリ直下の `knowledge/` `qa/` `answers/` は本ツール自身の知識ベースであり、
CI で自身を検証する（ドッグフーディング）。

## 汎用ナレッジ基盤 `kb`（実用化ラウンド）

Human and AI Developers向けの永続化・検索・再利用基盤。ローカルファースト、
オフライン可、特定LLM/クラウド非依存。詳細は `docs/kb-infra-spec.md`。

```sh
KB=/tmp/my-kb; ./target/debug/kb --root $KB init
./target/debug/kb --root $KB add --kind fact --id F-001 --title "..." --project demo --body "..."
./target/debug/kb --root $KB verify F-001 --method "doc-review" --evidence OTHER-ID --verifier owner
./target/debug/kb --root $KB search "..." --project demo
./target/debug/kb --root $KB validate
```

- 同時更新は `generation`＋`--if-generation` で競合検出（後勝ち禁止）、原子書込、ロック。
- `verified` 昇格は `method`＋実在 `evidence` が必須（自己申告のみ不可）。
- Owner 裁定は宣言的に記録する: `kb --root $KB approve HOST --id AP-001 --decision approved --scope TARGET --target-kind record --target-value TARGET --precondition TARGET --granted-by owner`。
  `kb --root $KB approvals [--include-inactive] [--at ...]` は有効な裁定のみを既定表示し、延期は除外して理由を返す。
  延期は PASS ではなく、Issue close は技術解決ではない（`kb --root $KB resolution TARGET`）。裁定は検証・import・検索・MCP から自動生成されない。
- 承認を含む記録は `schema_version: 2` で書かれ、承認のない記録は 1 のまま。旧バイナリは 2 を `UnknownSchema` として拒否する（承認を黙って捨てないため）。**混在バージョンでの運用は非対応**: ストアを扱う全ツールを同一リリースに揃えること。
- MCPサーバー: `kb-mcp --root $KB [--read-only]`（stdio JSON-RPC、9ツール、書込分離）。
- 合成パイロット: `examples/bios-demo/demo.sh`（合成データのみ、`rom/` 禁止）。
- 注: 汎用 `kb` CLI のエラー JSON（kind 付き envelope）は別 follow-up。
  issue #8 の機械可読エラー契約は `knowledge-base` CLI を対象とする。

## 開発

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo build --workspace --release
```

AI エージェント連携の導入手順は [`AGENTS.md`](AGENTS.md) を参照。

## Support this project

If you find this project useful, you can support its maintenance via [GitHub Sponsors](https://github.com/sponsors/mao2009).

Support is entirely optional and does not change the MIT license, add paid features, or include any SLA. Sponsorship does not affect how issues or feature requests are handled.

## ライセンス

MIT（[`LICENSE`](LICENSE)）。
