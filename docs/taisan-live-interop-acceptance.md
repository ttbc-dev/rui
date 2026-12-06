# Live taisan interop acceptance record

Acceptance run for the live-producer gate (tracking issue #26, task T4 of the
evidence-export proposal). This record covers a run against a locally built
`taisan` executable serving `rui-evidence/1` — not the fixture corpus. All
state was synthetic and throwaway; no real installation, lane, or operator
data was touched.

Provenance: this documents a one-time manual acceptance run executed
against synthetic state. It is not reproduced by CI; CI evidence is the
regression tests added on this branch, and the gate evidence is the
recorded outcome below. Exact producer/consumer revisions and the
private execution artifacts (seeds, argv audit, transcripts) are
retained outside the published tree per #26; none are committed here.

> Historical scope: the sections through "Operational notes" record an
> earlier one-time run whose tested revisions were consumer
> `7b3d347f8940a82cd4c316c89d0678e4bb4bd9d2` and producer
> `2fb5c9b725837a08492c58df53c0fd8da28a976a`. Result statuses in that
> earlier-run record are kept as originally recorded for that revision
> pair; they are not a fresh approval of any later revision. The dated
> section at the end records a narrower follow-up against the final PR
> #50 merge revision.

## Method

- Producer: `taisan evidence export` / `taisan evidence artifact` built from
  source at the merge that landed the T2/T3 evidence work (protocol
  `rui-evidence/1`).
- Consumer: this branch's `rui sync` / `status` / `history` / `recall` /
  `explain`.
- Store: a throwaway SQLite store seeded through the store's own append-only
  effect log with synthetic history — works `w-ledger-1`, `w-cache-2`,
  `w-marker-3`; finding occurrences `occ-flaky`, `occ-order`, `occ-stale`;
  repair attempts `art-f-a`, `art-f-b`; verifications `v-a-*`, `v-b-*`.
  Seeded phases covered an initial import, a delta with a correction
  judgment and a repair revision, and a single-record insert used as a
  mid-pagination write.
- Audit: every producer invocation was logged by an argv-recording shim, and
  the store's `event_log` was checked for unexpected growth.

## Consumer defects found by the live run

Two consumer-side contract violations surfaced only against the real
producer; both are fixed on this branch with regression tests.

1. `validate_page_sequence` rejected any revision-scoped gap naming an
   emitted record. The frozen protocol requires exactly that shape: a
   finding whose `body` is null must carry an exact revision gap of class
   `body`, and a work whose `intent` is null one of class `intent`. The
   fix recorded on this branch accepted a gap on an emitted record only
   when it named evidence the record actually lacks. That stricter
   contrapositive was itself later identified as a defect and removed
   (#79): the recorded run exercised the required direction only, the
   freeze never prohibited additional producer-declared coverage, and the
   rule rejected a valid live export — declared gaps on emitted revisions
   are now accepted in any evidence class.
2. `validate_artifact_receipt` required `sources`/`as_of` on accepted
   artifact receipts. The frozen protocol states artifact receipts omit
   both fields (accepted exports carry them). Validation now requires their
   absence, and the generated artifact-fetch fixture was corrected — it had
   carried the fields.

## Results

| # | Criterion | Result |
| --- | --- | --- |
| 1 | Repeated live sync adds no records; checkpoint advances only after commit | Pass |
| 2 | Finding, repair, and check identities plus heads resolve to evidence end to end | Pass |
| 3 | Unavailable history stays visible as gaps naming tested revisions | Pass |
| 4 | Zero write operations against the producer; audit shows export/artifact only | Pass |
| 5 | Artifact retrieval honors descriptors; absent/invalid give explicit errors, no substitution | Pass |
| 6 | Live evidence reported separately from fixture evidence | Pass |

### 1. Sync idempotency and commit ordering — pass

- Initial full sync committed 33 records (14 nodes, 16 edges, 11 verified
  artifacts) at snapshot watermark 13, then a delta sync committed 34
  records across 5 pages at watermark 28. These counters are distinct
  measures, not additive parts of one total: records counts delivered
  entity/link revisions, nodes and edges count the normalized domain
  batch, and artifacts counts fetched and verified descriptors.
- An immediate repeated sync returned `unchanged: true` with 0 records, 0
  edges, 0 artifact fetches; the checkpoint advanced only through a
  committed empty delta.
- A sync that failed wire validation and a sync that failed mid artifact
  fetch each left no committed checkpoint — the next successful sync
  resumed from the same stored checkpoint and re-fetched the same pages.

### 2. Identity and head resolution — pass

- `history` on the seeded finding key resolved occurrence → repair attempt
  (`art-f-a`, revisions r1 and r2 across the correction) → verification
  checks (`v-a-0` pass, `v-a-1` fail, `v-a-2`) with `Validates` edges,
  tested/result heads, and per-record provenance citing `event:<seq>`
  artifact digests.
- `history` on the delta-imported finding resolved `art-f-b` /
  `head-fix-b2` / `v-b-0` the same way.
- `explain` on a verification record returned its typed view, incident
  edges, and artifact citations.

### 3. Declared gaps — pass

- Every finding occurrence exported `body: null` plus an exact
  revision-scoped `not_recorded`/`body` gap; rui preserved all of them as
  coverage rows. `recall` therefore abstained and named each missing
  condition rather than fabricating matches — the intended gap semantics.
- After the store's earliest retained rows were removed, a fresh-home full
  sync imported the retained tail (18 records, 3 pages) with a
  `retention_expired`/`history` gap at `before_seq` equal to the new
  retained boundary, plus relation gaps naming the exact unrecoverable
  endpoint revisions.
- A delta request against a checkpoint older than the retained boundary
  failed explicitly with `checkpoint_expired` (exit class 5).

### 4. Read-only audit — pass

- Consumer invocations in the argv audit use `evidence export` and
  `evidence artifact`; the overall log also includes non-mutating
  `--help` probes. No worker, refresh, or submit command was requested
  by the consumer.
- Separately, the harness itself mutated the store: the shim
  deliberately seeded one record mid-pagination to test snapshot
  stability, and the retention step deliberately removed rows. Those
  were experimental writes by the harness, not consumer API reads. No
  claim is made here of independently proven per-sync event-log
  invariance or an unchanged watermark across the earlier run.

### 5. Artifact retrieval — pass

- All declared `available` descriptors were fetched, digest-verified, and
  stored as content-addressed objects (11 + 13 + 6 + 1 fetches across the
  run); repeated descriptors were identical.
- Direct producer checks: an unknown artifact id returned
  `artifact_unavailable` (exit 5), a wrong digest returned
  `digest_mismatch` (exit 5), and an existing `--output` destination
  returned `usage` (exit 2). No partial or substitute bytes were written.

### 6. Live vs fixture separation — pass

- This record describes only the live run. The fixture corpus under
  `tests/fixtures/` remains the fixture-evidence path and was used solely
  for regression tests of the two consumer fixes above.

## Operational notes

- The producer resolves its default `--db workloop.db` relative to the
  child process working directory; the consumer does not set a working
  directory or pass `--db`. The accepted run therefore invoked `rui` from
  the installation directory. A source configuration that cannot express
  the store location is a follow-up usability gap, not a protocol failure.
- Live `recall` abstains on this history because the producer does not
  retain finding body text or category labels; the abstention names the
  gaps, which is the contract-correct outcome.

## 2026-11-20 final PR #50 revision follow-up

Status: evidence submitted for owner acceptance.

A narrow follow-up run was executed against the final merged revisions
using isolated real CLIs on a copied synthetic store — not fixture-only
evidence, and not production certification. The raw capture artifacts
are retained outside the published tree; only basenames, synthetic ids,
and revision/digest values are cited here.

| Component | Revision | Binary SHA-256 |
| --- | --- | --- |
| Consumer `rui` (PR #50 merge) | `8a3021fe5fec8c09720e802d58be508a615cadb9` | `54796ad9cc5817f2aa93fedb3dd76118619730ffe015aa1f6efa3388b8fa3b71` |
| Producer `taisan` (PR #296 merge) | `2fb5c9b725837a08492c58df53c0fd8da28a976a` | `b4c57da1e1b3a7b2a2d69f94ceed57c0f267ddcc0d676b89edf05a938b945dba` |

The docs branch containing this section is not itself a measured
runtime revision; the table above pins what was actually run.

### Capture disclosure

- The first follow-up capture (`followup_capture.py`) is a **failed
  consumer CLI capture**: it invoked `rui` without the required
  `--source` selector, so its outer script exit 0 does not represent
  successful consumer `sync`/`status` commands. It is preserved as a
  failed attempt, not erased or presented as success. The direct
  producer `artifact` subcommand outputs it recorded remain usable as
  separate results for criterion 5.
- The corrected consumer-only capture (`followup_consumer_v2.py`)
  supplies `--source synthetic-followup` and completed with script exit
  0. Its fault-source leg uses a wrapper that injects an artifact-call
  exit 3 — a test-side transport failure, not a real producer failure
  and not a full transaction-crash test.

### Acceptance evidence mapping

| Criterion | Earlier-run evidence | Final PR #50 revision follow-up | Remaining limitation |
| --- | --- | --- | --- |
| 1. Sync idempotency and commit ordering | Historical record: immediate repeated sync returned `unchanged: true` with 0 records/edges/artifact fetches; checkpoint advanced only through committed deltas; failed syncs left no committed checkpoint | `sync` exit 0 with state `null` → `committed`; repeat `sync` exit 0, `unchanged: true`, records/nodes/edges/artifacts each 0; injected artifact fault exit 3 `InvalidJson` after the logged artifact call, with `last_sync`/checkpoint `null` and `synced: false` before and after | Narrow checkpoint observation on one injected fault; not a crash/transaction-failure test and does not reprove all fault modes |
| 2. Identity and head resolution | `history`/`explain` resolved occurrence → repair r1/r2 correction → verification checks with `Validates` edges and artifact citations | Not rerun on the final revision | Earlier-run consumer revision differs; no claim that all identity scenarios were tested on the final merge |
| 3. Declared gaps | Retention gaps, `checkpoint_expired`, stale-checkpoint and relation-gap revisions recorded | Final run copied the retained synthetic history and named the final revision; no new retention/delta/mid-pagination experiments and no recomputation | No new retention-expiry, delta, or mid-pagination scenario transitions; no claim of rerunning all historical gap scenarios |
| 4. Read-only property | Consumer export/artifact; overall audit includes `--help`; store changes from deliberate experimental seeding/retention are separate | Follow-up source argv contains `export`/`artifact` only, with no mid-write injector or seeding; all recorded producer `event_log` fingerprints unchanged before/after each command | Fingerprints cover the logical `event_log` columns only — not DB/WAL/cache byte-level immutability; no blanket unchanged-watermark claim for the earlier run |
| 5. Artifact retrieval | Historical run observed descriptor-honoring fetches and explicit errors for absent/invalid ids | Separate direct-producer follow-up on the same pinned final builds: valid exit 0, absent exit 5, wrong-digest exit 5, existing-target exit 2; recorded valid descriptor digest/length matched, missing/wrong-digest produced no output, existing destination sentinel unchanged. Frozen results, not rerun in the consumer-only v2 capture | No new artifact measurements; not a full consumer positive-scenario replay |
| 6. Live vs fixture separation | Record describes only the live synthetic run | Real CLIs on copied synthetic history kept separate from fixture evidence; the initial failed CLI capture is disclosed and the corrected capture recorded separately | Absent live access must be reported as unavailable; no availability claim for untested installations or production; owner approval remains required |

### Warning behavior on a stateless store

The `status` warning recorded after the injected artifact fetch failed,
before the first successful sync, is a filesystem/graph guard: it fires
when the store directory is non-empty while `SourceState` is `None` —
it does not probe domain-record existence (see `src/cli.rs:822-867`).
Separately, the no-sync regression test
`cli_status_warns_on_stateless_non_empty_store`
(`tests/sync_status.rs:184-214`) demonstrates the same guard on a fresh
`GraphStore::open` home that has never synced. In the fault leg, the P3
artifact-fetch error returns before normalize and P5 commit, and
`write_batch` commits records and `SourceState` in the same transaction,
so the warning alone is neither a #26 blocker nor proof of pre-commit
publication. Explicit limitation: no separate read-API non-publication
probe was run on the exact failed home; the warning wording is a
follow-up candidate and is unchanged here.

Owner acceptance is still required. This section records evidence; it
does not close the issue, does not declare all six criteria met on the
final revision, and is not production certification.
