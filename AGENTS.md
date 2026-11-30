# AGENTS.md

rui: a local CLI that pulls execution history from taisan and searches past findings, repair attempts, and verification results with provenance. A single Cargo package in Rust.

Current stage: the consumer CLI (`init`, `source add`, `sync`, `history`, `recall`, `explain`, `status`) is implemented and gated by the fixture corpus and the fake-executable suite. An isolated, fully synthetic live acceptance run against a compatible producer is recorded in `docs/taisan-live-interop-acceptance.md` (issue #26); that record is not production certification and says nothing about any particular installed producer. The authoritative spec is `docs/project-plan.md`; the authoritative contract for the taisan-side API is `docs/taisan-evidence-export-proposal.md`.

## Verification commands

Run all of these before every commit and PR.

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## Implementation rules

- Never report an unimplemented path as success. Do not add `sync`, `recall`, `history`, `explain`, or other commands until the issue that implements them.
- Keep wire types (protocol) and domain types separate; settle error classification at boundaries (see project plan §9).
- Report fixture-based verification and live interop with a real taisan CLI as separate results. Never fake success against an unimplemented API.
- Treat `docs/taisan-evidence-export-proposal.md` as the agreed v1 requirements record. A compatible producer implementation exists and passed an isolated synthetic acceptance (#26), but the historical proposal is not proof that any given taisan installation deploys that API; check compatibility of the installed producer before relying on it.
- Resolve dependencies from public sources only. Do not leave path dependencies on local checkouts, environment-specific required paths, or references to non-public repositories/internal documents in code, docs, fixtures, or commit messages.
- Do not commit private execution history, local configuration, credentials, or a real store.
- License is MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`). Keep `publish = false`; the license files record the repository license, not a crates.io release.

## Project workflow

- Tie implementation work to GitHub issues; name branches `issue-<number>-<slug>`.
- Reference the issue number in commit messages (e.g. `feat: ... (#12)`).
- Write repository documents and issues in English.
