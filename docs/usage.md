# rui usage — a reproducible walkthrough on a new home

This document walks every implemented command on a clean home. Every
command exists in `rui --help`; every shown output was emitted by the
current binary — short envelopes verbatim, long ones excerpted with `…`
marking the elisions.

The walkthrough runs a real, successful `sync` end to end. The source is
`tests/fake_taisan.py` — a tape-replay double of the proposed taisan
evidence CLI — serving the committed synthetic fixture corpus. No real
installation is read or written. Live interop with a real taisan CLI is
separately gated (see `docs/source-contract.md` and
`docs/taisan-live-interop-acceptance.md`, issue #26), and a producer
that does not speak `rui-evidence/1` fails as a classified error —
section 8 shows one.

```sh
rui --help
```

(excerpt)

```text
Commands:
  init                     Create the rui home layout
  source add <kind>        Register the evidence source (kind: taisan)
  history                  Repair attempts and verifications for a finding
  recall                   Findings matching an invariant or category, with their repair evidence
  explain                  One record's typed view, citations and incident edges
  sync                     Pull the source's evidence and commit it to the index
  status                   Show the committed index state and coverage
```

## 1. Stage a synthetic evidence tape

The fake CLI replays one directory of recorded request/response
documents, selected by `RUI_FAKE_TAISAN_TAPE`. It only serves documents
named `export-*.json` and `artifact-<id>.json`/`artifact-<id>.bin`, so
the delta fixture is copied under an `export-` name. Build the tape from
the committed fixtures (`tests/fixtures/taisan-evidence-v1/`): the
populated two-page export, the delta document that resumes after its
checkpoint, and the one artifact the export references. The double needs
Python 3; the config and store files only have to exist — the double
ignores both.

```sh
DEMO=/tmp/rui-demo && mkdir -p "$DEMO/tape"
cp tests/fixtures/taisan-evidence-v1/populated/export-page-*.json "$DEMO/tape/"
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
```

## 2. Create a home

```sh
rui init --home "$DEMO/home"
```

```json
{"schema_version":"rui-output/1","query":{"command":"init","home":"/tmp/rui-demo/home"},"source":null,"last_sync":null,"coverage":{},"warnings":[],"answer":{"status":"answered"},"bundles":[],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":54}
```

`init` creates `config.toml`, `graph/`, `objects/sha256/`, `receipts/`,
`staging/` and `lock` under the home. It is idempotent: re-running heals
a partially provisioned home. Home resolution order is `--home`, then
`$RUI_HOME`, then `rui/` under the XDG data directory.

## 3. Register the evidence source

```sh
rui source add taisan --id demo --bin "$DEMO/fake_taisan.py" \
   --config "$DEMO/source.toml" --db "$DEMO/workloop.db" --home "$DEMO/home"
```

```json
{"schema_version":"rui-output/1","query":{"command":"source add","home":"/tmp/rui-demo/home","id":"demo","kind":"taisan"},"source":"demo","last_sync":null,"coverage":{},"warnings":[],"answer":{"status":"answered"},"bundles":[],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":20}
```

`--config` and `--db` are checked at registration time — each must name
an existing regular file. `--config` is the taisan installation config;
`--db` is the producer store the source reads (taisan's `--db`, default
`workloop.db`). Both are canonicalized to absolute paths, so later
source calls never depend on the caller's working directory. `--bin` is
recorded verbatim and resolved when the source is spawned, so a missing
binary fails at `sync` as a source error, not here. Exactly one source
registers per home, and `source add` writes `config.toml` only — it
never invokes the source.

## 4. Sync

```sh
rui sync --source demo --home "$DEMO/home"
```

`sync` spawns the registered executable via argv — never through a
shell — as `taisan --config CONFIG --db DB evidence export
[--after CHECKPOINT | --cursor PAGE_CURSOR] --limit 100` and `taisan
--config CONFIG --db DB evidence artifact --id ID --sha256 DIGEST
--output PATH`. `DB` is the store path declared at registration, so
`sync` reads the installation's real store no matter where it is
invoked from — and if that path is missing at sync time the run fails
explicitly (exit 4) instead of letting the producer create and sync an
empty store. Stored checkpoints and cursors are forwarded verbatim. On
success it prints one sync-report JSON document and commits one atomic
graph transaction (see `docs/architecture.md`):

```json
{"schema_version":"rui-output/1",…,"answer":{"status":"answered"},"bundles":[{"artifacts":1,"checkpoint":"checkpoint-populated","edges":22,"installation_id":"install-fixture","nodes":15,"pages":2,"records":45,"snapshot_seq":40,"store_epoch":"epoch-fixture","unchanged":false,…}],…}
```

Two pages, 45 wire records normalized to 15 nodes and 22 edges, one
digest-verified artifact, committed under `checkpoint-populated`. The
report's `coverage` list carries five rows: the populated tape's four
declared gaps — a purged history boundary, a finding body the source
never retained, a finding revision the source reported but never
emitted, and an unavailable artifact — plus a descriptor-derived row
for that unavailable artifact (one row per declared gap, one per
descriptor).

The export contract originated as a proposal
(`docs/taisan-evidence-export-proposal.md`) and is implemented by a
compatible producer: an isolated, fully synthetic live run through the
real CLI is recorded in `docs/taisan-live-interop-acceptance.md` (issue
#26). That is separate manual evidence from the automated fixture
suites, and not a guarantee about any particular installed producer —
whether the taisan CLI on a given machine speaks `rui-evidence/1`
remains a per-installation question.

## 5. Inspect the committed index

```sh
rui status --source demo --home "$DEMO/home"
```

```json
{"schema_version":"rui-output/1",…,"last_sync":"checkpoint-populated","coverage":{"rows":[…]},…,"answer":{"status":"answered"},"bundles":[{"checkpoint":"checkpoint-populated","committed_at":…,"home":"/tmp/rui-demo/home","installation_id":"install-fixture","snapshot_seq":40,"source":{"bin":"/tmp/rui-demo/fake_taisan.py","config":"/private/tmp/rui-demo/source.toml","db":"/private/tmp/rui-demo/workloop.db","id":"demo","kind":"taisan"},"store_epoch":"epoch-fixture","synced":true}],…}
```

`status` reports the committed checkpoint, `installation_id`,
`store_epoch`, `snapshot_seq`, commit time and the committed coverage
rows — read-only, under the shared lock. On a never-synced home it
answers `synced: false` with empty coverage and `last_sync: null`.

## 6. Search the committed index

`history`, `recall`, `explain` and `status` answer strictly from the
last committed index, under the shared home lock, in read-only mode.
They never touch the source.

```sh
rui history --source demo --finding rule-ledger-dup --home "$DEMO/home"
```

```json
{…,"answer":{"status":"incomplete"},"bundles":[{"attempt":{…"attempt_id":"repair-b","status":"Passed",…},"binding_edge":{"kind":"Addresses",…},"verifications":[{"binding":"bound",…"check_id":"check-b","status":"Passed",…}]}],"missing_conditions":["retained history starts at change_seq 3; earlier attempts may exist"],…}
```

`history` answers the repair attempts recorded for a finding — bound and
declared-unbound verifications, ordered by attempt sequence — strictly
from the committed index. Here the answer is `incomplete` rather than
`answered`: the purged history boundary means earlier attempts may exist,
and the answer says so instead of claiming completeness.

```sh
rui recall --source demo --category ledger --home "$DEMO/home"
```

`recall` requires exactly one of `--invariant ID` or `--category
CATEGORY` — supplying both or neither is a usage error (exit 2).
`--category ledger` matches the finding's declared category and returns
the same attempt/verification evidence (status `incomplete`, one bundle,
`match: "category"`). `model_interpretation` records never ground a
match, `human_inference` matches are rendered as inference, and findings
without a declared category can never be excluded. Note the subtlety
this tape demonstrates: the `VIOLATES` edge into `inv-1` binds the
finding's superseded revision, so `--invariant inv-1` abstains — edges
bind exact endpoint revisions, never a corrected head.

```sh
rui explain --source demo --record repair-b --home "$DEMO/home"
```

`explain` expands one record into its typed view — assertion and
revision for node records, the ledger role for folded and binding
records — resolvable artifact locators (distinguishing resolvable,
absent, tampered and unresolvable citations), and its currently-asserted
incident edges. `repair-b` answers `answered` with its `observations`
artifact citation resolved and its incident edges — `HasRemediation`
from its run, `Addresses` onto the finding, `Validates` from the check.

`explain` looks up the requested ledger record and each candidate edge's
link revision by source ID. It pages candidate edges in `(link source_id,
revision_seq DESC, edge ID)` order and resolves their endpoints within the
same 2,000-row budget. `rows_inspected` counts coverage rows, candidate
edge rows, and every issued targeted lookup — the record and its vertex,
link revisions, edge endpoints, artifact citation reads, and revision-gap
checks — at one row per lookup, hit or miss. Indexes on record source IDs,
node source IDs, and node IDs keep these lookups' physical cost
proportional to the billed rows. Unrelated ledger history does not consume this budget.

If high fan-out exceeds the budget, `explain` keeps a resolved prefix, sets
`truncated: true`, reports `incomplete`, and adds a scan-limit condition.
The prefix is not the complete incident set. Revision selection is
unchanged: only asserted edges from each link's latest ledger revision are
shown, and endpoints keep their bound revisions.

The regression test `explain_high_fanout_is_bounded_and_explicit` builds a
synthetic export with 2,100 links from `retrieval/explain.json`. Reproduce
it with `cargo test --locked explain_high_fanout_is_bounded_and_explicit`.

`--limit N` (history, recall) bounds answer bundles to 1–20, default 5;
truncated answers set `truncated: true` and report `dropped_bundles`.

## 7. Sync again — the committed checkpoint resumes the export

```sh
rui sync --source demo --home "$DEMO/home"
rui history --source demo --finding rule-ledger-dup --home "$DEMO/home"
```

The stored `checkpoint-populated` is forwarded as `--after`, and the
tape's delta document commits as the next transaction:
`"records":1, "edges":1, "checkpoint":"checkpoint-delta"`. `history` now
returns two bundles — the newly addressing `repair-c` (running,
unconverged) next to `repair-b`. Re-syncs are idempotent: an already
synced range produces no duplicates.

The tape is finite — once its recorded exports are consumed, another
`sync` gets no matching document and fails as a source error (exit 3).
Recreate the home to replay.

## 8. When the source does not speak the contract

A producer whose output fails decode or wire validation fails `sync` as
a *classified* error — never a crash, never a fabricated success. Point
the home at a stub that exits 0 while writing undecodable output:

```sh
printf '#!/bin/sh\necho "not-json"\n' > "$DEMO/not-taisan" && chmod +x "$DEMO/not-taisan"
rui init --home "$DEMO/home2"
rui source add taisan --id demo2 --bin "$DEMO/not-taisan" \
   --config "$DEMO/source.toml" --db "$DEMO/workloop.db" --home "$DEMO/home2"
rui sync --source demo2 --home "$DEMO/home2"
```

```text
error: source response failed wire validation: InvalidJson
```

That is exit 2 (the producer's output was invalid on a zero exit); the
same undecodable output on a non-zero exit is a source failure, exit 3.
Failure modes are distinguishable: contract and bound violations are
exit 2, an unreachable or hanging source is exit 3, a local store fault
or busy lock is exit 4, and an identity/epoch/digest conflict is exit 5
(see the exit table below).

## The converge pattern

The intended call site converges before acting: `sync` refreshes the
index, then `recall`/`history` gather past cases related to a finding —
including whether an earlier repair was verified — and `explain` expands
one record's citations and incident edges. Search failures are honest:
answers that ran on a stale or partial index say so (see below), so a
repair policy is never built on silently incomplete evidence.

The measured small trial — including the full call-site example, the
failure-class handling, and the fixture/live evidence split — is
recorded separately in `docs/trials/2026-11-20-r5-small-trial.md`.

## Output and failure contract

Every answering command writes exactly one `rui-output/1` JSON document
to stdout. `answer.status` is one of:

| Status | Meaning |
| --- | --- |
| `answered` | The query was answered with complete grounds. |
| `incomplete` | Candidates exist but lack repairs or verifications. |
| `abstained` | Nothing matched within the known search scope. |
| `unanswerable` | The queried record is absent from the committed index — including the case where no sync has committed yet. |

`last_sync` appears in **every** answer — this is the stale-index rule:
an answer always carries the committed checkpoint string it was
computed from (`null` only when no sync has ever committed). `coverage`
names the declared gaps and descriptor-declared artifact absences in the
committed evidence so partial history stays partial — its shape is
per-scope: envelopes that do not answer
from the committed index (`init`, `source add`, `sync`) emit
`"coverage": {}`, while answers that read the committed index
(`history`, `recall`, `explain`, `status`) carry
`"coverage": {"rows": [...]}` — a `sync` report carries its coverage
as a count inside its own bundle.
`missing_conditions` lists why a claim could not be made;
`warnings` carries non-fatal notes (unresolvable artifacts, other
records' gaps). A truncated answer reports `truncated: true` and
`dropped_bundles`; it never silently pretends completeness.

Errors never emit a partial document on stdout; the typed reason goes to
stderr and the process exits with a class code:

| Exit | Class | When |
| --- | --- | --- |
| 0 | success | A normal answer of any status — including `unanswerable` and `abstained`. |
| 2 | usage | Unknown arguments, missing required flags, both `--invariant` and `--category`, an out-of-range `--limit`; also contract/bound violations from the source (malformed or oversized output, `record_too_large`, `artifact_too_large`, configured limit exceeded). |
| 3 | source | The source could not be reached or timed out (`snapshot_expired` after the one transparent restart, `invalid_cursor`, a declared-available artifact it cannot serve). |
| 4 | store | Local store fault or an incompatible lock held. |
| 5 | conflict | Stored identity or integrity conflict — `checkpoint_expired`, `installation_mismatch`, `epoch_mismatch`, `digest_mismatch`, duplicate revision identities. A separate home is required for a new history generation; there is no auto-reset. |

These are the only classes the CLI emits — the *When* column lists
representative conditions, not an exhaustive table.
`docs/architecture.md` and `docs/source-contract.md` name conditions
*within* them (`schema`, `busy`) as reason labels for the exit class,
not additional classes: `schema` conditions land in exit 2 and `busy`
in exit 4.

The full per-condition mapping lives in `docs/source-contract.md`; the
recovery matrix lives in `docs/architecture.md`.
