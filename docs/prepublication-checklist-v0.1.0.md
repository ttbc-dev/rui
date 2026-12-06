# v0.1.0 pre-publication checklist

Release preparation record for issue #69. Publication actions —
visibility change, tag creation, GitHub Release — are owner-only and are
not performed here. This document records the delta re-audit, the
quality-gate result, and the go/no-go assessment inputs.

## Delta re-audit record

The prior audit (`docs/oss-publication-readiness-audit.md`, issue #67)
covered `df1cb0a4ce25b883b494e8fe8e97bbcb4005301d` (`origin/main`,
2026-12-05). This re-audit covers the delta to the current release
candidate and applies the same criteria: credentials, secrets and
private production data are zero-tolerance; historical process-trace
names are owner-accepted; current docs must not reference private
repositories.

### Audited SHA set

| Surface | Revisions |
| --- | --- |
| Baseline (prior audit) | `df1cb0a4ce25b883b494e8fe8e97bbcb4005301d` |
| Delta commits on `main` | `03e74e95`, `1feb3fb0`, `a6f6013`, `dcee57f1`, `af1aaea` plus merge commits `563c104a`, `c0b6ae25`, `e904db25` |
| Audited HEAD | `e904db25621c33ff25606f7890507a0f8d2a6887` (`origin/main`, 2026-12-06) |
| Merged PR heads (now ancestors of HEAD) | #70 `dcee57f1`, #71 `a6f6013`, #73 `af1aaea` |
| Release PR delta (#75, this branch) | docs-only: adds `docs/release-notes-v0.1.0.md` and `docs/prepublication-checklist-v0.1.0.md`; scanned by this re-audit (below) |
| Release (tagged) revision | the `main` revision that merges this PR onto `e904db2`; if any other change lands on `main` first, its delta must be re-audited before tagging (issue #67 recheck clause) |
| Remote refs delta | 14 head branches (was 13; +`issue-72-gh-actions-ci`, merged), 0 tags, no new unmerged PR heads |
| Tracker delta | issues #67, #68, #69, #72, #74 (bodies + comments); PRs #70, #71, #73 (bodies, comments, reviews) |
| Actions delta | 8 retained `CI` runs (2026-12-05), all succeeded, all logs scanned |

### Delta findings

- **Credentials / personal data / production evidence: none.** The
  delta diff was scanned for credential shapes, personal paths, emails,
  IP literals and non-public URLs. The only URLs added are public
  (`github.com/ttbc-dev/*`, `github.com/relatedb/relate`, `rustup.rs`,
  the SVG namespace). The literal authorship email the audit doc had
  introduced was removed by `dcee57f` before merge.
- **Private-system names: unchanged posture.** The only new occurrences
  are inside `docs/oss-publication-readiness-audit.md` itself, which
  names the audited classes by location — self-referential and covered
  by the recorded owner acceptance (PR #70 review thread: "naming the
  identifiers is the doc's function"). No code, README, SVG or workflow
  change adds a private-system reference.
- **Tracker delta: same accepted classes.** New issue bodies are clean
  English. New PR surfaces carry the already-audited marker classes
  (`shadow-review` JSON markers, `codesmith` footer) — all review
  findings were resolved or explicitly owner-accepted before merge.
- **Actions delta: no new exposure.** Six runs executed on the
  Blacksmith runner before the #73 merge (vendor runner metadata only —
  VM hostnames, an ephemeral debug line; tokens masked). The final two
  runs — `af1aaea` and `e904db2` — executed on GitHub-hosted
  `ubuntu-latest`. New logs contain no `shimpeiws/rui` echoes: finding
  B14 does not grow, and no further Blacksmith runs are produced.
- **Dependencies: unchanged.** No `Cargo.toml`/`Cargo.lock` change in
  the delta; the advisory posture from §C of the prior audit
  (`heapless`, `chrono`, `chrono-tz` via pinned `relate`) is unchanged
  and tracked as issue #74.
- **Fixtures: unchanged.** No fixture or sample-data change in the
  delta.
- **Release docs delta (this PR): clean.** The only content the tagged
  revision adds over audited HEAD `e904db2` is this PR's two docs files
  (`docs/release-notes-v0.1.0.md`,
  `docs/prepublication-checklist-v0.1.0.md`). They were scanned with the
  same zero-tolerance criteria: no credentials, personal data,
  private-system names or non-public URLs. The delta adds no buildable
  surface, so the quality-gate result below covers the release
  revision's code; the tagged commit itself is still checked by
  post-publication CI (owner action 5).

## Quality gate at audited HEAD `e904db2`

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | pass |
| `cargo build --locked` | pass |
| `cargo test --locked` | pass (all suites) |
| `cargo clippy --locked --all-targets -- -D warnings` | pass |
| `cargo run --locked --example gen_fixtures` + clean-tree check | pass (no diff) |
| GitHub-hosted CI on `main` (`e904db2`) | pass on `ubuntu-latest` |

## Acceptance criteria status (issue #69)

- [x] #72 completed; standard GitHub-hosted CI active on `main`.
- [x] Clean locked build and full gate verified at audited HEAD
  `e904db2`; the tagged revision's code is identical (docs-only delta),
  and all release changes — including this PR's docs — are re-audited
  (above).
- [x] `version = "0.1.0"`, `publish = false`, license MIT OR Apache-2.0
  confirmed in `Cargo.toml`; release notes drafted in
  `docs/release-notes-v0.1.0.md`.
- [x] Repository description `An experience graph for software
  factories.` and topics `software-factory ai-agents knowledge-graph
  neo4j relate rust` set.
- [x] Docs, assets and examples confirmed public-safe; no private data,
  no unsupported performance claims.
- [ ] **Owner:** final go/no-go decision and explicit approval before
  visibility change, tag and release.

## Assessment input — CONDITIONAL GO

The prior audit's verdict was *conditional GO after owner decisions*.
Escalation items 1–3 and 5 were accepted by the owner on PR #70; item 4
(`heapless` advisories) is open as issue #74. The delta re-audit found
no new blockers: the tree, fixtures, licenses, tracker delta and Actions
delta carry only previously accepted exposure classes. The conditional
GO therefore stands, pending:

1. **Owner decision on #74** — accept the documented
   unproven-reachability `heapless` risk, or bump the pinned `relate`
   revision before release.
2. **Owner approval** for the three publication actions below.

## Remaining owner-only actions

1. Record the #74 decision (accept or update `relate` and re-run the
   gate).
2. Change repository visibility to public.
3. Create tag `v0.1.0` on the `main` revision that merges this PR —
   audited HEAD `e904db2` plus this re-audited docs delta. If `main`
   advances further before tagging, re-audit that delta first.
4. Create the GitHub Release `v0.1.0` using
   `docs/release-notes-v0.1.0.md`.
5. Post-publication verification: confirm anonymous access to the repo
   and a green `CI` run on the release revision.
6. Optional housekeeping: remove the still-installed Blacksmith GitHub
   App if its `Proof` check is unwanted on public PRs (repo settings;
   noted on PR #73), and prune merged `issue-*` remote branches.
