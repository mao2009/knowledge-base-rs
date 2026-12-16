# 診断規則リファレンス（KB001–KB014）

すべての診断は機械可読（JSON / SARIF / Markdown）で出力される。
`severity` は `error`（終了コード 1）または `warning`（`--strict` でのみ失敗）。

`diagnostics` は知識違反（KB001–KB014）を表す。読み込みの I/O/ポリシー失敗は
KB001/KB009/KB013 として現れることがあるが、その由来は
`validate --format json` の `error_kinds`（例: `io_error`）に記録される。
その場合 `outcome` は `error`（不能検証）となり、`passed` や KB 診断より優先される
（診断と `error_kinds` は保持され、終了コードは 1 のままで 0/1/2 の割当は変わらない）。
契約不正・I/O 例外・実行例外は診断ではなくエラー envelope（`kind`）で返る。
語彙・出力形状・終了コードの契約は README の「機械可読なエラー契約」を参照。

| ID | severity | 内容 | 検出（確定的コア） |
|----|----------|------|-------------------|
| KB001 | error | 必須知識の欠落・未知の語彙 | id/kind/title/status 欠落、未宣言 kind、未知 status、未知 relation |
| KB002 | error | 根拠の欠落 | 契約が `require_evidence` の種別で `evidence` が空 |
| KB003 | error | 明示的な知識の矛盾 | 宣言された `contradicts` 辺の両端が live。意味的矛盾の検出は対象外 |
| KB004 | error | 必須テスト参照の欠落 | 契約が `require_tests` の種別で `tests` が空 |
| KB005 | warning | 実装参照の欠落 | 契約が `require_impls` の種別で `impls` が空（実装は仕様に遅れてよい） |
| KB006 | warning | 未定義の業務用語 | `concepts` が `kind: term` の `term` と完全一致しない |
| KB007 | error | 必須状態遷移の欠落 | 契約が `require_transitions` の種別で `transitions` が空 |
| KB008 | error/warning | 未確定知識の不正な取り扱い | confirmed が uncertain/retired を evidence に引用（error）。uncertain に `open_questions` なし（warning） |
| KB009 | error/warning | QA 契約に必要な根拠の欠落 | 必須 evidence の不明・retired・未カバー（error）。QA の evidence 未宣言・用語未定義（warning） |
| KB010 | error | 無効な知識参照 | 未知 ID への参照・evidence・superseded_by、参照循環 |
| KB011 | error | 重複した知識 ID | 同一 ID の複数エントリ |
| KB012 | warning | 廃止済み知識への不正参照 | live エントリから retired への参照（`supersedes` 経由を除く） |
| KB013 | error | 根拠のない回答 | 回答が未知 ID を引用、未知 QA への回答、不確実な根拠での確定的主張 |
| KB014 | error | 必須説明項目の欠落 | 契約の `explain_fields` の欠落（KB001 と区別し説明不足を明示） |

注: 意味的判定が必要な規則は確定的コアのみ実装する。
詳細は ADR-0004 と `docs/limitations.md` を参照。
