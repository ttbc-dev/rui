# rui — project plan and initial implementation spec

Created: 2026-11-17. Status: historical plan. The consumer CLI is implemented, and an isolated, fully synthetic live acceptance run against a real compatible producer is recorded in `docs/taisan-live-interop-acceptance.md` (issue #26).

## 1. What we are building

rui is a local CLI that starts from a code review finding and searches past findings, repair attempts, and verification results with provenance. The first user is a person — or a converge agent — deciding how to respond to a finding.

It pulls history from taisan's read API, normalizes it into rui's evidence format, and stores it in an embedded graph database. ship, review, and converge do not record into rui. The authoritative record of execution is taisan and the raw material it recorded; rui holds a rebuildable search index.

The first user experience is "find past cases related to this finding, and the repair and verification that happened then." It does not prioritize findings, apply fixes automatically, or merge.

## 2. Scope of the initial version

- Pull history, corrections, and provenance artifacts from taisan. CLI JSON is the first API transport; no HTTP server.
- Resumable incremental sync that does not duplicate records no matter how many times the same history is fetched.
- Search past cases by a finding's common invariant or explicit category.
- Search repair attempts against a finding and the results that verified each attempt's artifacts.
- Return provenance, assertions, target heads, and gaps/truncation/sync range as JSON.
- With no server, no LLM, no embeddings, and no production taisan environment, run sync-to-search on synthetic fixtures.
- After the taisan API is complete, verify read interop through the same path using the real CLI.

The initial version excludes general workflow control, automatic triage of findings, learned similarity search, MCP, a web UI, a resident scheduler, and cross-installation integration. Q3-style compound-condition search is a follow-up candidate and not a completion criterion of the initial version.

## 3. Typical usage

```sh
rui init --home ./rui-state
rui source add taisan --id local --bin taisan --config /absolute/path/config.toml --db /absolute/path/workloop.db
rui sync --source local
rui recall --source local --category contract-mismatch --limit 5
rui history --source local --finding f-example --limit 5
rui explain --source local --record rec-example
rui status --source local
```

This is a new CLI spec for rui; it does not claim that these commands already exist. `rui-state` is the user's data directory and does not need to live in a source repository. `--home` is common to all commands; it defaults to `RUI_HOME`, and if unset, to `rui/` under the XDG data directory. The initial version registers exactly one source. To register another installation, use a separate home.

A converge caller runs `sync` right before deciding a repair policy, then `recall` or `history`. Even when sync fails, it can search the explicitly identified past index. Search results always include the last sync point and source state. Post-run sync uses the same command. An auto-start hook is a later addition; the initial version is invoked manually.

## 4. Ownership and dependencies

```text
ship / review / converge
          │ normal history recording
          ▼
       taisan
          │ read-only evidence API
          ▼
 rui source adapter → verify & normalize → local evidence and graph
                                          │
                                          ▼
                                  recall / history / explain
                                          │
                                          ▼
                                  human / converge judgment
```

| Owner | Responsibility |
| --- | --- |
| taisan | Authoritative record of Work/Execution/Invocation, review rounds, finding occurrences, repairs, verifications, and outcomes. Exports recorded facts and raw material. |
| rui source adapter | Verifies versions, installation identity, snapshots, pages, and artifact digests. Does not depend on taisan's internal DB or internal Rust crates. |
| rui domain/importer | Normalizes into an evidence format that preserves source identity; validates types, relations, and head bindings. |
| rui store/query | Retains history and provenance, traverses established relations, and returns evidence bundles. |
| Caller | Judges whether search results apply, and verifies the current code and conditions. |

External record bodies and locators are untrusted input. Agents must not treat quotations as execution commands. rui never shell-evaluates source bodies.

## 5. taisan API contract

The proposed taisan addition is specified by the companion document "Read-only evidence history export for rui". Below are the key points of the initial contract both implementations fix.

```sh
taisan --config CONFIG --db DB evidence export [--after CHECKPOINT | --cursor PAGE_CURSOR] --limit 100
taisan --config CONFIG --db DB evidence artifact --id ARTIFACT_ID --sha256 DIGEST --output NEW_PATH
```

Both began as proposed additions. A compatible producer implementation now exists and passed the isolated synthetic live acceptance recorded in `docs/taisan-live-interop-acceptance.md` (issue #26). That run covers one tested local execution and makes no claim about production deployment or general availability. Do not substitute the existing `work-list`/`work-detail` for a full-history export.

- export returns immutable revisions in change order. Running, failed, and unconverged Work is included.
- An entire page sequence is pinned to the same `installation_id`, `store_epoch`, and `snapshot_seq`. New changes after the first page are fetched by the next sync.
- `--after` is the opaque checkpoint of a previously completed export; `--cursor` is for page continuation only. rui never parses their contents.
- Only the final page returns `checkpoint`. Intermediate pages return `next_cursor`.
- An export payload carries `entities`, `links`, `artifacts`, and `gaps`. Each record has an immutable revision and digest.
- Raw artifact bytes are not embedded in the export body. They are fetched in a separate operation and SHA-256-verified on the rui side.
- Missing history, expired retention, and unretrieved reviews are distinguished from empty success and reflected in per-scope coverage after ingest.
- If the source epoch changes, do not reuse the existing checkpoint. Do not auto-reset; require a first sync in a separate home.

If wire schema details change during taisan implementation, update rui's protocol fixtures and design documents in the same change. Never report fixture success against an unimplemented API as live interop success.

## 6. rui's evidence model

A Work is a group; a Run is one Execution. An Invocation is not an independent Run. When multiple explicit repair attempts exist, record each as a Remediation.

| Node | Main attributes |
| --- | --- |
| Run | work key, execution key, start/end, state, base/head, coverage |
| Requirement | dispatch-time request body, source revision |
| Invariant | explicit preservation condition, category, assertion |
| Finding | occurrence identity, body, category, review round, reviewed head, status |
| Remediation | attempt identity, target finding, target/resulting head, status, sequence |
| Verification | command/check, tested head, status, exit code, scope |
| Outcome | execution/review/publication scope, state, head |

Every node and edge is identified by `source installation + epoch + source id + revision`. Local IDs are deterministically derived from this tuple. Do not use identical body text, identical PRs, or identical timestamps as the basis of identity.

Stored shared information: the source record's digest, artifact ID and byte digest, locator, assertion, fetch time, mapping version, and source sequence number. Assertions are divided into `observed`, `source_claim`, `human_inference`, and `model_interpretation`.

Edges are limited to:

- Run → Requirement: ADDRESSES
- Run → Invariant: MUST_PRESERVE
- Run → Finding/Remediation/Verification: HAS_FINDING / HAS_REMEDIATION / HAS_VERIFICATION
- Finding → Invariant: VIOLATES
- Remediation → Finding: ADDRESSES
- Verification → Remediation: VALIDATES
- Run → Outcome: RESULTED_IN

`VALIDATES` means "is the verification target", not success itself. If `tested_head == resulting_head` cannot be confirmed, do not create the edge; record a gap. A single successful check does not make the run or the finding resolution a success.

Create only relations the source explicitly states. Do not create relations from timestamps, commit order, or text similarity alone. If the source has no category or invariant, treat it as missing. The initial version does not auto-classify. Future annotations are separate records with author and rationale.

Initial search does not use `model_interpretation` as grounds for matching or verification success. Human inference may be displayed and used, but is shown as inference.

## 7. Storage, sync, and failure rules

A single Cargo package in Rust with an embedded Relate directory store. No server and no separate metadata DB. Relate is pinned as a public git dependency at revision `295cf6a9441f797783e3fe88b6206b8ad4016219` with default features disabled. Commit Cargo.lock and record dependency licenses.

```text
RUI_HOME/
  config.toml
  graph/
  objects/sha256/<digest>
  receipts/<sync-id>/pages/
  staging/<sync-id>/
  lock
```

- Sync is an exclusive writer per home. Concurrent search and sync is an explicit busy error in the initial version. No service is started to take the lock.
- Save all export pages to staging, then validate. If edges arrive before nodes, do not treat it as missing at page boundaries.
- Write immutable artifacts to a temporary file, verify the digest, then rename into the content-addressed path.
- Commit validated records, source state, and the final checkpoint in the same graph transaction. Never advance the checkpoint alone first.
- Source processing failure, artifact hash mismatch, invalid schema, or undeclared invalid references fail the sync. The published graph and checkpoint are unchanged.
- A link's endpoint revision resolves from the full page sequence or from already-stored revisions. If unresolvable due to retention etc., the source declares a gap naming that ID/revision. rui keeps that link in raw receipts, does not put it in the graph, and reflects it in coverage. Undeclared reference misses are never auto-converted into gaps. If the source later recovers the evidence, it re-notifies the endpoint and a new revision of the link as a delta.
- Missing/expired evidence the source reports as proper `gaps` is stored with coverage, never completed into fake edges or fake success. Distinguish snapshot transport completeness from history completeness.
- If a crash happens before commit, re-fetch from the checkpoint. If the response is lost after commit, read the stored checkpoint; reruns do not duplicate. Unreferenced objects are not searched. Automatic GC is not needed in the initial version.
- A different digest for the same source identity/revision is rejected as a conflict. Corrections via new revisions are accepted while retaining the old revision. Source revisions are opaque; the current version of the same source ID is selected by the monotonically increasing `revision_seq`. Two different revisions with the same ID and `revision_seq` are a conflict.
- The current version searched is selected in `revision_seq` order, and edges bind to the specified endpoint revision. Do not rebind old verifications to a new body. Only an explicit tombstone is interpreted as retirement; mere absence from an export is not deletion.

Initial limits: 100 records per page, hard max 500, 20,000 records and 64 MiB JSON per export, 8 MiB per artifact and 128 MiB per sync, 30 s per source call and 180 s per sync. Exceeding a limit ends with an explicit error; silently truncated data is never published as a complete sync. Limits are configurable with typed, positive-validated settings. Huge histories are handled by a later split-sync design.

## 8. Search and output contract

`recall` requires exactly one of `--invariant ID` or `--category CATEGORY`. ID matches and category matches are distinguished in the result. While taisan has no classification, users can start from `history`.

`history` returns all repair attempts for one finding in order, with bound verifications on each attempt. A failed repair and a later success are returned as separate facts; the former is not described as causing the latter.

Output is versioned JSON containing at least:

- `schema_version`, `query`, `source`, `last_sync`, `coverage`, `warnings`
- `answer.status`: `answered` / `incomplete` / `abstained` / `unanswerable`
- `bundles`: node/edge IDs, source revision, relations, assertions, provenance, heads, and verification state
- `missing_conditions`, `truncated`, `dropped_bundles`, `rows_inspected`, latency

With complete grounds, the status is `answered`; if candidates lack repairs or verifications, `incomplete`; if nothing matches within the known search scope, `abstained`. If the finding itself is absent from records the status is `unanswerable`, but when coverage is insufficient do not conclude "does not exist in the source."

A normal answer status exits 0; read the JSON to distinguish. Usage/schema errors are exit 2, source unavailable/timeout is 3, store/busy is 4, and conflict/hash mismatch is 5. Diagnostics go to stderr; stdout carries exactly one JSON document. Unknown flags are usage errors. Never convert an error into an empty success or an abstention.

Bundles default to 5, max 20; a single path is at most 4 hops; exploration scans at most 2,000 rows. On reaching a limit, return `truncated` and claim no completeness. Ordering is deterministic by match kind, source sequence, then stable ID. There is no user-supplied Cypher feature.

## 9. Scaffold layout

```text
Cargo.toml
Cargo.lock
rust-toolchain.toml
src/
  lib.rs
  main.rs
  cli.rs
  model.rs
  protocol.rs
  source.rs
  sync.rs
  graph.rs
  query.rs
tests/
  cli_contract.rs
  sync_recovery.rs
  retrieval.rs
  fixtures/taisan-evidence-v1/
docs/
  architecture.md
  source-contract.md
  usage.md
.github/workflows/ci.yml
AGENTS.md
README.md
.gitignore
```

`source.rs` implements exactly two sources: the protocol fixture and the real taisan process. DB operations are concentrated in `graph.rs`, sync control in `sync.rs`. No generic plugin framework and no workspace split.

The sketch of the main boundaries:

```rust
trait EvidenceSource {
    fn export_page(&mut self, request: ExportRequest) -> Result<ExportPage, SourceError>;
    fn fetch_artifact(&mut self, reference: &ArtifactRef, output: &Path)
        -> Result<(), SourceError>;
}
fn normalize(batch: VerifiedBatch) -> Result<EvidenceBatch, MappingError>;
fn sync(source: &mut dyn EvidenceSource, store: &mut Store, limits: &Limits)
    -> Result<SyncReport, SyncError>;
fn recall(store: &mut Store, query: RecallQuery) -> Result<SearchReport, QueryError>;
fn history(store: &mut Store, query: HistoryQuery) -> Result<SearchReport, QueryError>;
```

This is a signature design, not compiled code. Make IDs, revisions, and digests newtypes, and statuses enums. Do not make the domain API a pile of JSON Values and strings.

## 10. Initial tasks and completion criteria

Task IDs are identifiers within this plan, not existing GitHub issue numbers. The implementing agent creates issues in the target rui repository and ties the numbers to branches, commits, and PRs. Run the relevant tests before each PR.

### R0: scaffold and execution contract

No dependencies. Create the Rust CLI, library, JSON envelope, typed errors, CI, and the synthetic fixture directory. `cargo build`/`test` succeeds without a real taisan. Verify `--help`, `--version`, unknown flags, and stdout/stderr separation. Unimplemented `sync`/search paths must not return success.

### R1: protocol and evidence model

Depends on R0 and on the taisan-side T1 protocol schema and fixtures being settled. Define the taisan Proposal v1 schema as types; validate entity revisions, endpoints, assertions, artifacts, and gaps. Build a fixture where the page sequence stays pinned to the same snapshot even while the source snapshot is updated during export. Cover success, failure, unconverged, unverified, correction, source unavailable, and retention gaps. All fixture bodies are new synthetic data.

### R2: atomic, resumable sync

Depends on R1. From the fixture source, fetch multiple pages and run artifact digest verification, normalization, graph storage, checkpoint commit, and reopen verification end to end. A normal re-sync adds no records. Test a second-page failure, wrong digest, same-revision conflict, pre-commit crash, post-commit response loss, and busy via user-observable results. Distinguish legitimate source gaps from transport failures. Retain old revisions and never rebind a verification head after a correction.

### R3: history and recall

Depends on R2. Implement `history` first, then `recall` by invariant/category. On synthetic fixtures, return two repairs — one failed, one succeeded — as separate facts. Check wrong head, unknown verification, model interpretation, missing category, no candidates, and result limits. Verify that every returned edge's provenance resolves to a stored artifact fragment and matches the fixture's semantic content.

### R4: taisan process adapter

Depends on R2 and the taisan-side T1–T3. Execute via argv without a shell; validate the existing CLI envelope and inner protocol. With a fake executable, try invalid JSON, unknown version, non-zero exit, timeout, oversized output, and installation change. Live interop checks initial sync, incremental sync, mid-pagination update, correction, retention gap, and zero write operations on taisan. If the taisan API is incomplete, complete only the fake path and mark live interop as blocked. Do not bypass via direct reads of the internal DB.

### R5: usage guide and a small production trial

Depends on R3 and R4. Provide instructions by which a user can reproduce source registration → sync → history → recall → explain on a new home. Show a converge input example and how to handle search failures. Record setup/correction/sync time, the cases actually referenced, and why some did not help. Do not create post-hoc numeric thresholds for judging value; record usage facts and cost first.

The shortest implementation order is R0 plus taisan-side T1 contract/fixture settlement → R1 → R2 → R3. taisan-side T2/T3 proceed in parallel with R2/R3; once complete, run R4 → R5. Report fixture completion and live interop completion separately.

## 11. Initial version verification and deliverables

Pin the Rust toolchain to a version that works in the existing environment at implementation start. Assume an 8 GB environment; no DB server or Docker needed. Locally, run the target tests in order; CI runs:

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Deliverables include the CLI, synthetic fixtures, example sync/search runs, the API version, verification results, and remaining source gaps. Do not commit private execution history, local configuration, credentials, or a real store. Also confirm there is no automatic patch application and no mutation of taisan.

The new repository starts with an independent history. Dependencies resolve from public sources; do not place path dependencies on a developer's local checkout or environment-specific required paths. Record the owner's license choice before publishing; the choice is MIT OR Apache-2.0, recorded in `LICENSE-MIT` and `LICENSE-APACHE`. Keep `publish = false` — the license covers the repository, not a crates.io release.

## 12. Definition of success for the initial version

Success is "being able to sync and extract citable repair cases from real data without undue effort." Fixture passage alone does not claim everyday usefulness. The initial version provides search information usable by a human or converge; final judgment and execution responsibility remain with the caller.
