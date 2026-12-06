# rui source contract — the taisan evidence boundary from the consumer side

Status: implemented for the fake-executable contract, and additionally
exercised once against a real compatible producer in an isolated,
fully synthetic run recorded in
`docs/taisan-live-interop-acceptance.md` (issue #26); that run is
separate evidence from the fake-executable suite, not production
certification.
This document describes what the current
code assumes the source guarantees and how it classifies every outcome
of a source call into commit, archive-with-coverage, or fail — every
reason code is exercised by the fake-executable suite
(`tests/source_process.rs::every_reason_code_has_a_failing_fake_case`,
which iterates all `ErrorCode` variants). The fake suite remains the
independent regression evidence for every future change. The
authoritative producer-side proposal is
`docs/taisan-evidence-export-proposal.md`; if the wire schema changes
during taisan implementation, this document and the protocol fixtures
change in the same commit (plan §5).

## Operations and identity

rui consumes exactly two operations:

```sh
taisan --config CONFIG --db DB evidence export [--after CHECKPOINT | --cursor PAGE_CURSOR] --limit 100
taisan --config CONFIG --db DB evidence artifact --id ARTIFACT_ID --sha256 DIGEST --output NEW_PATH
```

Both are read-only. rui never writes to taisan, never reads taisan's
internal store, and never substitutes `work-list`/`work-detail` for the
export. `DB` is the store path declared at `source add` (canonicalized
to an absolute path), so store resolution never depends on the caller's
working directory; a declared path missing at call time fails the call
explicitly — the producer's empty-store auto-create is never reached.

Record identity is the tuple `(installation_id, store_epoch, source_id,
revision)`. The current revision of a logical source ID is selected by
strictly increasing `revision_seq`, never by comparing `revision` text.
Two revisions sharing `(source_id, revision_seq)`, or one identity with two
digests, are conflicts (RM-7).

`checkpoint` and `next_cursor` are opaque. rui stores and returns them
verbatim and never parses them.

Process-adapter specifics (the implemented transport): the executable
is spawned via argv only, never a shell. Captured stdout is bounded by
`export_json_bytes` *per call* — the cap is enforced while the child
runs and again before parsing, so oversized output is a bound violation
(exit 2), never a truncated decode. Artifact output is bounded by the
8 MiB contractual cap; the declared digest and `bytes_written` are
validated before the payload is read.

**Decode-first classification.** The captured stdout is decoded and
wire-validated first; the exit status is consulted only when that
fails. Three branches:

1. An output that decodes and validates is authoritative — even on a
   non-zero exit, a structured error envelope yields its own reason.
2. Output failing decode or wire validation on a non-zero exit is a
   source failure (exit 3).
3. Output failing decode or wire validation on a zero exit is a schema
   failure (exit 2, RM-5).

stderr is drained and discarded — it never decides the answer and never
enters rui's diagnostics (producer-controlled text is not a safe
identifier).

## Snapshot and pagination guarantees rui relies on

- A page sequence is pinned to one `(installation_id, store_epoch,
  snapshot_id, snapshot_seq)`; a page disagreeing with the sequence's pin
  is a schema failure (RM-5).
- Non-final pages carry `next_cursor` and a null `checkpoint`; the final
  page carries a null `next_cursor` and the `checkpoint`. Only the final
  checkpoint authorizes advancing the sync position.
- A repeated cursor returns the same logical page; a write between page
  requests never appears in the current sequence.
- An endpoint revision resolves in the full staged page sequence or in
  retained history preceding the supplied checkpoint (rui's `StoredIndex`).
  Page order never decides resolvability.

## Outcome classification

Every source call outcome lands in exactly one of three classes. This table
is the classification the recovery matrix in `docs/architecture.md`
references; sync code must not invent a fourth outcome (e.g. silently
dropping a record).

### Class A — transport or source failure (sync fails, nothing commits)

The call failed or returned a structured error. Plan §8's exit classes are
extended to the sync context; the mapping below is authoritative for sync
(the recovery matrix rows are in `docs/architecture.md`).

Rule of thumb: **3** = the source could not serve or the call timed out;
**5** = stored identity or integrity conflict; **2** = the export or the
request violates the contract or a configured bound; **4** = local store
fault. Limit violations are class 2 — they are bound violations of input
or configuration, not transient source failures, and a bare retry
reproduces them.

| Condition / reason code | Exit | Row |
| --- | --- | --- |
| Source unreachable, non-zero exit with a structured `unavailable` | 3 `source` | RM-2 |
| Per-call deadline (30 s) exceeded | 3 `source` | RM-2 |
| `snapshot_expired` | one transparent restart (`--after` the stored checkpoint, or a tokenless initial export when none exists), then 3 `source` | RM-3 |
| `invalid_cursor` | 3 `source` — a source fault; rui only sends cursors the source issued | RM-2 |
| `checkpoint_expired`, `installation_mismatch`, `epoch_mismatch` | 5 `conflict` — stored identity is incompatible; a separate home is required | RM-4 |
| `artifact_unavailable` for a descriptor that declared `available`, or transport failure during fetch | 3 `source` | RM-11 |
| `record_too_large`, `artifact_too_large`, descriptor `byte_length` over the 8 MiB cap | 2 `schema` — bound violation; the 8 MiB artifact cap is contractual | RM-10 |
| Local limits exceeded (records, export bytes, artifact bytes per sync, page size, sync deadline) | 2 `schema` with `limit_exceeded` naming the limit | RM-13 |
| `digest_mismatch` — record body or artifact bytes fail SHA-256 verification | 5 `conflict` | RM-6, RM-12 |
| Malformed envelope, unknown protocol major version (`unsupported_protocol`), schema violation, snapshot-pin inconsistency, `snapshot_seq != as_of` | 2 `schema` | RM-5 |
| Undeclared dangling endpoint (`DanglingEndpoint`), `NonNodeEndpoint`, `WrongKindEndpoint` | 2 `schema` — a malformed export, never auto-converted to a gap | RM-8 |
| Same `(source_id, revision_seq)` with two revisions; same identity with two digests | 5 `conflict` | RM-7 |
| Store/write/rename/commit failure inside the home | 4 `store` | RM-14, RM-15 |
| Declared store path missing or not a regular file at call time, or a registration carrying no store path (predates `--db`) | 4 `store` — a local precondition fault detected before spawn, distinct from a store failure inside the home | RM-24 |
| Incompatible lock held | 4 `busy` | RM-1 |

An undeclared reference miss is never auto-converted into a gap (plan §7).
If the source later recovers the evidence it emits the endpoint and a new
revision of the affected links as a delta.

### Class B — declared domain gap (archive with coverage, sync commits)

Gaps the source declares inside a successful snapshot are domain coverage
facts, not failures. **All four `GapCode` values archive with coverage —
no declared gap code fails the sync.** A failed call is Class A, never a
gap.

`gap.code` and `descriptor.availability` are different fields that happen
to share vocabulary: `retention_expired` as a gap code covers missing
*records*, while `retention_expired` as a descriptor availability covers
an *artifact*. They are not interchangeable.

| Declared gap | Coverage class | Notes |
| --- | --- | --- |
| `not_recorded` | as declared | The evidence never existed in the source. |
| `not_yet_observed` | as declared | Pending observation, e.g. an unretrieved review. |
| `retention_expired` | as declared | Purged history or artifact. A retention-boundary gap carries a `before_seq` scope rather than a record identity; a gap for a specific retained endpoint names the exact missing ID/revision. |
| `source_unavailable` | as declared | A declared scope of evidence the producer could not supply — distinct from a failed call (Class A). |
| descriptor `unavailable` / `retention_expired` | `Artifact` | The artifact is named but not fetched (RM-9). The descriptor itself is the declaration: its state-carrying coverage row commits whether or not a matching `Artifact` gap was also declared — see the artifact contract below. |

A gap may also be scoped to an emitted record's exact revision: a null
finding `body` carries a gap naming that revision with evidence class
`body`, and a null work `intent` one of class `intent`. The record is
still emitted and normalized; the gap names evidence that revision
lacks and is not a contradictory-class gap. The rule is one-directional:
required evidence has a mandated gap, but the contract does not forbid a
producer from declaring additional coverage on an emitted revision —
extra declared gaps are legal in any evidence class and commit as
coverage rows like any other declaration (#79).

Note the boundary: a gap **declared inside a successful page** is Class B;
a structured error returned **by a failed call** is Class A. The same word
("unavailable") means coverage when the source asserts it about retained
evidence and failure when it is the call's outcome.

The same archive-with-coverage treatment applies to mapping-derived
coverage rui produces during normalize:

| Coverage code | Meaning |
| --- | --- |
| `UnconfirmedHeadBinding` | `tested_head == resulting_head` could not be confirmed; no `VALIDATES` edge is created (plan §6). |
| `UnplaceableRelation` | A source-asserted relation or embedded reference could not be placed — e.g. its fold container exists only in stored history or is covered by a declared gap, or an embedded reference resolves to nothing. |

These are `CoverageCode` values, not `GapCode` values — what plan §6 calls
"record a gap" is this document's "coverage". The placement rule has three
tiers. A *link endpoint* that resolves in stored history produces a real
edge to the stored node, never coverage. A *fold container* (an
invocation's or review round's `execution`) that exists only in stored
history cannot receive folded attributes, so the record is
`UnplaceableRelation` coverage — the same applies when a declared gap
covers the container. A strict container reference that resolves in
*neither* the batch nor stored history and is not gap-declared is not
coverage at all — it is an undeclared dangling endpoint (RM-8, exit 2).

Coverage commits alongside nodes and edges. It is later returned in
`coverage` fields and `last_sync` state so callers see partial history as
partial.

### Class C — valid evidence (normalize and commit)

Schema-valid records whose declared references all resolve — against the
staged batch, retained history, or a declared gap — are normalized and
committed in the sync transaction.

## Artifact contract

- Descriptors carry ID, SHA-256, byte length, media type, availability, and
  revision identity. Repeated descriptors for the same artifact must be
  identical.
- `available` descriptors are fetched and SHA-256-verified before commit.
  Every non-`available` descriptor — `unavailable`, `retention_expired`,
  or any other state the vocabulary adds — commits an `Artifact`-class
  coverage row carrying the descriptor's declared state: exactly one row
  per descriptor identity, emitted whether or not a matching gap was
  also declared. An absent artifact is always an explicit record, never
  an implied gap that depends on a separate declaration. Declared
  `Artifact`-scope gaps remain for source-level omissions a descriptor
  cannot express and still commit as declared. A descriptor declaring
  `byte_length` over the 8 MiB contract cap is a contract violation, not
  coverage (RM-10).
- rui writes to a temp file, verifies the digest, then renames into
  `objects/sha256/`. An object already present under the same digest is not
  re-fetched — content addressing makes the write idempotent.
- The `evidence artifact` receipt envelope omits `sources` and `as_of`;
  they are accepted-export fields only, and a receipt that populates
  either field is a schema violation.
- Hash binding proves integrity of bytes, not that the artifact supports
  the record's claims. Source references are provenance, not
  corroboration.

## Compatibility

- rui accepts `protocol_version` `rui-evidence/1` and rejects unknown major
  versions (exit 2).
- Additive optional fields within version 1 are permitted and retained in
  raw receipts.
- Diagnostics carry codes, counts, and safe identifiers — never retained
  bodies, credentials, or host paths.

## What this contract forbids rui from doing

- No inference of relations from timestamps, commit order, or text
  similarity; only source-asserted relations become edges (plan §6).
- No treating absence from a delta page as deletion; only explicit
  tombstones retire a record.
- No rebinding an old verification to a corrected head; edges bind to the
  exact endpoint revision the source named.
- No presenting `model_interpretation` assertions as grounds for matching
  or verification success in the initial version.
