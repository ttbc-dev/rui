# rui

**Status: scaffold。** リポジトリの骨格と CI のみがあり、同期・検索などの機能はまだ一切実装されていません。

rui は、taisan の実行履歴から過去の指摘・修復試行・検証結果を pull し、出典付きで検索するローカル CLI です(企画段階)。設計は `docs/` を参照してください。

## 現在できること

```sh
rui --help
rui --version
```

これ以外の引数・サブコマンドは usage エラー(exit 2)です。

## 開発

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

toolchain は `rust-toolchain.toml` で固定しています。

## 文書

- `docs/project-plan.md` — rui の企画・初期実装仕様
- `docs/taisan-evidence-export-proposal.md` — taisan 側の evidence export API proposal(提案中・未実装)

## ライセンス

未決定です。決定まで `publish = false` としています。
