# rui usage — a reproducible walkthrough on a new home

This document walks every implemented command on a clean home. Every
command exists in `rui --help`; every shown output was emitted verbatim
by the current binary. A successful `sync` requires a real taisan CLI
implementing the proposal API — live interop is separately gated (see
`docs/source-contract.md` and issue #26), so the walkthrough shows the
verbatim commands and the classified failure a stub produces.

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

## 1. Create a home

```sh
rui init --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"init","home":"/tmp/rui-demo"},"source":null,"last_sync":null,"coverage":{},"warnings":[],"answer":{"status":"answered"},"bundles":[],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":320}
```

`init` creates `config.toml`, `graph/`, `objects/sha256/`, `receipts/`,
`staging/` and `lock` under the home. It is idempotent: re-running heals
a partially provisioned home. Home resolution order is `--home`, then
`$RUI_HOME`, then `rui/` under the XDG data directory.

## 2. Register the evidence source

`--config` and `--db` are checked at registration time — each must
name an existing regular file. `--config` is the taisan installation
config; `--db` is the producer store the source reads (taisan's
`--db`, default `workloop.db`). Both are canonicalized to absolute
paths, so later source calls never depend on the caller's working
directory. `--bin` is recorded verbatim and resolved when the source
is spawned, so a missing binary fails at `sync` as a source error,
not here. Create the stub, config and store in the same shell since
the next command reuses `$DEMO`:

```sh
DEMO=/tmp/rui-demo-taisan && mkdir -p "$DEMO"
printf '#!/bin/sh\necho "not-json"\n' > "$DEMO/taisan" && chmod +x "$DEMO/taisan"
: > "$DEMO/taisan.toml"
: > "$DEMO/workloop.db"
rui source add taisan --id taisan-local --bin "$DEMO/taisan" --config "$DEMO/taisan.toml" --db "$DEMO/workloop.db" --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"source add","home":"/tmp/rui-demo","id":"taisan-local","kind":"taisan"},"source":"taisan-local","last_sync":null,"coverage":{},"warnings":[],"answer":{"status":"answered"},"bundles":[],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":261}
```

A missing or non-regular `--config` or `--db` is a usage error
(exit 2); `--bin` is not checked at registration. Exactly one source
is registered per home. `source add` writes `config.toml`
only — it never invokes the source.

## 3. Sync

```sh
rui sync --source taisan-local --home /tmp/rui-demo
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
graph transaction (see `docs/architecture.md`).

The export contract originated as a proposal
(`docs/taisan-evidence-export-proposal.md`) and is now implemented by
a compatible producer: an isolated, fully synthetic live run through
the real CLI is recorded in
`docs/taisan-live-interop-acceptance.md` (issue #26). That is separate
manual evidence from the automated fixture suites below, and not a
guarantee about any particular installed producer. Whether
the taisan CLI on a given machine speaks `rui-evidence/1` remains a
per-installation question. When it does not, `sync` fails as a
*classified* error, never a crash
and never a fabricated success. Pointing it at the step-2 stub — a
script that exits 0 while writing undecodable output — yields:

```text
error: source response failed wire validation: InvalidJson
```

That is exit 2 (the producer's output was invalid on a zero exit); the
same undecodable output on a non-zero exit is a source failure, exit 3.
Failure modes are distinguishable: contract and bound violations are
exit 2, an unreachable or hanging source is exit 3, a local store fault
or busy lock is exit 4, and an identity/epoch/digest conflict is exit 5
(see the exit table below).

A successful `sync` needs an installed taisan CLI implementing
`rui-evidence/1`. The automated tests exercise that path through the
source-process boundary in `tests/sync_status.rs` and
`tests/source_process.rs` against fixture-serving fakes; the isolated
live acceptance in `docs/taisan-live-interop-acceptance.md` is separate
manual evidence. Neither proves that an arbitrary installed binary is
compatible.

## 4. Search the committed index

`history`, `recall`, `explain` and `status` answer strictly from the
last committed index, under the shared home lock, in read-only mode.
They never touch the source.

```sh
rui history --source taisan-local --finding finding-a --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"history","finding":"finding-a","home":"/tmp/rui-demo","limit":5},"source":"taisan-local","last_sync":null,"coverage":{"rows":[]},"warnings":[],"answer":{"status":"unanswerable"},"bundles":[],"missing_conditions":["no sync has committed to this home"],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":0}
```

```sh
rui recall --source taisan-local --category crash --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"category":"crash","command":"recall","home":"/tmp/rui-demo","limit":5},"source":"taisan-local","last_sync":null,"coverage":{"rows":[]},"warnings":[],"answer":{"status":"unanswerable"},"bundles":[],"missing_conditions":["no sync has committed to this home"],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":0}
```

`recall` requires exactly one of `--invariant ID` or `--category
CATEGORY` — supplying both or neither is a usage error (exit 2).

```sh
rui explain --source taisan-local --record finding-a --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"explain","home":"/tmp/rui-demo","record":"finding-a"},"source":"taisan-local","last_sync":null,"coverage":{"rows":[]},"warnings":[],"answer":{"status":"unanswerable"},"bundles":[],"missing_conditions":["no sync has committed to this home"],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":0}
```

`--limit N` (history, recall) bounds answer bundles to 1–20, default 5;
truncated answers set `truncated: true` and report `dropped_bundles`.

```sh
rui status --source taisan-local --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"status","home":"/tmp/rui-demo"},"source":"taisan-local","last_sync":null,"coverage":{"rows":[]},"warnings":[],"answer":{"status":"answered"},"bundles":[{"checkpoint":null,"committed_at":null,"home":"/tmp/rui-demo","installation_id":null,"snapshot_seq":null,"source":{"bin":"/tmp/rui-demo-taisan/taisan","config":"/tmp/rui-demo-taisan/taisan.toml","db":"/tmp/rui-demo-taisan/workloop.db","id":"taisan-local","kind":"taisan"},"store_epoch":null,"synced":false}],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":8}
```

On a home that has synced, `status` reports the committed checkpoint,
`installation_id`, `store_epoch`, `snapshot_seq`, commit time and the
committed coverage rows.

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
