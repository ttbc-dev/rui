# rui usage — a reproducible walkthrough on a new home

This document walks the implemented CLI end to end. Every command exists
in `rui --help`; every output shown is emitted verbatim by the current
binary. Fixture-verified results and live interop with a real taisan CLI
are separate results — see `docs/source-contract.md` and issue #26 for
the live-acceptance gate.

```sh
rui --help
```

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

```sh
rui source add taisan --id taisan-local --bin /path/to/taisan --config /path/to/taisan.toml --home /tmp/rui-demo
```

```json
{"schema_version":"rui-output/1","query":{"command":"source add","home":"/tmp/rui-demo","id":"taisan-local","kind":"taisan"},"source":"taisan-local","last_sync":null,"coverage":{},"warnings":[],"answer":{"status":"answered"},"bundles":[],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":261}
```

Both `--bin` and `--config` must exist at registration time; a missing
file is a usage error (exit 2). Exactly one source is registered per
home. `source add` writes `config.toml` only — it never invokes the
source.

## 3. Sync

```sh
rui sync --source taisan-local --home /tmp/rui-demo
```

`sync` spawns the registered executable via argv — never through a
shell — as `taisan --config CONFIG evidence export
[--after CHECKPOINT | --cursor PAGE_CURSOR] --limit 100` and `taisan
--config CONFIG evidence artifact --id ID --sha256 DIGEST --output
PATH`. Stored checkpoints and cursors are forwarded verbatim. On
success it prints one sync-report JSON document and commits one atomic
graph transaction (see `docs/architecture.md`).

The export API is still a proposal
(`docs/taisan-evidence-export-proposal.md`). Until a compatible taisan
CLI is installed, `sync` fails as a *classified* error, never a crash
and never a fabricated success:

```text
error: source response failed wire validation: InvalidJson
# exit 2 — the stub emitted undecodable output
```

Failure modes are distinguishable: an unreachable or hanging source is
exit 3, an identity/epoch/digest conflict is exit 5, and a busy lock or
local store fault is exit 4 (see the exit table below).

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
{"schema_version":"rui-output/1","query":{"command":"status","home":"/tmp/rui-demo"},"source":"taisan-local","last_sync":null,"coverage":{"rows":[]},"warnings":[],"answer":{"status":"answered"},"bundles":[{"checkpoint":null,"committed_at":null,"home":"/tmp/rui-demo","installation_id":null,"snapshot_seq":null,"source":{"bin":"/path/to/taisan","config":"/path/to/taisan.toml","id":"taisan-local","kind":"taisan"},"store_epoch":null,"synced":false}],"missing_conditions":[],"truncated":false,"dropped_bundles":0,"rows_inspected":0,"latency":8}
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

## Output and failure contract

Every answering command writes exactly one `rui-output/1` JSON document
to stdout. `answer.status` is one of:

| Status | Meaning |
| --- | --- |
| `answered` | The query was answered with complete grounds. |
| `incomplete` | Candidates exist but lack repairs or verifications. |
| `abstained` | Nothing matched within the known search scope. |
| `unanswerable` | The queried record is absent from the committed index. |

`last_sync` appears in **every** answer — this is the stale-index rule:
an answer always names the committed checkpoint it was computed from
(`null` only when no sync has ever committed). `coverage` names the
declared gaps in the committed evidence so partial history stays
partial. `missing_conditions` lists why a claim could not be made;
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
| 4 | store | Local store fault or an incompatible lock held (`busy`). |
| 5 | conflict | Stored identity or integrity conflict — `checkpoint_expired`, `installation_mismatch`, `epoch_mismatch`, `digest_mismatch`, duplicate revision identities. A separate home is required for a new history generation; there is no auto-reset. |

The full per-condition mapping lives in `docs/source-contract.md`; the
recovery matrix lives in `docs/architecture.md`.
