# v0.1.0 pre-publication checklist

Release preparation record for issue #69. Publication actions —
visibility change, tag creation, GitHub Release — are owner-only and are
not performed here. This document records the delta re-audit, the
quality-gate result, and the go/no-go assessment inputs.

## Delta re-audit record

The prior audit (`docs/oss-publication-readiness-audit.md`, issue #67)
covered `df1cb0a4ce25b883b494e8fe8e97bbcb4005301d` (`origin/main`,
2026-12-05). This re-audit covers the delta to the final release
candidate — `origin/main` `51a061e` (which already contains the merged
release PRs #75 and #76) plus this branch's docs-only follow-up — and
applies the same criteria: credentials, secrets and private production
data are zero-tolerance; historical process-trace names are
owner-accepted; current docs must not reference private repositories.

### Audited SHA set

| Surface | Revisions |
| --- | --- |
| Baseline (prior audit) | `df1cb0a4ce25b883b494e8fe8e97bbcb4005301d` |
| Delta commits on `main` | `03e74e95`, `1feb3fb0`, `a6f6013`, `dcee57f1`, `af1aaea`, `87068a8`, `ed17269`, `e558a56` plus merge commits `563c104a`, `c0b6ae25`, `e904db25`, `46f24511`, `51a061e9` |
| Audited HEAD | `51a061e98f3c19d8a622f995b9f35a04caad5224` (`origin/main`, 2026-12-06) — code identical to `e904db2`; every post-`e904db2` commit is docs-only |
| Merged PR heads (now ancestors of HEAD) | #70 `dcee57f1`, #71 `a6f6013`, #73 `af1aaea`, #75 `e558a56`, #76 `87068a8` |
| Follow-up delta (this branch) | docs-only updates to the two release docs recording the #74 owner decision and this final re-audit; scanned by this re-audit (below) |
| Release (tagged) revision | the `main` revision that merges this follow-up (audited HEAD `51a061e` plus this docs delta); if any other change lands on `main` first, its delta must be re-audited before tagging (issue #67 recheck clause) |
| Remote refs delta | 14 head branches — `issue-68`/`issue-69` pruned on merge; `issue-59`, `issue-67`, `issue-72` merged but not yet pruned; 0 tags; 0 open PRs |
| Tracker delta | issues #67, #68, #69, #72, #74 (bodies + comments); PRs #70–#76 (bodies, comments, reviews) |
| Actions delta | 10 retained `CI` runs, all succeeded; merge runs on `46f2451` and `51a061e` executed on GitHub-hosted `ubuntu-latest`; **0 Actions artifacts** (`gh api repos/ttbc-dev/rui/actions/artifacts` → `total_count: 0`) |

### Delta findings

- **Credentials / personal data / production evidence: none.** The
  delta diff was scanned for credential shapes, personal paths, emails,
  IP literals and non-public URLs. The only URLs added are public
  (`github.com/ttbc-dev/*`, `github.com/relatedb/relate`, `rustup.rs`,
  the SVG namespace). The literal authorship email the audit doc had
  introduced was removed by `dcee57f` before merge.
- **Private-system names: reduced, not grown.** PR #76 (`87068a8`)
  generalized the literal private-system identifiers in
  `docs/oss-publication-readiness-audit.md` to role names ("the worker
  system", "the orchestration system", …) and recorded the owner
  acceptance of the historical traces. The literal identifiers that
  remain in the delta — trailer keys (`Worker-Run`, `Worker-Job`, …),
  the owner's public handle `shimpeiws`, marker names (`shadow-review`,
  `codesmith`) — appear only inside audit prose naming the accepted
  classes (B1–B14), the same self-referential convention the owner
  accepted. No code, README, SVG or workflow change adds a
  private-system reference, and the generalized audit adds **no new**
  private-system names to the public artifact surface.
- **Tracker delta: same accepted classes.** New issue bodies are clean
  English. New PR surfaces carry the already-audited marker classes
  (`shadow-review` JSON markers, `codesmith` footer) — all review
  findings were resolved or explicitly owner-accepted before merge. PR
  #76's thread records the owner acceptance of escalation items 1–3
  and 5; the #74 decision is recorded below.
- **Actions delta: no new exposure, no artifacts.** Six runs executed
  on the Blacksmith runner before the #73 merge (vendor runner metadata
  only — VM hostnames, an ephemeral debug line; tokens masked). All
  subsequent runs — `af1aaea`, `e904db2` and the merge runs `46f2451`,
  `51a061e` — executed on GitHub-hosted `ubuntu-latest`. New logs
  contain no `shimpeiws/rui` echoes: finding B14 does not grow, and no
  further Blacksmith runs are produced. **No Actions artifacts exist**
  (`gh api repos/ttbc-dev/rui/actions/artifacts` → `total_count: 0`), so
  nothing outside retained run logs can leak.
- **Dependencies: advisories accepted as residual risk (owner
  decision).** No `Cargo.toml`/`Cargo.lock` change in the delta. The
  owner has **accepted** the §C advisory posture (`heapless` soundness
  advisories; `chrono`/`chrono-tz` maintenance status, all via the
  pinned `relate` revision) as residual risk: the static reachability
  analysis is not a formal safety proof, `relate` stays pinned, and
  issue #74 remains open as the upstream-update tracker.
- **Fixtures: unchanged.** No fixture or sample-data change in the
  delta.
- **Release docs delta: clean.** The only content the tagged revision
  adds over audited code HEAD `e904db2` is docs: the two release docs
  from #75, the audit generalization from #76, and this branch's
  follow-up updates to the same two files. All were scanned with the
  same zero-tolerance criteria: no credentials, personal data,
  private-system names or non-public URLs. The delta adds no buildable
  surface, so the quality-gate result below covers the release
  revision's code; the tagged commit itself is still checked by
  post-publication CI (owner action 4).

## Quality gate

The gate ran at `e904db2`. Code is identical between `e904db2` and
audited HEAD `51a061e` (all intervening commits are docs-only), so the
gate result carries to the release revision's code.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | pass |
| `cargo build --locked` | pass |
| `cargo test --locked` | pass (all suites) |
| `cargo clippy --locked --all-targets -- -D warnings` | pass |
| `cargo run --locked --example gen_fixtures` + clean-tree check | pass (no diff) |
| GitHub-hosted CI on `main` (`e904db2`, `46f2451`, `51a061e`) | pass on `ubuntu-latest` |

## Acceptance criteria status (issue #69)

- [x] #72 completed; standard GitHub-hosted CI active on `main`.
- [x] Clean locked build and full gate verified at audited HEAD
  `51a061e` (code identical to `e904db2`, where the gate ran — docs-only
  delta); all release changes — including the release docs and the
  audit generalization — are re-audited (above).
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
All escalation items are now dispositioned: items 1–3 and 5 were
accepted by the owner (recorded in the audit by PR #76), and item 4 —
the §C dependency advisories — is **accepted as residual risk** (owner
decision, 2026-12-06): `relate` stays pinned, the static reachability
analysis is understood to be not a formal safety proof, and issue #74
remains open as the upstream-update tracker. The delta re-audit found
no new blockers: the tree, fixtures, licenses, tracker delta and
Actions delta (including zero artifacts) carry only previously accepted
exposure classes. The conditional GO therefore stands, pending only:

1. **Owner approval** for the publication actions below.

## Remaining owner-only actions

The #74 decision is recorded above: accepted residual risk, `relate`
stays pinned, #74 remains open as the upstream-update tracker.

1. Change repository visibility to public.
2. Create tag `v0.1.0` on the `main` revision that merges this
   follow-up — audited HEAD `51a061e` plus this re-audited docs delta.
   If `main` advances further before tagging, re-audit that delta
   first.
3. Create the GitHub Release `v0.1.0` using
   `docs/release-notes-v0.1.0.md`.
4. Post-publication verification: confirm anonymous access to the repo
   and a green `CI` run on the release revision.
5. Optional housekeeping: remove the still-installed Blacksmith GitHub
   App if its `Proof` check is unwanted on public PRs (repo settings;
   noted on PR #73), and prune merged `issue-*` remote branches.
