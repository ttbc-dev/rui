# rui

![rui hero illustration](assets/rui-hero.webp)

**Status: fixture-verified.** This repository implements the R0–R4 surface — home resolution, `init`, single-source registration, the `sync` pipeline over a process-backed evidence source, `status` reporting, the committed evidence index, `history` retrieval, `recall` matching, and `explain` record detail — plus the versioned output contract. Live interop with a real taisan CLI is separately gated (see `docs/usage.md`).

rui is a local CLI that pulls execution history from taisan and lets you search past findings, repair attempts, and verification results with provenance. See `docs/` for the design.

## What works today

```sh
rui --help
rui --version
rui init [--home PATH]
rui source add taisan --id ID --bin PATH --config PATH --db PATH [--home PATH]
rui sync --source ID [--home PATH]
rui status --source ID [--home PATH]
rui history --source ID --finding KEY [--limit N] [--home PATH]
rui recall --source ID (--invariant ID | --category CATEGORY) [--limit N] [--home PATH]
rui explain --source ID --record KEY [--home PATH]
rui sync --source ID [--home PATH]
rui status --source ID [--home PATH]
```

`init` creates the home layout (`config.toml`, `graph/`, `objects/sha256/`, `receipts/`, `staging/`, `lock`) under `--home`, `$RUI_HOME`, or `rui/` in the XDG data directory, in that precedence order. `source add` registers the single taisan evidence source into `config.toml`. `history` answers the repair attempts recorded for a finding — bound and declared-unbound verifications, ordered by attempt sequence — strictly from the last committed index, taking the shared home lock and opening the store read-only. `recall` matches findings by exactly one of `--invariant` or `--category` and returns the same attempt/verification evidence per match; `model_interpretation` records never ground a match, `human_inference` matches are rendered as inference, and findings without a declared category can never be excluded. `explain` expands one record into its typed view — assertion and revision for node records, the ledger role for folded and binding records — resolvable artifact locators (distinguishing resolvable, absent, tampered and unresolvable citations), and its currently-asserted incident edges — reporting `edges: []` for a record with none. `sync` drives the pipeline over the registered source's CLI and emits the commit report; `status` reports the committed checkpoint and coverage read-only, answering `synced: false` with empty coverage on a never-synced home. Successful commands emit the versioned JSON envelope on stdout. Unknown arguments are usage errors (exit 2).

## Development

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The toolchain is pinned in `rust-toolchain.toml`.

## Documents

- `docs/usage.md` — reproducible command walkthrough on a new home, with the output and failure contract
- `docs/architecture.md` — sync boundaries, home layout and crash recovery
- `docs/source-contract.md` — the taisan evidence boundary from the consumer side
- `docs/project-plan.md` — rui project plan and initial implementation spec
- `docs/taisan-evidence-export-proposal.md` — proposal for the taisan-side evidence export API (proposed, not implemented)
- `docs/trials/2026-11-20-r5-small-trial.md` — measured small trial: converge call site, failure classes, timings, and cited fixture evidence

## License

Except where otherwise noted, this project is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. `publish = false` stays — the license covers the repository,
not a crates.io release.

The hero illustration at `assets/rui-hero.webp` is excluded from this license.
See [assets/LICENSE.md](assets/LICENSE.md) for its usage terms.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
