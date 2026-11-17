# AGENTS.md

rui: taisan から実行履歴を pull し、過去の指摘・修復試行・検証結果を出典付きで検索するローカル CLI。単一 Cargo package の Rust プロジェクト。

現状は scaffold 段階。仕様の正本は `docs/project-plan.md`、taisan 側 API 契約の正本は `docs/taisan-evidence-export-proposal.md`。

## 検証コマンド

PR・commit の前にすべて実行する。

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## 実装ルール

- 未実装の経路を成功として返さない。`sync`・`recall`・`history`・`explain` などのコマンドは対応する Issue で実装されるまで追加しない。
- wire 型(protocol)と domain 型を分け、エラー分類は境界で確定する(企画書 §9)。
- fixture ベースの検証完了と、実 taisan CLI との連携完了は別の結果として報告する。未実装 API の成功を偽装しない。
- `docs/taisan-evidence-export-proposal.md` は proposal であり、taisan 側に実装済みの API として扱わない。
- 依存は公開先から解決する。ローカルの checkout への path dependency、環境固有の必須パス、非公開リポジトリ・内部ドキュメントへの参照をコード・文書・fixture・commit message に残さない。
- private な実行履歴、ローカル設定、資格情報、実 store を commit しない。
- ライセンスは未決。所有者が選択するまで `publish = false` を維持し、LICENSE ファイルを勝手に追加しない。

## プロジェクト運用

- 実装タスクは GitHub Issue に紐付け、branch は `issue-<番号>-<slug>` とする。
- commit message には Issue 番号を含める(例: `feat: ... (#12)`)。
- 文書・Issue は日本語で書く。
