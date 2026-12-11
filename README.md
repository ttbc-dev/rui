# rui

![rui hero illustration](assets/rui-hero.webp)

## An Experience Graph for Software Factories

Turning execution history into reusable, evidence-backed knowledge.

**Status: v0.1.0 — fixture-verified and exercised against a live taisan pilot.**
Five successful syncs accumulated real execution evidence across a producer
upgrade in December 2026. This is early operational evidence, not production
certification or proof of improved agent performance. See
[Live evidence](#live-evidence) and [What is verified](#what-is-verified--and-what-is-not).

## The problem

A software factory produces execution history every day: review
findings, the repair attempts that answered them, and the verifications
that checked each attempt. That history is the best evidence for how to
handle the next finding — but it stays locked in the tool that recorded
it, reachable only through live-status views that drop corrections,
folded attempts, and the exact head each check tested.

When a converge agent or a person faces a finding, the useful questions
are concrete: which past findings shared this invariant or category, what
was tried against them, and was the repair verified? Answering those
questions takes the recorded evidence, not a similarity guess.

## What rui builds

rui is a local CLI that pulls execution history from
[taisan](https://github.com/ttbc-dev/taisan) — the authoritative
execution record — through a read-only evidence export, normalizes it
into an experience graph, and searches that graph with provenance
intact. rui owns a rebuildable search index under one home directory; it
never writes to the source and never reads the source's internal store.

Evidence-backed means the graph carries only what the source asserted:

- Every node and edge keeps its full source identity —
  `(installation_id, store_epoch, source_id, revision)` — plus the body
  digest, assertion kind, fetch time, and artifact citations of the
  record it came from.
- Edges come only from relations the source declared, and each binds the
  exact endpoint revision the source named. A correction creates a new
  revision; an old verification is never rebound to a corrected head.
- Assertions distinguish `observed`, `source_claim`, `human_inference`
  and `model_interpretation`. Interpretation records never ground a
  match.
- Missing evidence commits as coverage rows, not as fabricated edges or
  silent absence. Every answer carries `last_sync`, `coverage` and
  `missing_conditions`, so a stale or partial index reads as stale or
  partial — never as a clean "nothing found".

![rui architecture](docs/diagrams/architecture.svg)

`sync` is a linear pipeline (`src/sync.rs`). It stages raw export pages,
validates the whole batch, verifies each artifact's SHA-256, normalizes
the records, and commits nodes, edges, coverage rows and the resumption
checkpoint in one Relate transaction. A failure anywhere before the
commit publishes nothing; a rerun re-fetches from the committed
checkpoint and produces no duplicates. The home layout, phase names and
the crash-recovery matrix are specified in
[`docs/architecture.md`](docs/architecture.md).

![the experience graph schema](docs/diagrams/experience-graph.svg)

Seven node kinds — Run, Requirement, Invariant, Finding, Remediation,
Verification, Outcome — carry the typed payloads above. Work records
collapse into `Run`, and Invocation and review-round records fold into
their run and findings; they are not independent nodes. The edge set is
closed: `VALIDATES` means "is the verification target", not success, and
it is only created when the tested head matches the repair's result
head.

### Relate's role

The graph lives in an embedded
[Relate](https://github.com/relatedb/relate) directory store at
`RUI_HOME/graph/` — no server, no separate database. Relate supplies the
one thing the sync boundary requires: old-or-new atomicity for the
commit transaction, so a crash mid-commit leaves either the whole
previous index or the whole new one. rui pins Relate to a public git
revision with default features disabled (`Cargo.toml`), wraps all store
access in `src/graph.rs`, and passes every wire-derived value into
Cypher as a bound parameter.

## Live evidence

In December 2026, rui ingested execution history from a live taisan pilot
over five successful syncs. The cumulative index grew as follows:

| Metric | First sync | Third sync | Fifth sync |
| --- | ---: | ---: | ---: |
| Evidence records | 595 | 1,586 | 5,492 |
| Graph nodes (including ledger and revision nodes) | 870 | 2,328 | 8,508 |
| Graph edges | 29 | 825 | 3,897 |
| Distinct artifact bodies | 450 | 1,030 | 2,690 |

The final snapshot (sequence 46,801) contained 69 works and 708 executions —
642 of those executions are automatic retries from three works that kept
re-enqueueing after their time budgets expired, so node growth overstates
knowledge gain. No duplicate wire records across syncs or missing referenced
artifact bodies were found. The producer was upgraded from v0.4.0 to v0.4.1
during the observation period. These are cumulative snapshot counts, not
per-sync output counts or a benchmark of retrieval quality.

### What the evidence reveals

In one anonymized acceptance-test run — a defect **intentionally seeded** on
the producer's smoke-test repository, not a natural product bug — the full
convergence lifecycle was recorded, and its relations exist as real graph
edges: review detected the defect (category `bug`), the judgment chose
`fix`, the repair produced head `3532438a`, two verifications passed
against exactly that head, a re-review's findings were dismissed as
by-design, and the run settled as `succeeded`:

```mermaid
graph LR
  E[execution] -->|HAS_REMEDIATION| R[repair — produced head]
  R -->|ADDRESSES| F[finding — category bug]
  V1[verification — pass] -->|VALIDATES| R
  V2[verification — pass] -->|VALIDATES| R
  E -->|HAS_VERIFICATION| V1
  E -->|HAS_VERIFICATION| V2
  E -->|HAS_FINDING| F2[re-review findings — dismissed]
  E -->|RESULTED_IN| O[outcome — succeeded]
```

This diagram is a selected subgraph of the stored experience graph; the
lifecycle's temporal order (review → judgment → repair → verification →
re-review → dismissal → outcome) is not itself an edge. Verification nodes
bind the exact `tested_head` they checked, and the repair is bound to its
produced artifact. These edges exist in the stored graph — see
[Current limits](#current-limits) for the retrieval caveat.

Newer exports also classify findings (`bug` / `data` categories) that
earlier data left null, and the newest repair-bound verifications now
materialize `VALIDATES`/`HAS_VERIFICATION` edges that earlier rounds
lacked entirely.

### Current limits

- **Graph persistence** — confirmed on the live pilot: five append-only
  delta syncs, atomic commits, resumable checkpoints.
- **Graph relationships** — confirmed on real data, partially: edges for
  repair-bound verifications now materialize, but 72 of 84 verification
  vertices still have no edges (non-repair checks stay unbound), and
  71 declared coverage rows remain. See
  [taisan#680](https://github.com/ttbc-dev/taisan/issues/680) and
  [rui#84](https://github.com/ttbc-dev/rui/issues/84).
- **Retrieval scalability** — `explain` now uses targeted record and
  link-revision lookups plus bounded incident-edge pages, so unrelated
  ledger growth does not spend its scan budget. High fan-out still returns
  a deterministic prefix with `truncated: true`. `history` and `recall`
  were not changed by this fix. See
  [rui#83](https://github.com/ttbc-dev/rui/issues/83).
- **Sync cost** — the producer export rebuilds full history per page; the
  last sync needed ~63 minutes and an explicit `sync_deadline_secs` raise.
  See [taisan#679](https://github.com/ttbc-dev/taisan/issues/679).
- **Agent integration** — future work: nothing feeds retrieved experience
  back to agents yet, and no improvement in agent performance has been
  measured.

The live dataset is not distributed. The synthetic quickstart below creates
a real persistent Relate store without requiring access to any live factory.

## Install

rui is a single Cargo package. Build it from the public repository:

```sh
git clone https://github.com/ttbc-dev/rui.git
cd rui
cargo install --path . --locked
```

This installs the `rui` binary into `~/.cargo/bin`. The toolchain is
pinned to Rust 1.99.1 by `rust-toolchain.toml`; install Rust via
[rustup](https://rustup.rs/) if needed. All dependencies resolve from
public sources — crates.io plus the pinned public Relate git revision.

To build without installing, run `cargo build --release --locked` and use
`target/release/rui` in place of `rui` below.

## Quickstart

This quickstart runs a real, successful sync end to end against
**synthetic evidence**: the committed fixture corpus replayed by
`tests/fake_taisan.py`, a tape-replay double of the taisan evidence CLI.
No real installation is touched. You need Python 3 on `PATH` for the
double only.

From the cloned repository:

```sh
# 1. Stage the synthetic tape the fake CLI replays.
DEMO=$(mktemp -d)
mkdir -p "$DEMO/tape"
cp tests/fixtures/taisan-evidence-v1/populated/export-page-*.json "$DEMO/tape/"
#    (renamed: the double only serves files named export-* / artifact-*)
cp tests/fixtures/taisan-evidence-v1/retry/delta-after-checkpoint.json \
   "$DEMO/tape/export-page-03.json"
cp tests/fixtures/taisan-evidence-v1/artifacts/fetch-observations.json \
   "$DEMO/tape/artifact-observations.json"
cp tests/fixtures/taisan-evidence-v1/artifacts/observations.json \
   "$DEMO/tape/artifact-observations.bin"
cp tests/fake_taisan.py "$DEMO/fake_taisan.py" && chmod +x "$DEMO/fake_taisan.py"
printf '[source]\n' > "$DEMO/source.toml"
: > "$DEMO/workloop.db"
export RUI_FAKE_TAISAN_TAPE="$DEMO/tape"

# 2. Create a fresh home and register the synthetic source.
rui init --home "$DEMO/home"
rui source add taisan --id demo --bin "$DEMO/fake_taisan.py" \
   --config "$DEMO/source.toml" --db "$DEMO/workloop.db" --home "$DEMO/home"
```

`init` creates `config.toml`, `graph/`, `objects/sha256/`, `receipts/`,
`staging/` and `lock` under the home. `source add` writes `config.toml`
only — `--config` and `--db` must each name an existing regular file
(the double ignores both); `--bin` is recorded verbatim and resolved
when the source is spawned.

```sh
# 3. Pull the recorded export and commit it to the index.
rui sync --source demo --home "$DEMO/home"
```

`sync` spawns the registered executable once per call — no shell — as
`... --config CONF --db DB evidence export [--after CHECKPOINT |
--cursor CURSOR] --limit 100` and `... --config CONF --db DB evidence
artifact --id ID --sha256 DIGEST --output PATH`, digest-verifies the
artifact bytes, and commits one atomic graph transaction. Expected
output (one `rui-output/1` document; fields elided with `…`):

```json
{"schema_version":"rui-output/1",…,"answer":{"status":"answered"},"bundles":[{"artifacts":1,"checkpoint":"checkpoint-populated","edges":22,"installation_id":"install-fixture","nodes":15,"pages":2,"records":45,"snapshot_seq":40,"store_epoch":"epoch-fixture","unchanged":false,…}],…}
```

```sh
# 4. Inspect the committed index.
rui status --source demo --home "$DEMO/home"
```

```json
{…,"answer":{"status":"answered"},"bundles":[{"checkpoint":"checkpoint-populated","installation_id":"install-fixture","snapshot_seq":40,"store_epoch":"epoch-fixture","synced":true,…}],…}
```

The populated tape's coverage — a purged history boundary, a finding
whose body the source never retained, an unavailable artifact — is
committed as coverage rows, and `status` lists them under
`coverage.rows`.

```sh
# 5. Retrieve.
rui history --source demo --finding rule-ledger-dup --home "$DEMO/home"
rui recall --source demo --category ledger --home "$DEMO/home"
rui explain --source demo --record repair-b --home "$DEMO/home"
```

`history` answers the repair attempts recorded for a finding, ordered by
attempt sequence, each with the verifications bound to it. The tape's
`rule-ledger-dup` finding answers `incomplete` with one bundle —
`repair-b` passed, verified by the bound `check-b` — and names why it is
not fully answered:

```json
{…,"answer":{"status":"incomplete"},"missing_conditions":["retained history starts at change_seq 3; earlier attempts may exist"],…}
```

`recall` takes exactly one of `--invariant ID` or `--category CATEGORY`.
`--category ledger` matches the finding's declared category and returns
the same attempt/verification evidence. `explain` expands one record —
here `repair-b` — into its typed view, its resolvable artifact citations
and its incident edges, answering `answered`.

```sh
# 6. Sync again: the tape's delta document commits the next revision.
rui sync --source demo --home "$DEMO/home"
rui history --source demo --finding rule-ledger-dup --home "$DEMO/home"
```

The second sync commits a one-record delta (`"records":1`,
`"checkpoint":"checkpoint-delta"`); `history` now returns two bundles —
the new `repair-c` (running, unconverged) alongside `repair-b`. The tape
is finite: once its recorded exports are consumed, another `sync` fails
as a classified source error (exit 3), never as a fabricated success.
Recreate the home to replay.

### Inspect the persistent Relate store

After the first or second successful sync, inspect the home created by the
quickstart:

```sh
ls -la "$DEMO/home/graph"
ls -la "$DEMO/home/receipts"
rui status --source demo --home "$DEMO/home"
rui explain --source demo --record repair-b --home "$DEMO/home"
```

The graph directory is the actual persistent Relate store, not a mock
database. The fake producer supplies synthetic evidence only; rui performs
the real validation, normalization and graph commit. Each CLI invocation
opens the committed index again, so the queries demonstrate persistence
across processes. Keep the home directory to inspect it later.

### Connect a compatible taisan installation

Register a real producer the same way, with its own executable and
config paths:

```sh
rui init --home /path/to/rui-home
rui source add taisan --id main \
   --bin /path/to/taisan --config /path/to/taisan.toml \
   --db /path/to/workloop.db \
   --home /path/to/rui-home
rui sync --source main --home /path/to/rui-home
```

`--config` is the producer's own configuration file and `--db` is the
producer store the source reads (taisan's `--db`, default
`workloop.db`); rui passes both paths verbatim on every call and never
parses them. Both are canonicalized to absolute paths at registration,
so the child never resolves its store relative to a working directory —
and a declared store path missing at sync time fails the run explicitly
(exit 4) instead of letting the producer create and sync an empty
store.

Compatibility is per installation. Confirm the binary offers
`evidence export` and `evidence artifact` (protocol `rui-evidence/1`)
before registering — `docs/source-contract.md` fixes the boundary. A
producer that does not speak the protocol fails `sync` as a classified
error (exit 2 or 3), never as a crash and never as a fabricated commit.

## Provenance and evidence gaps

Every answering command emits one `rui-output/1` JSON document on
stdout; errors write a typed reason to stderr and exit with a class code
(2 usage/schema, 3 source, 4 store/busy, 5 conflict). Each answer
carries:

- `answer.status` — `answered`, `incomplete`, `abstained` or
  `unanswerable`. A finding absent from the committed index is
  `unanswerable`; it is never reported as "does not exist in the
  source".
- `last_sync` — the committed checkpoint the answer was computed from,
  so a stale index is always visible.
- `coverage` — the gaps the source declared (purged history, unretained
  bodies, unavailable artifacts) plus relations the mapping could not
  place. Declared gaps commit alongside records; they are evidence, not
  failure.
- `missing_conditions` and `warnings` — why a claim could not be made,
  and non-fatal notes such as unretrievable artifacts.
- `truncated` / `dropped_bundles` — set when `--limit` (1–20, default 5)
  or a scan bound cuts the answer; a truncated answer never pretends
  completeness.

The full output and failure contract is in
[`docs/usage.md`](docs/usage.md); the per-condition classification table
is in [`docs/source-contract.md`](docs/source-contract.md).

## What is verified — and what is not

Three observed evidence tiers, kept separate on purpose:

- **Fixture verification.** The automated suite — protocol, normalize,
  graph, sync-recovery and retrieval contract tests over
  `tests/fixtures/`, plus the fake-executable suite in
  `tests/source_process.rs` and `tests/sync_status.rs` — gates every
  change. This is what CI runs.
- **Isolated real-CLI synthetic interop.** One manual run of the real
  consumer against a real, compatible producer CLI on a seeded synthetic
  store, recorded in
  [`docs/taisan-live-interop-acceptance.md`](docs/taisan-live-interop-acceptance.md)
  (issue #26). It exercised real process boundaries once; it is not a
  reproducible CI gate and not certification of any installed producer.
- **Live pilot ingestion and exploration.** Five successful syncs against
  a real taisan pilot accumulated execution evidence, as summarized in
  [Live evidence](#live-evidence). This establishes observed incremental
  ingestion and selected retrieval behavior, not general production
  readiness. Unattended continuous sync, broad retrieval effectiveness and
  automated reuse by agents remain unverified. Compatibility must still be
  checked per installation.

Correspondingly, rui makes no measured-improvement or
autonomous-learning claims. Retrieval is deterministic traversal of
source-asserted relations — no embeddings, no ranking model, no
feedback into the source. Whether the returned evidence helps is the
caller's judgment, by design.

## Commands

```sh
rui init [--home PATH]
rui source add taisan --id ID --bin PATH --config PATH --db PATH [--home PATH]
rui sync --source ID [--home PATH]
rui status --source ID [--home PATH]
rui history --source ID --finding KEY [--limit N] [--home PATH]
rui recall --source ID (--invariant ID | --category CATEGORY) [--limit N] [--home PATH]
rui explain --source ID --record KEY [--home PATH]
```

`--home` resolves the home; it defaults to `$RUI_HOME`, then `rui/`
under the XDG data directory. Exactly one source registers per home —
use a separate home for another installation. `sync` takes the exclusive
home lock; `history`, `recall`, `explain` and `status` take the shared
lock and answer strictly from the last committed index, never touching
the source. Unknown arguments are usage errors (exit 2).

## Documents

- [`docs/usage.md`](docs/usage.md) — reproducible command walkthrough on
  a new home, with the output and failure contract
- [`docs/architecture.md`](docs/architecture.md) — sync boundaries, home
  layout and crash recovery
- [`docs/source-contract.md`](docs/source-contract.md) — the taisan
  evidence boundary from the consumer side
- [`docs/project-plan.md`](docs/project-plan.md) — rui project plan and
  initial implementation spec
- [`docs/taisan-evidence-export-proposal.md`](docs/taisan-evidence-export-proposal.md)
  — the taisan-side evidence export API contract
- [`docs/taisan-live-interop-acceptance.md`](docs/taisan-live-interop-acceptance.md)
  — the isolated synthetic live-interop acceptance record (issue #26)
- [`docs/trials/2026-11-20-r5-small-trial.md`](docs/trials/2026-11-20-r5-small-trial.md)
  — a measured small trial: usage facts, failure classes and timings on
  synthetic evidence
- [`docs/shadow-retrieval-logging.md`](docs/shadow-retrieval-logging.md)
  — the `rui-shadow/1` logging wrapper in `examples/shadow-retrieval/`
  (issue #29)
- [`docs/dependency-licenses.md`](docs/dependency-licenses.md) —
  dependency license inventory

## Development

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The toolchain is pinned in `rust-toolchain.toml`.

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
