# rui

**Status: scaffold.** This repository contains the R0 foundations — home resolution, `init`, single-source registration and the versioned output contract. No sync, search, or other features are implemented yet.

rui is a planned local CLI that pulls execution history from taisan and lets you search past findings, repair attempts, and verification results with provenance. See `docs/` for the design.

## What works today

```sh
rui --help
rui --version
rui init [--home PATH]
rui source add taisan --id ID --bin PATH --config PATH [--home PATH]
```

`init` creates the home layout (`config.toml`, `graph/`, `objects/sha256/`, `receipts/`, `staging/`, `lock`) under `--home`, `$RUI_HOME`, or `rui/` in the XDG data directory, in that precedence order. `source add` registers the single taisan evidence source into `config.toml`. Successful commands emit the versioned JSON envelope on stdout. Unimplemented subcommands (`sync`, `recall`, `history`, `explain`, `status`) and unknown arguments are usage errors (exit 2).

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
