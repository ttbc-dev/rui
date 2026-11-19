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
   check now accepts a gap on an emitted record only when it names evidence
   the record actually lacks; a gap contradicting present content is still
   rejected.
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
  records across 5 pages at watermark 28.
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

- The argv audit contains only `evidence export` and `evidence artifact`
  invocations — no worker, refresh, submit, or mutation command.
- The store's append-only log gained no rows from consumer activity; its
  row count and watermark were unchanged by every sync.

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
