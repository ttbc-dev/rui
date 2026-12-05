# OSS publication readiness audit

Audit record for issue #67: establish whether `ttbc-dev/rui` can safely
become public. This is an audit, not a publication action — no
visibility change, history rewrite, or production deployment is
authorized or performed.

## Audited revision

| Component | Value |
| --- | --- |
| Audited HEAD | `df1cb0a4ce25b883b494e8fe8e97bbcb4005301d` (`origin/main`, 2026-12-05) |
| Remote refs | `main` + 12 `issue-*` branches, 0 tags, 31 `refs/pull/*/head` |
| Reachable commits | 166 across all refs (164 on `main`, plus `a9439b6` on `issue-21-agent`, `81df28e` on `issue-59-rui-hero`); all 31 PR heads are ancestors of a published ref |
| Unique blobs scanned | 502 |
| Tracker surface | 37 issues (all bodies + comments), 31 PRs (bodies, issue comments, review comments, reviews), 0 releases, 2 milestones |
| Actions surface | 122 runs of the `CI` workflow (2026-11-17 → 2026-12-04), all logs retrieved and scanned |

## Method

- **Tree and history, content level.** Every unique blob reachable from
  every ref (including `refs/pull/*` heads, fetched explicitly) was
  scanned for: personal paths (`/Users/*`, `/home/*`, `.herdr`,
  `src-jj`), private-system names (`shimpeiws`, `coding-worker`,
  `hermes`, `herdr`, `devflow`, `Worker-*`, `poteto`, `pstack`),
  credential shapes (`-----BEGIN * PRIVATE KEY`, `ghp_`, `github_pat_`,
  `gho_`, `sk-`, `AKIA`, JWT), email addresses, URLs, IP literals, and
  SSH/git remotes. All commit messages and author/committer identities
  were scanned the same way. File inventories across all history were
  enumerated (`git log --name-only`) to catch deleted-but-retained
  artifacts.
- **Secret scan.** `gitleaks 8.30.1` in `dir` mode on the working tree
  and in `git` mode across the default history (122 non-merge commits —
  merge commits introduce no new blobs) plus the two commits reachable
  only from unmerged remote branches.
- **Tracker scan.** Issue/PR bodies, issue comments, review comments
  and review bodies were fetched through `gh api` and scanned with the
  same pattern set.
- **Actions logs.** All 122 retained run logs were downloaded through
  `gh api .../logs` and scanned for the same classes.
- **Fixture provenance.** `tests/fixtures/taisan-evidence-v1/` is
  produced by the committed generator `examples/gen_fixtures.rs`, and CI
  enforces that committed fixtures match generator output exactly.
  Fixtures, `docs/trials/*.jsonl`, `examples/shadow-retrieval/` and
  `assets/` were inspected for real-looking identifiers, paths and
  provenance.
- **Dependencies.** `cargo metadata --locked` enumerated the full
  resolved graph (149 non-local packages). License expressions were
  taken from each package manifest; the pinned `relate` revision was
  verified against the upstream repository at
  `295cf6a9441f797783e3fe88b6206b8ad4016219` (public, Apache-2.0, with
  `THIRDPARTY-NOTICES.md` present at that revision). Vulnerability
  screening used the OSV `querybatch` API over every resolved
  crate/version pair (`cargo-audit` is not installed in this
  environment; OSV serves the same RustSec advisory data).

## Findings

### A. Credentials, secrets, personal data — none found

No credential, token, private key, email address (other than commit
authorship metadata), personal filesystem path, internal hostname, or
non-public URL appears in any blob, commit message, tracker body, or
Actions log. GitHub masks the checkout token as `***` in every CI log.
No production data, real execution history, or real store content is
committed anywhere — fixtures and trial logs carry only invented
identifiers (`install-fixture`, `epoch-fixture`, `finding-a`,
`work-ledger-check`, …).

### B. Private-system references — pervasive at history and tracker level (owner decision)

The repository was built by the owner's private automation
(`coding-worker`/`devflow`/`shadow-review`), and that provenance is
recorded in places that publication would expose. None of it is a
credential; the exposure is internal tooling names, run/episode
identifiers and model names.

| # | Class | Where | Removable by ordinary edit? |
| --- | --- | --- | --- |
| B1 | `Produced-By: coding-worker devflow converge` trailer | 12 commit messages | No — history |
| B2 | `Converge-PR: shimpeiws/rui#N`, `Converge-Round: N` trailers | several commit messages | No — history |
| B3 | `Worker-Run`, `Worker-Job` (`devflow-shimpeiws+rui-issue-27`), `Worker-Adapter: dsh`, `Worker-Model: opencode-go/deepseek-v4.1-flash`, `Patch-Sha256` trailers | 1 commit message | No — history |
| B4 | Author/committer `coding-worker-fresh-coder[bot]` | 13 commits | No — history |
| B5 | Merge subjects `Merge pull request #N from shimpeiws/issue-*` | 14 merge commits | No — history |
| B6 | `shimpeiws/taisan@2fb5c9b` producer coordinate | 1 commit message | No — history (but resolves: taisan is now public at `ttbc-dev/taisan`) |
| B7 | `hermes-setup` named in an old revision of `docs/shadow-retrieval-logging.md` | historical blobs only; scrubbed at HEAD by `d77b063` | No — history |
| B8 | `<!-- devflow:plan=... item=... -->` markers | 19 issue bodies (#9–#27) | Yes — issue body edit |
| B9 | `<!-- devflow-converge {...} -->` / `<!-- devflow-propose {...} -->` markers, `check:coding-worker-review-quality@<hash>` names | issue comments on #2–#7, #26, #29; PR comments on #38–#41, #50, #52, #53, #65 | Yes — comment edit/delete |
| B10 | `<!-- shadow-review {...} -->` JSON markers | ~250 inline review comments across ~23 PRs, posted by `coding-worker-shadow-review[bot]` | Yes — comment edit/delete (mass) |
| B11 | "coding-worker lane" prose + `shimpeiws/rui` URL + internal cross-ref `(#590)` | issue #54 body | Yes — issue body edit |
| B12 | `hermes-setup`, `MODEL: opencode-go/deepseek-v4.1-flash`, run/job IDs | PR #52 body, PR #53 body | Yes — PR body edit |
| B13 | `shimpeiws/rui` PR URLs | PR #55 body, assorted comments (~40 occurrences) | Yes — comment/body edits (also harmless: redirects to `ttbc-dev/rui` post-transfer) |
| B14 | `repository: shimpeiws/rui` echoes | all 122 retained Actions logs (pre-transfer repo name) | No — logs are immutable; expire by retention or delete runs |

`shimpeiws` itself is the owner's public GitHub handle and appears in
commit authorship (`shin <shimpeiws@gmail.com>`) regardless of any of
the above; that is normal for OSS authorship. `taisan` is public at
`ttbc-dev/taisan`, so `shimpeiws/taisan` references resolve to a public
repository. `coding-worker` resolves to a **private** repository
(`shimpeiws/coding-worker`); its name appears only in prose/markers,
never as a working URL.

### C. Dependency advisories — real findings, upstream-bound

OSV/RustSec screening of all 149 resolved non-local packages:

| Package | Version | Advisories | Path | Assessment |
| --- | --- | --- | --- | --- |
| `heapless` | 0.8.0 | RUSTSEC-2026-0574…0582 (9 advisories: use-after-free, UB, race, broken invariants; fixed in 0.9.x) | `relate` → `relate-executor` → `rstar` | Real soundness advisories in a transitive dep. Reachability through rstar is unproven either way; no rstar release bumps heapless yet. Remediation is an upstream `relate` revision bump — owner decision. |
| `chrono` | 0.4.45 | RUSTSEC-2026-0543 (unmaintained) | `relate-core` → `chrono-tz` → `chrono` | Informational (maintenance status), not a vulnerability |
| `chrono-tz` | 0.10.4 | RUSTSEC-2026-0555 (unmaintained) | `relate-core` | Same |

All advisory-bearing crates arrive only through the pinned `relate`
revision; `rui` has no direct dependency on them.

### D. License audit — clean

License expressions across the resolved graph: 97 `MIT OR Apache-2.0`,
17 `Apache-2.0`, 10 `MIT`, 7 `Apache-2.0 WITH LLVM-exception OR
Apache-2.0 OR MIT`, 6 `Apache-2.0 OR MIT`, 3 `Unlicense OR MIT`,
2 `MIT/Apache-2.0`, 2 `MIT OR Apache-2.0 OR LGPL-2.1-or-later`
(`r-efi` — permissive options available, and it is a UEFI-only
transitive dep not linked on supported targets), 2 `BSD-2-Clause OR
Apache-2.0 OR MIT` (`zerocopy*`), 2 `(MIT OR Apache-2.0) AND
Unicode-3.0` (`unicode-ident`, `unicode-normalization` — Unicode-3.0 is
a permissive notice license), 1 `Zlib` (`foldhash`), 1 `Zlib OR
Apache-2.0 OR MIT` (`tinyvec`), plus `dashmap` (MIT) and the `relate`
workspace crates (Apache-2.0, verified at the pinned revision including
`THIRDPARTY-NOTICES.md`).

No copyleft-only, proprietary, or unlicensed dependency. All licenses
are compatible with the project's MIT OR Apache-2.0. Standard
notice-preservation obligations apply when redistributing binaries;
the crate sources carry their own license texts via crates.io, and
`relate` carries `THIRDPARTY-NOTICES.md` for its bundled notices. No
unresolved obligations.

The project's own licensing is intact: `LICENSE-MIT`, `LICENSE-APACHE`,
`publish = false`, and the hero illustration's separate terms in
`assets/LICENSE.md` (which intentionally names the owner's public
handle `@shimpeiws` as the contact).

### E. Operational notes (non-blocking)

- CI runs on the owner's Blacksmith runner
  (`blacksmith-4vcpu-ubuntu-2604`, `useblacksmith/checkout@v1`) —
  publication does not leak anything, but contributor CI is billed to
  the owner's Blacksmith account; a fork PR surface review is advised
  before flipping visibility.
- A `codesmith` Blacksmith app footer appears on PR #66 — a public
  vendor link, not a secret.
- `graft/` and `.DS_Store` are gitignored; the local `graft/.cache`
  files in contributor checkouts never publish.
- Historical debris: a stray review-template file named `fb60136` was
  committed in `36e61ec` and deleted in `1c10488` (benign content);
  an early Japanese-language revision of `docs/project-plan.md` exists
  in history. Both are retained history only.

## Scan coverage and limitations

- **Covered:** all 166 commits on all 13 remote head branches and all
  31 PR-head refs (no dangling PR commits); every unique blob; every
  commit message and identity; all issue/PR bodies, comments and
  reviews; all 122 retained Actions logs; releases (none) and
  milestones (2, benign titles).
- **gitleaks scope:** non-merge commits only (merge commits contain no
  new blobs; blob-level custom scanning covers everything gitleaks'
  commit iteration might skip).
- **Not covered / out of reach:** deleted remote branches whose objects
  may still be retained by GitHub (`git rev-list --all` can only see
  refs that exist); GitHub issue/comment *edit history* (the audit sees
  current bodies; prior edits are not exposed by the API); comments on
  closed/locked surfaces beyond the API; repository settings, secrets
  stores and deploy keys (none are committed; Actions logs show only
  masked tokens).
- **Advisory screening** used OSV rather than a locally installed
  `cargo-audit`; the advisory dataset is the same RustSec feed.
  `cargo-audit` in CI would give repeatable in-repo evidence.
- **heapless reachability:** the advisories are unconditional
  soundness/UB issues; whether rstar's API surface reachable from
  `relate-executor` exercises the affected types was not proven either
  direction.

## Verdict

**NO-GO for an immediate visibility flip; conditional GO after owner
decisions.** No credentials, personal data or production evidence exist
anywhere in the published surface — the content itself is safe to
release. But the acceptance criterion on private repository references
is not met as-is: private-automation references (`coding-worker`,
`devflow`, `shadow-review`, `hermes-setup`, worker model names, run and
episode IDs) saturate commit messages/authorship and several hundred
issue/PR comments, and removing them is not possible through ordinary
in-tree edits.

### Escalation — owner decisions required before publication

1. **Commit-message/authorship provenance (B1–B6).** Immutable without
   history rewrite. Options: accept as-is (recommended — it documents
   how the code was produced and leaks nothing sensitive) or rewrite
   history before flipping visibility. This audit does not authorize a
   rewrite.
2. **Tracker automation metadata (B8–B13).** ~300 editable bodies and
   comments carry `devflow`/`shadow-review`/`coding-worker` markers.
   Options: accept, or mass-redact — noting that redaction destroys the
   automation's own records and cannot remove the bot identities
   (`coding-worker-fresh-coder[bot]`, `coding-worker-shadow-review[bot]`)
   from authorship anyway.
3. **Actions log name echoes (B14).** Immutable; expires on retention
   or by deleting runs. Recommend accept.
4. **heapless advisories (C).** Bump the pinned `relate` revision once
   upstream moves `rstar`/`heapless` forward, or record acceptance of
   the documented, unproven-reachability risk.
5. **Historical debris (E).** Accept retained `fb60136`/Japanese
   project-plan blobs, or include in any history rewrite chosen in (1).

If the owner accepts items 1–3 and 5 as-is (they disclose process, not
secrets), and records a decision on 4, this repository is **GO** for
public release: the tree, fixtures, licenses and scan surface are
clean, and any subsequent release change re-triggers this audit per
issue #67's recheck clause.

## Boundaries

- This audit inspected the repository as of `df1cb0a`; any later change
  is out of scope until re-audited.
- Sensitive values were never reproduced: findings are cited by
  location and class only.
- No issue/PR body, comment, workflow, ref or visibility setting was
  modified; no history rewrite was performed.
