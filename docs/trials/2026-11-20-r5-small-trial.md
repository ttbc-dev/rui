# R5 small production trial — 2026-11-20

Small trial for plan section 10 (R5) and the M1 retrieval hardening lane.
It records usage facts and cost only: the runs that were actually
executed, the cases they referenced, why some retrievals did not help,
and the measured setup/correction/sync time. It sets no value
threshold, starts no automatic process, and makes no release decision.

Everything in this record is synthetic. The fixture evidence was
produced by the real `rui` binary driving `tests/fake_taisan.py`; no
real taisan installation, private history, or real store was read or
written. Live-producer evidence is recorded separately below and was
not taken on this date.

The machine-readable evidence bundle for every cited case is the
sibling log [`2026-11-20-r5-small-trial.jsonl`](2026-11-20-r5-small-trial.jsonl).
`retrieval_id` is the durable join key; the `L<n>` links point at the
physical line in that file.

## Run environment

Captured from the execution environment at run time, before any trial
home was created:

| Item | Observed value |
| --- | --- |
| Run date (UTC) | `2026-11-20T05:12:37Z` |
| Revision (`git rev-parse HEAD`) | `f0190a3abe4c39ce0aa7ec6a61f1868c413add2b` |
| Working tree (`git status --porcelain`) | `clean` |
| Consumer binary | `rui 0.1.0` (`target/debug/rui`) |
| Consumer binary SHA-256 | `3c85aac006006fa2ba5002f519521bd93217bad1c527b640d6494088c9a200ea` |
| Rust toolchain | `rustc 1.99.1 (58cf8f9c3 2026-10-13)` |
| Cargo | `cargo 1.99.1 (5f94df478 2026-08-27)` |
| Python (wrapper) | `3.14.7` |
| Platform | `Darwin arm64` |
| Producer used for fixture evidence | `tests/fake_taisan.py` replaying a copied synthetic tape |
| Live producer | not present; see [Live taisan evidence](#live-taisan-evidence) |

The wrapper used unchanged is
`examples/shadow-retrieval/shadow_retrieval.py` (the #29 shadow
wrapper). No second integration executable was added.

## Home layout

Each trial home lived under the ignored `target/trial-r5/work/`
directory. The paths and listings below are the paths observed after
the runs; they are not reconstructed.

Homes:

- `target/trial-r5/work/h1-populated`
- `target/trial-r5/work/h6-retrieval`
- `target/trial-r5/work/h8-recall`
- `target/trial-r5/work/h9-never-synced`

### `h1-populated`

```text
target/trial-r5/work/h1-populated
config.toml
graph/
graph/.cypherlite/
graph/.cypherlite/schema/
graph/.cypherlite/schema/schema.cypher
graph/.cypherlite.lock
graph/.cypherlite.writer
graph/graph.json
graph/manifest.json
graph/wal/
graph/wal/.cypherlite.lock
graph/wal/.cypherlite.writer
graph/wal/00000003.log
lock
objects/
objects/sha256/
objects/sha256/f9f5d4445ca6451eee0a0d1e684bcc4859811bac4668e7a04c596434c7d331f4
receipts/
receipts/1795151558225-55171-0/
receipts/1795151558225-55171-0/pages/
receipts/1795151558225-55171-0/pages/0000.json
receipts/1795151558225-55171-0/pages/0001.json
receipts/1795151559280-55201-0/
receipts/1795151559280-55201-0/pages/
receipts/1795151559280-55201-0/pages/0000.json
staging/
staging/1795151559974-55227-0/
staging/1795151559974-55227-0/pages/
staging/1795151559974-55227-0/tmp/
```

### `h6-retrieval`

```text
target/trial-r5/work/h6-retrieval
config.toml
graph/
graph/.cypherlite/
graph/.cypherlite/schema/
graph/.cypherlite/schema/schema.cypher
graph/.cypherlite.lock
graph/.cypherlite.writer
graph/graph.json
graph/manifest.json
graph/wal/
graph/wal/.cypherlite.lock
graph/wal/.cypherlite.writer
graph/wal/00000003.log
lock
objects/
objects/sha256/
receipts/
receipts/1795151560634-55241-0/
receipts/1795151560634-55241-0/pages/
receipts/1795151560634-55241-0/pages/0000.json
receipts/1795151561097-55248-0/
receipts/1795151561097-55248-0/pages/
receipts/1795151561097-55248-0/pages/0000.json
staging/
```

### `h8-recall`

```text
target/trial-r5/work/h8-recall
config.toml
graph/
graph/.cypherlite/
graph/.cypherlite/schema/
graph/.cypherlite/schema/schema.cypher
graph/.cypherlite.lock
graph/.cypherlite.writer
graph/graph.json
graph/manifest.json
graph/wal/
graph/wal/.cypherlite.lock
graph/wal/.cypherlite.writer
graph/wal/00000002.log
lock
objects/
objects/sha256/
receipts/
receipts/1795151561685-55274-0/
receipts/1795151561685-55274-0/pages/
receipts/1795151561685-55274-0/pages/0000.json
receipts/1795151561685-55274-0/pages/0001.json
staging/
```

### `h9-never-synced`

```text
target/trial-r5/work/h9-never-synced
config.toml
graph/
lock
objects/
objects/sha256/
receipts/
staging/
```

## Scenarios actually run

The scenarios were selected from existing fixture and test coverage;
no new scenario suite was written.

The `retrieve` cells elide the shared `--home`, `--rui-bin`, and
`--log` arguments; the leg cells take `--home` from the Home column. A
`retrieve` invocation always runs `rui status` to build the record's
index block, and attempts `rui sync` before its legs only when the
wrapper's `--no-sync` is absent. `--no-sync` skips only sync, so the
index fields of the `--no-sync` runs (F7, F8b, F9) are status-derived
with `sync.outcome: "skipped"`. The `rui` leg cells list the flags
after the subcommand, and `—` means that leg was not executed. Each
anchored run logs two retrievals under one `run_id`.

| Run | Home | Scenario | Wrapper `retrieve` | `rui history` leg | `rui recall` leg | Validity |
| --- | --- | --- | --- | --- | --- | --- |
| F1 | `h1-populated` | populated two-page export | `--source taisan-tape --finding rule-ledger-dup --category ledger` | `--source taisan-tape --finding rule-ledger-dup --limit 5` (L1) | `--source taisan-tape --category ledger --limit 5` (L2) | valid |
| F2 | `h1-populated` | unknown finding | `--source taisan-tape --finding rule-never-seen` | `--source taisan-tape --finding rule-never-seen --limit 5` (L4) | — | valid |
| F4 | `h1-populated` | producer sync failure with a prior index | `--source taisan-tape --finding rule-ledger-dup` | `--source taisan-tape --finding rule-ledger-dup --limit 5` (L5) after `sync` exit 3 | — | valid |
| F10 | `h1-populated` | sync conflict (`checkpoint_expired`) with a prior index | `--source taisan-tape --finding rule-ledger-dup` | `--source taisan-tape --finding rule-ledger-dup --limit 5` (L6) after `sync` exit 5 | — | valid |
| F5 | `h1-populated` | consumer binary that fails every invocation with exit 3 | `--source taisan-tape --finding rule-ledger-dup --category ledger` with the exit-3 binary | `--source taisan-tape --finding rule-ledger-dup --limit 5` (L7), fails with `nonzero_exit` 3 | `--source taisan-tape --category ledger --limit 5` (L8), fails with `nonzero_exit` 3 | valid |
| F6 | `h6-retrieval` | retrieval snapshot with two ordered attempts | `--source taisan-tape --finding rule-ledger-flaky` | `--source taisan-tape --finding rule-ledger-flaky --limit 5` (L9) | — | valid |
| F3 | `h6-retrieval` | post-retraction index, limit 1 | `--source taisan-tape --finding rule-ledger-flaky --limit 1` | `--source taisan-tape --finding rule-ledger-flaky --limit 1` (L10) | — | valid |
| F7 | `h6-retrieval` | post-retraction committed index | `--source taisan-tape --finding rule-ledger-flaky --no-sync` | `--source taisan-tape --finding rule-ledger-flaky --limit 5` (L11) | — | valid |
| F8a | `h8-recall` | recall invariant with bound evidence | `--source taisan-tape --finding rule-inv-order --invariant inv-2` | `--source taisan-tape --finding rule-inv-order --limit 5` (L12) | `--source taisan-tape --invariant inv-2 --limit 5` (L13) | valid |
| F8b | `h8-recall` | recall unviolated invariant | `--source taisan-tape --finding rule-inv-alpha --invariant inv-3 --no-sync` | `--source taisan-tape --finding rule-inv-alpha --limit 5` (L14) | `--source taisan-tape --invariant inv-3 --limit 5` (L15) | valid |
| F9 | `h9-never-synced` | registered but never synced home | `--source taisan-tape --finding rule-ledger-flaky --no-sync` | `--source taisan-tape --finding rule-ledger-flaky --limit 5` (L16) | — | valid |

Every wrapper invocation exited 0 and appended complete `rui-shadow/1`
records, including the runs whose `rui` legs failed. Absence of
evidence is a *result* of several runs (F2, F8b, F9) and is recorded
as such, not treated as a capture failure. F5 is different: both its
legs failed with `nonzero_exit` 3 and it is a failed observation, so
nothing is claimed about whether matching cases exist.

## Measurement method

- **Setup** — wall clock from starting tape/home preparation through
  `rui init` and `rui source add` completing. Measured once per home;
  every run on that home cites the same measured value.
- **Correction** — wall clock from starting to install the
  correction/delta input until it is in place for the next sync. A run
  with no correction phase records `not taken (no correction phase)`.
- **Sync** — the wrapper record's `sync.duration_ms` for the `rui sync`
  it performed. A run whose wrapper `retrieve` used `--no-sync`
  records `not taken (skipped)`.
- **Converge wall** — total wall time of the wrapper invocation,
  supplemental to the phase measurements.

Timestamps were taken around each phase during the run. Nothing in
this table was reconstructed after the fact. Raw durations are
recorded; no rates, medians, or thresholds are computed.

## Run timing

| Run | Setup | Correction | Sync | Converge wall |
| --- | --- | --- | --- | --- |
| F1 | 149 ms | not taken (no correction phase) | 727 ms | 959 ms |
| F2 | 149 ms (same home as F1) | 3 ms | 194 ms | 341 ms |
| F4 | 149 ms (same home as F1) | not taken (no correction phase) | 164 ms | 350 ms |
| F10 | 149 ms (same home as F1) | not taken (no correction phase) | 157 ms | 346 ms |
| F5 | 149 ms (same home as F1) | not taken (no correction phase) | 161 ms | 279 ms |
| F6 | 37 ms | not taken (no correction phase) | 255 ms | 429 ms |
| F3 | 37 ms (same home as F6) | 26 ms | 195 ms | 391 ms |
| F7 | 37 ms (same home as F6) | not taken (same retraction input as F3) | not taken (skipped) | 180 ms |
| F8a | 36 ms | not taken (no correction phase) | 927 ms | 1860 ms |
| F8b | 36 ms (same home as F8a) | not taken (no correction phase) | not taken (skipped) | 626 ms |
| F9 | 47 ms | not taken (no correction phase) | not taken (skipped) | 111 ms |

## Fixture evidence

Synthetic tape only. Every row is a run of the real `rui` binary
against `tests/fake_taisan.py`; no live producer is involved in this
section.

| Run | Scenario | Wrapper outcome | `answer.status` | Validity | Note |
| --- | --- | --- | --- | --- | --- |
| F1 | populated history + recall | `answered` (both legs) | `answered` | valid | bundled `repair-b` / `check-b`; raw-log artifact reported unavailable |
| F2 | unknown finding | `empty` | `abstained` | valid | coverage names `finding-c@r1` never emitted and `finding-b@r1` body not retained |
| F4 | sync failure, prior index | `stale` (`sync_failed`) | `answered` | valid | sync exit 3 committed nothing; answer from `checkpoint-delta-1` |
| F10 | sync conflict, prior index | `stale` (`sync_failed`) | `answered` | valid | sync exit 5 (`checkpoint_expired`); answer from `checkpoint-delta-1` |
| F5 | consumer binary fails every invocation with exit 3 | `error` (both legs) | `null` | valid | `nonzero_exit` 3 on sync, status, and both legs; `rui.version: null`; no evidence claimed |
| F6 | retrieval snapshot | `answered` | `answered` | valid | two ordered attempts; observations artifact expired from retention |
| F3 | post-retraction, limit 1 | `incomplete` | `incomplete` | valid | `truncated: true`, one bundle dropped |
| F7 | post-retraction, no sync | `incomplete` | `incomplete` | valid | retracted `binding-check-x1`; partial grounds |
| F8a | recall `inv-2` | `answered` (both legs) | `answered` | valid | bound `repair-i2` / `check-i2` |
| F8b | recall `inv-3` | history `answered`, recall `empty` | `abstained` (recall) | valid | declared but unviolated anchor |
| F9 | never-synced home | `empty` | `unanswerable` | valid | no sync committed; wrapper `retrieve --no-sync` |

### Referenced cases and unhelpful reasons

Each row links the physical log line and carries the record's
`retrieval_id`. The "Reason not helpful or caveat" column summarizes
the record's own fields — `missing_conditions`, `warnings`,
`stale_reason`, `error`, `truncated`, `dropped_bundles`, the `sync`
block, and `answer_status`. Two rows go beyond a field quote and
record the operator's reading of the record: F10's `sync.error`
carries only `nonzero_exit` exit 5, which the failure-class table
below maps to the `checkpoint_expired` conflict class, and F8b's
`abstained` recall carries empty `missing_conditions` and `warnings`,
so its reason describes the tape's declared-but-unviolated `inv-3`
anchor rather than quoting a field.

| Run | Query / retrieval_id | Outcome | `answer.status` | Evidence bundle | Cases referenced | Reason not helpful or caveat |
| --- | --- | --- | --- | --- | --- | --- |
| F1 | `history rule-ledger-dup` · `3616668548a54c758297d4084f0dd7c4` | `answered` | `answered` | [L1](2026-11-20-r5-small-trial.jsonl#L1) | `repair-b`, `check-b`, `binding-repair-b`, `binding-check-b` | n/a — grounded; warning: raw-log artifact unavailable from source |
| F1 | `recall --category ledger` · `95b838f65fd64409b87a35e9ab3a248c` | `answered` | `answered` | [L2](2026-11-20-r5-small-trial.jsonl#L2) | `finding-a@r2`, `repair-b`, `check-b`, `binding-repair-b`, `binding-check-b` | n/a — grounded; same raw-log artifact warning |
| F2 | `history rule-never-seen` · `baa949ada6c64e708f2de6493edb98a5` | `empty` | `abstained` | [L4](2026-11-20-r5-small-trial.jsonl#L4) | none | `abstained`: no `rule-never-seen` case in the known scope; coverage names `finding-c@r1` reported-but-never-emitted and `finding-b@r1` body not retained |
| F4 | `history rule-ledger-dup` · `8ced18c051f94a28bc8ae73e105dac2a` | `stale` | `answered` | [L5](2026-11-20-r5-small-trial.jsonl#L5) | `repair-b`, `check-b`, `binding-repair-b`, `binding-check-b` | `stale_reason: sync_failed`; sync exited 3 with `nonzero_exit`, committed nothing; answer computed from prior `checkpoint-delta-1`, not refreshed |
| F10 | `history rule-ledger-dup` · `7daecf3a010944f899b812e1c25ae6eb` | `stale` | `answered` | [L6](2026-11-20-r5-small-trial.jsonl#L6) | `repair-b`, `check-b`, `binding-repair-b`, `binding-check-b` | `stale_reason: sync_failed`; sync exited 5 for `checkpoint_expired`, committed nothing; answer computed from prior `checkpoint-delta-1` |
| F5 | `history rule-ledger-dup` · `b7425976c2604882bf56b4b4ffb05900` | `error` | `null` | [L7](2026-11-20-r5-small-trial.jsonl#L7) | none | `nonzero_exit` 3 — consumer binary fails every invocation with exit 3; `rui.version: null`; not `spawn_failed` and not an unreachable binary; no evidence claimed and no answer status |
| F5 | `recall --category ledger` · `4a4b9c38ca96480d9a91adbe41c917f9` | `error` | `null` | [L8](2026-11-20-r5-small-trial.jsonl#L8) | none | `nonzero_exit` 3 — same exit-3 binary; second leg failed independently, `rui.version: null` |
| F6 | `history rule-ledger-flaky` · `cd84df580198424c81c26acfd68ef3e8` | `answered` | `answered` | [L9](2026-11-20-r5-small-trial.jsonl#L9) | `repair-x1`, `repair-x2`, `check-x1`, `check-x2`, `binding-repair-x1`, `binding-repair-x2`, `binding-check-x1`, `binding-check-x2` | n/a — grounded; caveat: `observations` artifact expired from source retention, so body text was not retrievable |
| F3 | `history rule-ledger-flaky --limit 1` · `1137bf8e9d214b83be7564350f48cc31` | `incomplete` | `incomplete` | [L10](2026-11-20-r5-small-trial.jsonl#L10) | `repair-x1`, `binding-repair-x1` | `truncated: true` and `dropped_bundles: 1` — one of two bundles returned; `repair-x1` has no recorded verification after `binding-check-x1` was retracted at r2 |
| F7 | `history rule-ledger-flaky` · `ec217b97f86f461787c3a6d629e26459` | `incomplete` | `incomplete` | [L11](2026-11-20-r5-small-trial.jsonl#L11) | `repair-x1`, `repair-x2`, `check-x2`, `binding-repair-x1`, `binding-repair-x2`, `binding-check-x2` | `missing_conditions`: `attempt repair-x1 has no recorded verification evidence`; warning: `binding-check-x1` retracted at r2; partial grounds |
| F8a | `history rule-inv-order` · `cc98cb6ec6be433188f453fc89f2c154` | `answered` | `answered` | [L12](2026-11-20-r5-small-trial.jsonl#L12) | `repair-i2`, `check-i2`, `binding-repair-i2`, `binding-check-i2` | n/a — grounded |
| F8a | `recall --invariant inv-2` · `2853b735c267461da264a04cb8b7ac67` | `answered` | `answered` | [L13](2026-11-20-r5-small-trial.jsonl#L13) | `f-i2@r1`, `repair-i2`, `check-i2`, `binding-repair-i2`, `binding-check-i2`, `binding-inv-i2` | n/a — grounded |
| F8b | `history rule-inv-alpha` · `8320ce7743e9431d8d7760140b8699d7` | `answered` | `answered` | [L14](2026-11-20-r5-small-trial.jsonl#L14) | `repair-i1`, `check-i1`, `binding-repair-i1`, `binding-check-i1` | n/a — history leg grounded; the run's recall leg is the unhelpful one |
| F8b | `recall --invariant inv-3` · `70e0471ef3564e41a68e74889cbf059a` | `empty` | `abstained` | [L15](2026-11-20-r5-small-trial.jsonl#L15) | none | `abstained`: `inv-3` is declared but no asserted violates edge reaches it; nothing matched in the known scope |
| F9 | `history rule-ledger-flaky` · `fe339afcc7b247e3acf7903065303751` | `empty` | `unanswerable` | [L16](2026-11-20-r5-small-trial.jsonl#L16) | none | `missing_conditions`: `no sync has committed to this home`; the wrapper `retrieve` used `--no-sync`, and the history leg read a home with no committed checkpoint; this is an absent answer, not proof the finding never existed |

### Outcome correlation

The log also contains one `outcome` record at
[L3](2026-11-20-r5-small-trial.jsonl#L3). It links the F1 history
retrieval `3616668548a54c758297d4084f0dd7c4` and finding
`converge-finding-001` to the recorded verification `check-b@r1`
(node `e6001ef71c8c22f9db05f891f89fbaa82e43b8e6a7409a0de322d6573629cc90`)
with `result: passed`. The note is synthetic and operator-reviewed.

## Converge call-site example

This is a documentation example, not a new executable integration. It
invokes the existing #29 wrapper, which internally runs `rui sync`,
`rui status`, `rui history`, and optionally `rui recall`, then appends
one `rui-shadow/1` record per query. The wrapper always exits 0, so
the caller can invoke it before a repair decision.

```sh
# Before the repair decision: best-effort sync, then history for the
# finding. Add an anchor only when the finding declares one.
shadow_retrieval.py retrieve --home "$RUI_HOME" --source taisan-local \
    --finding "$FINDING_KEY" --finding-id "$FINDING_ID" \
    --rui-bin "$RUI_BIN" --log "$LOG_DIR/shadow.jsonl"

# When the finding has an explicit anchor, run recall in the same
# invocation. `retrieve` records a separate retrieval_id per command,
# sharing one run_id.
shadow_retrieval.py retrieve --home "$RUI_HOME" --source taisan-local \
    --finding "$FINDING_KEY" --finding-id "$FINDING_ID" \
    --category "$FINDING_CATEGORY" \
    --rui-bin "$RUI_BIN" --log "$LOG_DIR/shadow.jsonl"

# Read the already-committed index only; no sync is attempted.
shadow_retrieval.py retrieve --home "$RUI_HOME" --source taisan-local \
    --finding "$FINDING_KEY" --finding-id "$FINDING_ID" \
    --no-sync --rui-bin "$RUI_BIN" --log "$LOG_DIR/shadow.jsonl"

# After the repair/verification outcome is recorded, correlate it back
# to the retrieval and finding by immutable IDs.
shadow_retrieval.py outcome --log "$LOG_DIR/shadow.jsonl" \
    --finding-id "$FINDING_ID" --retrieval-id "$RETRIEVAL_ID" \
    --subject-kind verification --subject-id "$CHECK_SOURCE_ID" \
    --subject-revision "$CHECK_REVISION" --result passed
```

The invocation order inside `retrieve` is `rui sync` → `rui status` →
`rui history` → optional `rui recall`. `rui sync` is fail-open for the
caller: its failure is recorded in the `sync` block and the retrieval
legs still run. `history` and `recall` never contact the source; they
answer from the last committed index under the shared home lock.

### Failure-class handling

The classes below are the existing wrapper/API surface, not a new
taxonomy.

| Failure class | Observed signal | Call-site handling | Must not do |
| --- | --- | --- | --- |
| Sync failure | `sync.outcome: "error"`, `sync.error: {kind, exit_code}`, `index.refreshed: false`; a prior `index.checkpoint` may still be present | Continue to retrieval (fail-open). If a prior checkpoint exists, consume the answer as `stale` (`stale_reason: sync_failed`). If none exists, treat the result as `empty`/`unanswerable`. A failed sync committed nothing. | Do not treat a failed sync as an empty history; do not pretend the index was refreshed. |
| Recall/history invocation failure | `retrieval.error.kind` is `spawn_failed`, `timeout`, `nonzero_exit`, or `unparseable_output`; `answer_status: null` | Record `outcome: error`; claim no evidence for that leg. If the other leg in the same `run_id` succeeded, use it and note the missing leg. | Do not convert an error into `empty` or `abstained`; do not cite partial stdout. |
| Usage / schema (exit 2) | `nonzero_exit` code 2; malformed, oversized, or bound-violating output | Treat as a caller, configuration, or producer-contract problem and fix the flags/config/producer. | Do not retry blindly or claim absence. |
| Source unavailable / timeout (exit 3) | `nonzero_exit` code 3, or `timeout`; a binary that cannot be spawned is `spawn_failed` with `exit_code: null`, not exit 3 | Surface to the operator; use only a prior committed index and mark it `stale` if used. | Do not claim the producer has no matching cases. |
| Busy (exit 4) | code 4; incompatible home lock | Skip or retry later; do not read or write the home concurrently. | Do not treat busy as an empty index. |
| Conflict (exit 5) | `checkpoint_expired`, `installation_mismatch`, `epoch_mismatch`, `digest_mismatch`, duplicate revision identities | Do not auto-reset. Use a separate home for a new history generation; the prior index remains readable but is a different generation. | Do not silently adopt the new identity or discard the checkpoint. |
| Answer absent or invalid | `answer_status` is `unanswerable`, `abstained`, `incomplete`, or `null`; `truncated` / `dropped_bundles`; `missing_conditions` / coverage rows | Read coverage before treating absence as proof. `unanswerable` means the queried record is absent or no sync committed; `abstained` means nothing matched in known scope; `incomplete` means partial grounds or a cut result; `null` means invalid output. | Do not turn `incomplete` or `abstained` into `answered`; do not treat an unproven absence as “does not exist”. |

### Answer-status handling

| `answer.status` | Meaning | Call-site action |
| --- | --- | --- |
| `answered` | Complete grounds from the committed index | Use the bundles, but still check `last_sync`/`index.checkpoint` and `truncated`. F4 and F10 are `answered` yet `stale`, so freshness is read from the wrapper outcome, not the status alone. |
| `incomplete` | Candidates exist but lack repairs or verifications, or a scan/limit cut the result | Read `missing_conditions`, `truncated`, and `dropped_bundles`; treat the evidence as partial. |
| `abstained` | Nothing matched within the known search scope | Check coverage; do not conclude global nonexistence when gaps are declared. |
| `unanswerable` | The queried record is absent from the committed index, including no sync yet | Check `last_sync` and coverage; not proof the finding never existed when coverage is incomplete. |

## Live taisan evidence

Separate from the fixture table above; no live run is reused as a
fixture row and no fixture row is reused as a live result.

| Live run | Probe | Result | Validity |
| --- | --- | --- | --- |
| L1 | `command -v taisan`; `taisan --version` | not taken — `taisan` is not installed in the run environment (`command -v taisan` returned not found) | absent |

No live producer was available, so no live sync/retrieval pair was
executed. This is not a reuse of the separate #26 acceptance record
(`docs/taisan-live-interop-acceptance.md`); that record documents an
earlier isolated live run and is not a new run in this trial.

## Limitations

- All evidence in this record is fixture-derived and synthetic. It
  says nothing about any installed taisan producer and makes no
  production-usefulness claim.
- The F3 and F7 retraction input is the existing synthetic
  `retrieval/retract-bindings.json` fixture. For replay through the
  process adapter, only its `request.after` field was rewritten to the
  checkpoint string the consumer actually sends; the envelope content
  was unchanged.
- F4 and F10 preserve `answer.status: answered` while the wrapper
  marks the retrieval `stale`; the record keeps both facts and does not
  interpret the status as freshness.
- Convergence latency, retrieval quality, and usefulness rates are not
  measured beyond the raw durations and classifications above. The
  record intentionally sets no thresholds and gives no release
  recommendation.
