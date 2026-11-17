# rui

**Status: scaffold.** This repository currently contains only the project skeleton and CI — no sync, search, or other features are implemented yet.

rui is a planned local CLI that pulls execution history from taisan and lets you search past findings, repair attempts, and verification results with provenance. See `docs/` for the design.

## What works today

```sh
rui --help
rui --version
```

Any other argument or subcommand is a usage error (exit 2).

## Development

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The toolchain is pinned in `rust-toolchain.toml`.

## Documents

- `docs/project-plan.md` — rui project plan and initial implementation spec
- `docs/taisan-evidence-export-proposal.md` — proposal for the taisan-side evidence export API (proposed, not implemented)

## License

Undecided. `publish = false` until the owner chooses one.
