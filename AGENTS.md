# AGENTS.md

rui: a local CLI that pulls execution history from taisan and searches past findings, repair attempts, and verification results with provenance. A single Cargo package in Rust.

Current stage: scaffold. The authoritative spec is `docs/project-plan.md`; the authoritative contract for the taisan-side API is `docs/taisan-evidence-export-proposal.md`.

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
- Treat `docs/taisan-evidence-export-proposal.md` as a proposal, not as an API already implemented in taisan.
- Resolve dependencies from public sources only. Do not leave path dependencies on local checkouts, environment-specific required paths, or references to non-public repositories/internal documents in code, docs, fixtures, or commit messages.
- Do not commit private execution history, local configuration, credentials, or a real store.
- License is undecided. Keep `publish = false` and do not add a LICENSE file until the owner chooses one.

## Project workflow

- Tie implementation work to GitHub issues; name branches `issue-<number>-<slug>`.
- Reference the issue number in commit messages (e.g. `feat: ... (#12)`).
- Write repository documents and issues in English.
