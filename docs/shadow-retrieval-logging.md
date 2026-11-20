# Shadow retrieval logging (`rui-shadow/1`)

Shadow logging for issue #29: a fail-open wrapper that sits between a
Converge-style caller and `rui`, and appends one structured JSON-lines
record per retrieval plus later repair/verification outcome records. It
is read-only toward the producer and the caller's decision path — the
only writes it performs are its own log lines and the `rui sync`
refresh of rui's own committed index, which is rui's normal designed
write path and writes nothing to the source. It changes no decision —
it observes `rui` invocations and records what came back, so retrieval
usefulness can be analyzed later from the log alone.

Deliverables:

- `examples/shadow-retrieval/shadow_retrieval.py` — the wrapper
  (Python 3 stdlib only, no dependencies).
- `examples/shadow-retrieval/run-synthetic-demo.sh` — reproduces the
  example log against a synthetic store.
- `examples/shadow-retrieval/sample-log.jsonl` — the verbatim output of
  that run.

## Non-goals

- No change to Converge decisions, the adopting caller's code, or rui's
  CLI contract. The wrapper never feeds anything back into a decision.
- No causal claim that retrieval helped. Records carry enough identity
  to correlate a finding, a retrieval, and a later outcome; whether the
  retrieval was useful is an analysis question, not a log claim.
- No private data in the log (see Privacy).

## Wrapper contract

```text
shadow_retrieval.py retrieve --home PATH --source ID --finding KEY
    [--finding-id ID] [--invariant ID | --category CAT] [--limit N]
    [--rui-bin PATH] [--log PATH] [--timeout SEC] [--max-index-age-sec SEC]
    [--no-sync]

shadow_retrieval.py outcome --log PATH --finding-id ID
    [--retrieval-id ID] [--subject-kind KIND] --subject-id ID
    [--subject-revision REV] [--subject-node-id ID]
    --result passed|failed|unknown [--note TEXT]
```

`retrieve` performs, in order:

1. `rui sync --source ID` — best-effort refresh. Its outcome is recorded
   in the record's `sync` block; a failed sync never stops the run.
2. `rui status --source ID` — read-only index metadata (committed
   checkpoint, snapshot seq, installation/epoch, commit time, coverage
   count). Best-effort; failure is recorded, not fatal.
3. `rui history --source ID --finding KEY` — always.
4. `rui recall --source ID (--invariant ID | --category CAT)` — only
   when the finding has an explicit category or invariant to query.
   Per the issue's dependency note, history-only collection is the
   baseline; `recall` runs only where a query anchor exists.

Each retrieval emits exactly one `retrieval` record, so a run that
executes `history` and `recall` appends two records sharing `run_id`.

`outcome` appends one `outcome` record linking a later recorded
repair/verification result to a prior `retrieval_id` and/or
`finding_id`. It performs no rui calls.

### Fail-open

The wrapper always exits 0. Every rui call is bounded by `--timeout`
(default 30 s); nonzero exits, timeouts, spawn failures, and unparseable
stdout each map to a classified `error` in the emitted record — never to
a propagated failure. Even a wrapper-internal exception prints to stderr
and exits 0. A Converge caller can therefore invoke it unconditionally.
The guarantee is failure isolation, not non-blocking execution: one
`retrieve` run issues up to five sequential rui calls (sync, status,
history, `--version`, optional recall), so the worst-case added latency
is about 5 × `--timeout`, and a timed-out call — including an in-flight
`rui sync` — is killed before the run continues.

## Schema `rui-shadow/1`

One JSON object per line. `schema_version` is the string
`rui-shadow/1`; any schema change bumps it (e.g. `rui-shadow/2`).
`record_kind` is `retrieval` or `outcome`.

### `retrieval` record

| Field | Content |
| --- | --- |
| `retrieval_id` | Immutable ID of this record (see Immutable IDs). |
| `run_id` | Immutable ID of the wrapper invocation; shared by the history and recall records of one run. |
| `recorded_at` | ISO-8601 UTC timestamp of record emission. |
| `caller.finding_id` | The caller's immutable finding ID, supplied via `--finding-id`; `null` when not supplied. Converge should always supply it — it is the join key to outcome records. |
| `rui.version` | The version token from `rui --version` output (the `rui ` prefix is stripped; e.g. `0.1.0`), `null` when rui could not be reached. |
| `source.id` | The registered source id the query ran against. |
| `sync.attempted` / `sync.outcome` | Whether sync ran; `committed`, `unchanged`, `error`, or `skipped`. |
| `sync.checkpoint` | Checkpoint committed by this run's sync, when it succeeded. |
| `sync.unchanged` / `sync.pages` / `sync.records` / `sync.coverage_count` | Counts from the sync report, when available. |
| `sync.duration_ms` / `sync.error` | Wall time and `{kind, exit_code}` when sync failed. |
| `index.checkpoint` | The committed checkpoint the answer was computed from (the envelope's `last_sync`; `null` when no sync ever committed). |
| `index.snapshot_seq` / `index.installation_id` / `index.store_epoch` | Source-side identity of the committed index. |
| `index.committed_at` | Epoch seconds when the index was last committed. |
| `index.coverage_count` | Number of declared coverage rows in force. |
| `index.refreshed` | Whether this run's sync committed a checkpoint. |
| `index.status_error` | `{kind, exit_code}` when the best-effort `rui status` call failed; `null` otherwise. |
| `query` | The verbatim query identity: `command` (`history` or `recall`), `finding` or `invariant`/`category`, `limit`. |
| `outcome` | The single outcome class (below). |
| `retrieval.exit_code` / `retrieval.duration_ms` | rui's exit code and wall time. |
| `retrieval.answer_status` | The envelope's `answer.status` verbatim (`answered`, `incomplete`, `abstained`, `unanswerable`), `null` on error. |
| `retrieval.bundle_count` | Number of evidence bundles returned. |
| `retrieval.evidence_ids` | Every evidence identity reachable from the bundles: `{source_id, revision, node_id, roles}` — deduplicated, sorted. `node_id` is rui's deterministic content-derived id. Link endpoints are `{source_id, revision}` refs with no node id of their own; when the referenced revision is present as a bundle node the endpoint's roles merge into it. `null` only when no bundle node carries the identity — always the case for the unbound link row itself (a ledger row, not a graph node). |
| `retrieval.missing_conditions` / `retrieval.warnings` | The envelope's diagnostic strings verbatim (see Privacy). |
| `retrieval.truncated` / `retrieval.dropped_bundles` / `retrieval.rows_inspected` | The envelope's completeness counters. |
| `retrieval.error` | `{kind, exit_code}` with kind one of `spawn_failed`, `timeout`, `nonzero_exit`, `unparseable_output`; `null` on a clean answer. |
| `retrieval.stale_reason` | `sync_failed` or `index_age`; `null` unless `outcome` is `stale`. |

### `outcome` record

| Field | Content |
| --- | --- |
| `outcome_id` | Immutable ID of this record. |
| `run_id` | Always `null` — an `outcome` record is appended by its own invocation and belongs to no retrieval run (see Immutable IDs). |
| `recorded_at` | ISO-8601 UTC timestamp. |
| `caller.finding_id` | The caller's immutable finding ID. |
| `retrieval_id` | The `retrieval_id` this outcome relates to, or `null`. |
| `subject` | `{kind, source_id, revision, node_id}` naming the repair attempt or verification the outcome is about — the same identities `evidence_ids` carries, so the join is mechanical. |
| `result` | `passed`, `failed`, or `unknown`. |
| `note` | Optional short operator-reviewed text. |

Correlation: `outcome.caller.finding_id` joins
`retrieval.caller.finding_id`; `outcome.retrieval_id` joins
`retrieval.retrieval_id`; `outcome.subject` joins
`retrieval.evidence_ids`. A finding → retrieval → recorded-outcome chain
is therefore recoverable from the log alone.

## Outcome classes

Every `retrieval` record carries exactly one `outcome`. Classification
is deterministic, in this precedence order:

1. **`error`** — rui could not be invoked or its output is not the
   `rui-output/1` contract: spawn failure, timeout, nonzero exit, or
   unparseable stdout.
2. **`stale`** — the answer arrived but was computed from an index this
   run could not refresh: `sync` was attempted and failed while a prior
   committed index exists (`stale_reason: sync_failed`), or the
   committed index is older than `--max-index-age-sec`
   (`stale_reason: index_age`). Takes precedence over the status map —
   an `answered` result from an unrefreshed index is `stale`, with the
   rui status preserved in `retrieval.answer_status`.
3. **`incomplete`** — `answer.status` is `incomplete`, or the envelope
   reports `truncated: true`: partial grounds or a cut result set.
4. **`empty`** — `answer.status` is `unanswerable` or `abstained`: no
   usable evidence returned. An `empty` record with non-empty
   `missing_conditions` or nonzero `coverage_count` is an *unproven*
   absence — declared gaps mean the index cannot claim the evidence
   does not exist.
5. **`answered`** — `answer.status` is `answered`: grounded evidence
   bundles were returned from a refreshed index.

The mapping never collapses two classes into one and covers every
reachable envelope state, so unclassified retrievals cannot occur.

## Immutable IDs

An **immutable ID** is an identifier assigned once at record creation,
never updated, and never reused for a different record. In this schema:

- `retrieval_id`, `outcome_id`, and the `run_id` of each `retrieve`
  invocation are generated by the wrapper (UUIDv4) at creation.
  `outcome` records carry `run_id: null` — they are not part of a
  retrieval run and join one only through `retrieval_id`.
- `caller.finding_id` is assigned once by the caller (Converge) when the
  finding is created; the wrapper carries it verbatim and never invents
  one.
- `evidence_ids[*].node_id` is rui's own immutable record ID, carried
  verbatim from the bundle object's `id`. For a graph node it is a
  content-derived digest of `(installation, epoch, source_id,
  revision)`, assigned when the revision enters the index; for an edge
  record (`binding_edge`, `match_edge`, or a verification edge) rui
  additionally mixes the edge kind and endpoints into the digest, so
  one source revision can legitimately yield several distinct
  `node_id`s. The accompanying `(source_id, revision)` pair is the
  source-side identity the record was derived from.

Because every join key is immutable, a finding, a retrieval, and an
evidence bundle keep the same IDs across records written at different
times by different runs.

## Privacy

By construction the schema contains only IDs, enums, counts,
timestamps, and rui's own diagnostic strings — no record bodies, no
command output, no stderr text, no filesystem paths, no hostnames.
Two caveats for operators publishing logs:

- `missing_conditions`, `warnings`, and `note` are free-text fields.
  rui composes the first two from record IDs and coverage reasons; a
  non-conforming producer could embed arbitrary text, and `note` is
  operator-supplied. Review them before publishing — the committed
  sample contains only synthetic values.
- Private bodies and run logs stay outside the repository. Publish only
  the schema, synthetic examples, and reviewed aggregates.

## Adopting it from a Converge run

```sh
# before the repair decision — fail-open, always exits 0
# (add --category "$FINDING_CATEGORY" or --invariant "$INVARIANT_ID"
# only when the finding has an explicit anchor)
shadow_retrieval.py retrieve --home "$RUI_HOME" --source taisan-local \
    --finding "$FINDING_KEY" --finding-id "$FINDING_ID" \
    --log "$LOG_DIR/shadow.jsonl"

# after the repair/verification outcome is recorded
shadow_retrieval.py outcome --log "$LOG_DIR/shadow.jsonl" \
    --finding-id "$FINDING_ID" --retrieval-id "$RETRIEVAL_ID" \
    --subject-kind verification --subject-id "$CHECK_SOURCE_ID" \
    --subject-revision "$CHECK_REVISION" --result passed
```

`--rui-bin`, `--timeout`, and `--max-index-age-sec` adapt it to the
local installation; everything else is derived from rui's own output.

## Demonstrated evidence and current limitation

`run-synthetic-demo.sh` runs the real `rui` binary against a synthetic
tape replayed by `tests/fake_taisan.py` (the populated fixture plus
generated delta pages — no real installation, no private data) and
produces `sample-log.jsonl`, which is committed verbatim. It
demonstrates:

- `answered` retrievals for `history` and `recall`, with evidence IDs;
- `empty`, `incomplete`, `stale`, and `error` retrievals as distinct
  classes;
- an `outcome` record correlating a later verification result to the
  `answered` retrieval and finding by immutable IDs only;
- the fail-open contract: every wrapper invocation exited 0, including
  the run where rui was entirely unreachable.

Limitation, recorded honestly: a genuine *live Converge* correlation —
a real Converge finding flowing through this wrapper and back — was not
executed here. Converge is not part of this repository or this
environment, and the acceptance criterion's live leg cannot be
fabricated. What is demonstrated is the full correlation mechanics with
the real `rui` binaries on a synthetic/copied store, following the same
pattern as the #26 isolated acceptance; the wrapper's interface is the
verbatim adoption contract above. Whether this closes the live-finding
criterion is left for owner acceptance on the issue.
