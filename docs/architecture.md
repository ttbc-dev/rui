# rui architecture — sync boundaries, home layout, crash recovery

Status: implemented for the fake-executable contract; live interop is
separately gated (issue #26). This document describes the boundaries
and observable outcomes the current code provides — originally fixed as
the R2 design (issue #14) and carried through R3/R4. It specifies boundaries
and observable outcomes only; Relate schema detail beyond what these
boundaries require is out of scope. Authoritative inputs:
`docs/project-plan.md` §5–§9 and `docs/taisan-evidence-export-proposal.md`.
Wire-contract details and the full outcome-classification table live in
`docs/source-contract.md`.

Plan §8 fixes exit-code classes for query commands. This document
**extends the same classes to the sync context** and fixes the mapping
explicitly in the recovery matrix and in `docs/source-contract.md`.

## Home layout

One home per registered source (plan §3). Everything sync touches lives
under `RUI_HOME`:

```text
RUI_HOME/
  config.toml                  # typed settings, including the limits table
  graph/                       # Relate directory store — the published state
  objects/sha256/<digest>      # immutable artifact bytes, content-addressed
  receipts/<sync-id>/pages/    # raw export page bytes, durable once the
                               # export completes; referenced via receipt_id
                               # only for committed syncs
  staging/<sync-id>/           # per-sync scratch (see Sync phases)
  lock                         # advisory lock file (see Lock and busy)
```

`graph/` plus the source-state row it contains are the only published state.
`objects/` is durable content addressed by digest; unreferenced objects are
never searched and need no GC in the initial version. `receipts/` is the
durable raw-receipt store: verbatim page bytes of completed exports, kept
so that records the graph could not place (declared-gap links, additive
v1 fields) remain inspectable and recoverable (plan §7). Receipts from an
uncommitted export are unreferenced and never searched. `staging/` is
disposable scratch and is never authoritative.

Opening a home is validation only — it never creates or modifies
anything. A missing home and a malformed one (no `config.toml`, a missing
required subdirectory, a `lock` entry that is not a regular file) are
store errors (exit 4), surfaced before any sync work. `init` is the only
command that creates the layout, and it is idempotent: re-running it heals
a partially provisioned home.

## Sync phases

Sync is a linear pipeline. Phase names are stable identifiers — the
recovery matrix and the sync-recovery tests (plan §9 `tests/sync_recovery.rs`)
refer to them.

| Phase | Name | Effect |
| --- | --- | --- |
| P0 | `acquire-lock` | Take the exclusive home lock. Busy fails fast (exit 4). |
| P1 | `open-staging` | Create `staging/<sync-id>/`. Remove orphan `staging/*` left by dead syncs — only safe now, under the exclusive lock. |
| P2 | `fetch-pages` | Pull export pages, write each page's raw bytes verbatim to `staging/<sync-id>/pages/NNNN.json`. Pages are parsed and wire-validated as they arrive; nothing enters `graph/`. When the final `checkpoint` is staged, the complete page set is renamed to `receipts/<sync-id>/pages/` — receipts become durable *before* any commit attempt, so a post-commit crash cannot lose them. |
| P3 | `fetch-artifacts` | For each referenced artifact descriptor that declares `available` and whose digest is not already stored under `objects/sha256/`, fetch bytes to `staging/<sync-id>/tmp/`, verify SHA-256, then rename to `objects/sha256/<digest>`. An already-stored digest verifies in place and is not re-fetched. |
| P4 | `normalize` | Run `normalize` over the full batch (read from `receipts/<sync-id>/pages/`) plus the store's retained-revision index (`StoredIndex`). Output is domain nodes/edges plus coverage, in memory only. |
| P5 | `commit` | One graph transaction (see Commit boundary). The only phase that mutates published state. |
| P6 | `report` | Emit exactly one sync-report JSON document on stdout, remove `staging/<sync-id>/` — the success path only; a failed sync keeps its staging for diagnosis. |

A `<sync-id>` is an opaque unique directory name
(`<utc-timestamp>-<random>`), used only for staging naming and diagnostics.

Ordering rules:

- Validation runs on the staged batch, not per page. Links may reference
  records on later pages; page order never decides whether a reference
  exists (proposal, endpoint-resolution rule).
- P2 is the only phase that talks to the source for records. Once the final
  page's `checkpoint` is staged, the export is complete and the page set is
  promoted to `receipts/` — from that point on the raw receipts survive any
  later failure, including a post-commit crash (RM-17).
- P3 completes before P5, so the committed graph never asserts an artifact
  body that is not already on disk. Coverage rows may name an unfetched
  artifact — naming it as absent is not asserting its bytes.
- Staged pages are not a resume boundary. The only resume boundary is the
  committed checkpoint (plan §7). A failed or crashed sync re-fetches from
  the checkpoint; staging never continues a half-fetched page sequence.
- A page sequence that ends without a final `checkpoint` never commits.
  Transport incompleteness is a failure, not a coverage signal.

Process adapter (P2/P3 transport): `sync` spawns the registered
executable via argv only — no shell is invoked and no command strings
are interpolated. stdout and stderr are pipes drained on side threads,
so a verbose producer cannot deadlock on a full pipe; stdout retains at
most `export_json_bytes + 1` bytes and stderr is drained and discarded —
producer-controlled text never enters diagnostics. The artifact call's
`--output` path lives in a private per-call scratch directory (mode 0700
on Unix) under the system temp dir, removed on return. The child is
polled against the per-call deadline; a breach is killed and reaped. A
size watch bounds the artifact output file while the child runs — a
breach kills the child, and classification then waits for the exit
status: a natural non-zero exit stays a source fault (exit 3), otherwise
the bound violation (exit 2) is rui's own enforcement. Over-bound
stdout is likewise classified by the child's exit status after the
pipes drain, so the same producer behavior always maps to the same
class; a bound violation is reported rather than truncated into a
decode.

Retry rules inside one invocation:

- The only transparent retry is `snapshot_expired` (RM-3). It discards the
  staged pages and starts a **new export** — `--after <checkpoint>` when a
  stored checkpoint exists, or a tokenless initial export when it does
  not. It does not re-request the lost page sequence. The retry consumes
  the same 30 s per-call and 180 s per-sync budgets; there is no separate
  budget. A second expiry fails the sync.
- Any other P2 failure — transport error, timeout, `invalid_cursor` —
  fails the sync immediately. Callers re-run `sync`; reruns are idempotent
  because nothing committed.

## Lock and busy

`RUI_HOME/lock` is an advisory lock file. The lock is held for the duration
of any command that opens the home store, and released automatically on
process death (OS advisory locking — a crashed `rui` never wedges the home;
there is no lock-file-leftover protocol).

| Command | Lock |
| --- | --- |
| `sync` | exclusive |
| `recall`, `history`, `explain` | shared |
| `status` | shared |

`init` and `source add` never open the store and take no lock.

Acquisition is fail-fast: an incompatible held lock produces a `busy`
error (exit 4) immediately. There is no queueing or wait in the initial
version, and no service is started to take the lock.

`status` takes the shared lock even though it only reads committed state:
whether the Relate store tolerates a concurrent writer during reads is not
a contract R2 tests, and the uniform rule costs only an explicit busy
error. If the store's concurrency is later proven, `status` may drop the
lock as a documented change — not silently.

## Commit boundary

P5 performs **one graph transaction**, the *sync commit*.

Inside the transaction (atomic, all-or-nothing):

1. all node and edge revisions produced by P4 (old revisions retained;
   upsert keyed by the deterministic local ID, so redelivery is a no-op),
2. all coverage rows produced by P4,
3. the source-state row: `installation_id`, `store_epoch`,
   `protocol_version`, `mapping_version`, the opaque `checkpoint`,
   `snapshot_seq`, `last_sync` timestamp, the `receipt_id` naming
   `receipts/<sync-id>/`, and record/artifact counts.

Outside the transaction (durable but unpublished):

- artifact CAS objects under `objects/sha256/` — written in P3 *before*
  the transaction. A crash can leave an object the committed graph never
  references; it stays unsearched (plan §7). On rerun, an object already
  present under the same digest is not re-fetched — content addressing
  makes the write idempotent.
- page receipts under `receipts/<sync-id>/` — promoted at the end of P2,
  before the transaction. A failed sync leaves an unreferenced receipt
  directory: never searched, like orphan objects, and needing no GC in the
  initial version. The committed source-state row's `receipt_id` is what
  makes a receipt directory referenced.
- staged scratch under `staging/<sync-id>/` — deleted on success; kept on
  failure for diagnosis (the failed export's raw pages are the only copy —
  receipts promote only on a completed sequence) and swept at the next
  sync's P1 like a crash orphan.

The checkpoint is a field of this transaction. It is never written outside
it, never advanced alone, and never persisted when the transaction aborts.
The published graph and the published checkpoint therefore always describe
the same completed export.

This boundary requires old-or-new atomicity from the store: a crash or
abort mid-transaction must leave either the whole previous commit or
the whole new one. The implementation performs P5 as a single Relate
transaction over the pinned revision; a failure injected inside the
transaction leaves the prior graph and checkpoint byte-identical
(`tests/graph_contract.rs::injected_failure_inside_the_transaction_leaves_prior_state_unchanged`,
`tests/sync_recovery.rs::a_commit_abort_rolls_back_the_transaction`),
and a sync that fails before the commit publishes nothing
(`tests/source_process.rs::failed_sync_commits_nothing`).

Commit behavior by record class (acceptance: these are specified
separately):

| Record class | Commit behavior |
| --- | --- |
| Valid records | Normalized into nodes/edges and committed. Corrections arrive as new revisions: the old revision is retained, the current version is selected by `revision_seq`, and edges bind to the exact endpoint revision the source named — an old verification is never rebound to a corrected head. Tombstones retire their record (and folded attributes) as retractions; mere absence from a delta page is not deletion. |
| Absent evidence | Declared gaps, non-`available` artifact descriptors, and unresolvable relations commit as coverage rows only — never as fabricated edges or fake success. A page sequence that ends without the final `checkpoint` is transport-incomplete: it commits nothing and is a failure, not a coverage row. |
| Invalid records | Nothing commits. The transaction never begins; the sync fails per the recovery matrix. |

## Crash-recovery matrix

Every failure mode — and every non-trivial success mode a test must pin —
has one row. The sync-recovery test suite maps one test to one row.
"Nothing published" means `graph/` and the stored checkpoint are
byte-for-byte unchanged. On failure, stdout carries **no** document;
the typed reason and class go to stderr (plan §8: stdout carries exactly
one JSON document, errors are never converted into empty success).

| Row | Phase | Trigger | User-observable outcome | Persisted state | Recovery on next run |
| --- | --- | --- | --- | --- | --- |
| RM-1 | P0 | Another `rui` holds an incompatible lock | Exit 4 `busy`; stderr diagnostic | Nothing published; no staging created | Retry manually |
| RM-2 | P2 | Source error or call timeout on any page — a non-zero exit whose output fails decode or wire validation, or an unreachable/hanging call (a valid envelope stays authoritative per the decode-first rules) | Exit 3 `source`; stderr names the failed request | Nothing published; staging kept for diagnosis, swept at next sync's P1 | Re-runs `sync`; export restarts from the stored checkpoint |
| RM-3 | P2 | `snapshot_expired` mid-sequence | Staged pages discarded; one transparent restart inside the same invocation (`--after` the stored checkpoint, or a tokenless initial export when none exists; same budgets). A second expiry: exit 3 with reason `snapshot_expired` | Nothing published; staging kept for diagnosis, swept at next sync's P1 | Re-runs `sync` |
| RM-4 | P2 | `checkpoint_expired`, `installation_mismatch`, or `epoch_mismatch` | Exit 5 `conflict`; stderr states the identity/epoch conflict and that a separate home is required (plan §5: no auto-reset) | Nothing published | Human provisions a new home and runs a first sync there |
| RM-5 | P2 | Wire/schema violation on a completed call (a non-zero exit whose output fails decode or wire validation is RM-2 instead): malformed envelope or body, unknown protocol major version (`unsupported_protocol`), snapshot-pin inconsistency, `snapshot_seq != as_of`, body `source_id`/`revision` not matching its wrapper, non-identical repeated artifact descriptors other than a `sha256` difference (RM-7's digest conflict exits 5) | Exit 2 `schema` | Nothing published; staging kept for diagnosis, swept at next sync's P1 | Source/fixture must be fixed; retry reproduces |
| RM-6 | P2 | Record `body_sha256` does not match `body_json` bytes | Exit 5 `conflict` | Nothing published | Source data is corrupt or hostile; do not retry blindly |
| RM-7 | P4 | Revision conflict: same `(source_id, revision_seq)` with two revisions, or same identity with a different digest | Exit 5 `conflict` | Nothing published | Producer error; report upstream |
| RM-8 | P4 | Normalize failure: endpoint resolves in neither the staged batch nor retained history and no gap declares it (`DanglingEndpoint`), endpoint resolves to a non-node (`NonNodeEndpoint`), or endpoint kind violates the closed edge table (`WrongKindEndpoint`) | Exit 2 `schema` — a malformed export | Nothing published | Source must emit the missing record or a declared gap |
| RM-9 | P3 | Descriptor declares `unavailable` or `retention_expired` | No fetch attempted. The descriptor commits a state-carrying coverage row (`Artifact` class) in P4 — one row per descriptor, whether or not a matching gap was also declared; sync continues | Coverage committed with the batch | None needed; a recovered artifact arrives as a new revision |
| RM-10 | P2/P3 | A single record cannot fit the producer's 4 MiB page cap (`record_too_large`), or an artifact exceeds the 8 MiB cap — declared in the descriptor or reported as `artifact_too_large` | Exit 2 `schema`; the producer's reason code is passed through verbatim — both caps are contractual, so oversize is a bound violation, not a transient failure | Nothing published | Producer must split/shrink the record or artifact, or the contract must change |
| RM-11 | P3 | Descriptor declares `available` but fetch fails (`artifact_unavailable`, transport) | Exit 3 `source` | Nothing published; already-renamed objects stay unreferenced | Retry; refetch is idempotent |
| RM-12 | P3 | Fetched artifact bytes fail SHA-256 verification | Exit 5 `conflict` | Nothing published | Source data is corrupt or hostile |
| RM-13 | P2–P4 | Local limit exceeded: >20,000 records or >64 MiB JSON per export, >128 MiB artifacts per sync, >500 records/page, 180 s sync deadline | Exit 2 `schema` with reason `limit_exceeded` naming the limit | Nothing published | Raise the configured limit or wait for the split-sync design; a bare retry reproduces |
| RM-14 | P1–P3 | Staging write, receipt-promotion rename, or artifact rename failure (disk full, permissions) | Exit 4 `store` | Nothing published; partial staging/receipts/objects stay unsearched | Fix the filesystem and retry |
| RM-15 | P5 | Store failure inside the commit transaction | Exit 4 `store`; transaction aborts | Nothing published | Retry after the store fault is fixed |
| RM-16 | P2–P5 | Process killed before the transaction commits (crash, SIGKILL, power loss) | Command dies with no report; nothing visible to search | Nothing published; orphan `staging/`, `receipts/`, and `objects/` may remain — all unsearched | Next sync's P1 removes orphan staging; export refetches from the stored checkpoint, or restarts the tokenless initial export when none exists |
| RM-17 | P5–P6 | Commit succeeded but the report or P6 cleanup is lost (kill after commit, broken stdout) | Caller sees no report, but the checkpoint and receipts are stored — receipts were already durable before the commit | Sync committed; receipts referenced via `receipt_id` | Re-running `sync` resumes from the stored checkpoint and is a no-op delta — no duplicates |
| RM-18 | P2–P6 | Declared gaps present in a valid export | Exit 0; the committed coverage rows persist and the report carries their count | Committed with coverage | None; gaps and descriptor-declared absences stay visible in `coverage`/`last_sync` of later answers |
| RM-19 | P2 | Source snapshot advances between page requests | Exit 0; pages stay pinned to the sequence's `snapshot_seq` — post-watermark records are not in this export | Committed normally | The next `sync` picks up the newer records as a delta |
| RM-20 | P2–P6 | Correction or tombstone arrives as a new revision | Exit 0; old revision retained, current version selected by `revision_seq`, tombstone recorded as retraction | Committed normally | None |
| RM-21 | P2–P6 | Re-sync of an already-synced range | Exit 0; upsert by local ID produces no new records | Unchanged besides `last_sync` | None — this is the no-duplicate guarantee |
| RM-22 | P2 | The page sequence terminates without a final `checkpoint` — a page carries neither `next_cursor` nor `checkpoint`, or carries both | Exit 2 `schema` — the terminal-page contract is violated; a call that simply breaks mid-sequence is RM-2 instead | Nothing published; staging kept for diagnosis, swept at next sync's P1 | Source/fixture must be fixed |
| RM-23 | P2/P3 | Captured output exceeds a configured bound while the child runs — stdout past `export_json_bytes`, or the artifact `--output` file past the 8 MiB artifact cap | Over-bound stdout is classified by the child's own exit status: a clean exit (or rui's bound kill) is the bound violation → exit 2; a natural non-zero exit stays a source fault → exit 3. A breached artifact file kills the child and classifies the same way. stderr volume never kills the child and never enters diagnostics — it is drained and discarded | A valid envelope still answers normally; otherwise nothing published | Retry; a producer that emits unboundedly must be quieted or shrunk upstream |
| RM-24 | P0–P3 | Declared producer store path missing or not a regular file at call time, or the registration carries no store path (predates `--db`) | Exit 4 `store`; stderr names the declared path, or for a registration without one names the config and how to declare a store | Nothing published; the child is never spawned | Restore the declared path; for a registration without one, remove the `[source]` table from `config.toml` and re-register with the original `--id`/`--bin`/`--config` values plus `--db PATH` (`source add` never registers a second source) |

Rows RM-18 through RM-21 are success paths the test suite pins so that a
"passing" implementation cannot smuggle in duplicates, rebinding, or
silent re-fetch behavior.

Some exit-class asymmetries are deliberate. The 30 s **per-call**
deadline is a source timeout — the source did not answer — so it maps
to exit 3 like any other timeout (RM-2). The 180 s **sync** deadline is
a local work bound: a sync that outgrows it will outgrow it again on a
bare retry, so it maps to `limit_exceeded` like the volume limits
(RM-13). RM-22 is a contract violation (exit 2), not a transport
failure, because the producer returned a terminally-malformed sequence
rather than losing a call. And RM-23 is a local disk guard: the guard
kills the producer, so output that fails decode or wire validation on
the non-zero exit classifies like a source fault (exit 3), while a
complete envelope that decodes and validates stays authoritative.

## Checkpoint and cursor rules

- The stored `checkpoint` is the only resume token. It is stored opaquely,
  bound to `(installation_id, store_epoch)`; rui never parses it.
- A sync invocation resumes with `--after <checkpoint>`. `--cursor` values
  never cross an invocation boundary — they exist only inside P2 of one
  sync, with continuity enforced by the staged page sequence.
- Only the final page's `checkpoint` may be committed. A `next_cursor`
  page never advances state.
- An epoch or installation change invalidates the checkpoint (RM-4). There
  is no auto-reset: a new history generation requires a separate home.

## Limits

Three kinds of bound appear here — the two below plus a hardcoded
process-adapter guard described after the tables. **rui-configured
limits** (plan §7) are
typed, positive-validated values in `config.toml`; exceeding one is an
explicit error (RM-13), never silent truncation published as a complete
sync. **Contractual bounds** (proposal) are fixed by the wire contract —
they are not configurable, because raising them would accept what the
source contract forbids; exceeding one is a contract violation (RM-10) or
a producer signal (RM-3).

rui-configured limits:

| Limit | Value | Exceeded → |
| --- | --- | --- |
| Records per page (entity + link revisions) | 100 requested, 500 hard max | RM-13 |
| Records per export | 20,000 | RM-13 |
| Export JSON bytes | 64 MiB | RM-13 |
| Artifact bytes per sync | 128 MiB | RM-13 |
| Source call deadline | 30 s | RM-2 |
| Sync deadline | 180 s | RM-13 |

Contractual bounds (not configurable):

| Bound | Value | Violation → |
| --- | --- | --- |
| Bytes per page (producer-side cap) | 4 MiB | RM-10 (`record_too_large`) |
| Bytes per artifact | 8 MiB | RM-10 |
| Snapshot TTL | ≥ 10 min (producer-side) | RM-3 (`snapshot_expired`) |

The process-adapter guard announced above is the third, smaller kind: hardcoded
guards that bound rui's own resource use rather than any contract.
The stderr drain retains only a bounded buffer purely to keep the pipe
moving — the bytes are discarded, never classified, and never kill the
child (RM-23).

The `[limits]` table of `config.toml` carries the configurable values as
`records_per_page`, `records_per_export`, `export_json_bytes`,
`artifact_bytes_per_sync`, `source_call_timeout_secs` and
`sync_deadline_secs`; absent keys take the defaults above. An invalid
value — zero, negative or non-integer — fails config validation with a
store error (exit 4) before any sync work, and `records_per_page` may not
exceed the contractual hard max 500.

Very large histories are handled by a later split-sync design, not by
relaxing these limits silently.
