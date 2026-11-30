# Evidence readiness audit: taisan v0.3 vs rui recall needs

Audit record for issue #58: determine whether a Taisan v0.3 producer
exports enough `rui-evidence/1` evidence for useful rui `history` and
`recall` before continuous collection starts. This is an audit, not an
implementation and not a deployment authorization. All exercised state
was synthetic and throwaway; no real installation, lane, credential or
operator data was touched, and no command dispatched work.

## Pinned revisions

| Component | Identity | Value |
| --- | --- | --- |
| Producer `taisan` (installed) | Homebrew Cellar version | 0.3.0 (`/opt/homebrew/bin/taisan`) |
| Producer `taisan` (installed) | Binary SHA-256 | `2db6ec43f3d895cd4080c156ffb92b332a2f76d0690ad97b41177785c574dc02` |
| Producer `taisan` (source) | Tag `v0.3.0` | `2d7da0c993d981bde4f0bbcab2597f2ee9927afd` (verified-code SHA `5f134b96` per the tag message) |
| Consumer `rui` (source) | Commit | `587661226c28ce274a845c5a8c89212422acb833` |
| Wire protocol | | `rui-evidence/1` |

The source inspection below is against tag `v0.3.0`; the runtime smoke
used the installed 0.3.0 binary whose digest is recorded above.

## Method

- Static inspection of the producer exporter
  (`crates/workloop-store/src/evidence.rs` at v0.3.0) and the consumer
  mapping (`src/source.rs`, `src/sync.rs`, `src/model.rs`, `src/query.rs`
  at the pinned rui commit).
- An isolated real-CLI smoke: a throwaway SQLite store was seeded
  through the store's own append-only `event_log` API with invented
  history (`w-audit-1`, `w-audit-2`; occurrences `occ-flaky`,
  `occ-unused`, `occ-stale`; repair handoffs `art-af1`, `art-bf1`;
  verifications `v-a1`, `v-b1`, `v-b2`), then the installed `taisan` and
  a debug `rui` build ran `sync`/`status`/`history`/`recall`/`explain`
  against it. A correction judgment (`j-b2`) plus a second verification
  were appended between syncs to exercise the incremental path.
- The seeded store is distinguished from production evidence throughout:
  every result below describes synthetic state only.

## Trace: one review finding through the export

Using seeded occurrence `occ-flaky` (source key `key-occ-flaky`), sealed
in `round:round-a1` against `head-a1`, judged `Fix` (`j-a1`), repaired by
`art-af1` producing `head-a2`, verified by `v-a1` (pass):

| Evidence element | Producer v0.3.0 | Consumer view | State |
| --- | --- | --- | --- |
| Finding identity | `occurrence_id` + `source_finding_key` exported; every judgment mints a new immutable revision (`r1` unjudged → `r2` open) | `history --finding key-occ-flaky` resolves the finding and its revisions | retained |
| Finding body text | Exported `body: null` + `not_recorded`/`body` gap **even though `FindingOccurrence.summary` is retained in `event_log`** | surfaced as coverage rows; `history` reports the gap in `missing_conditions` | **retained in store, not exported** |
| Severity / position / thread_id / content_digest | Retained on the store occurrence; dropped at export (no wire field carries them). `severity` is an adjacent field, not the contract `category` | invisible to the consumer | retained, not exported |
| Category / invariant binding | `category: null`, `invariants: []` always; no `finding_violates_invariant` links are ever emitted (`emit_finding_body`, evidence.rs) — no category or invariant binding exists in the store model | `recall --category` and `recall --invariant` always abstain | absent in store |
| Round membership | `round_has_finding` links with explicit endpoint revisions | `HasFinding`/`Violates` mapping | retained |
| Disposition judgments | New finding revision per decision (`open`/`accepted`/`dismissed`) | folded; current revision selected by `revision_seq` | retained |
| Repair attempt | Exported with `round`, `target_head` (base), `result_head`, `sequence`; binding assertion is `ModelInterpretation` derived from the recorded judgment | `history` bundle returns the attempt with provenance naming the derivation | retained (derived, labelled) |
| Verification | Exported with `name`, `tested_head`, `state`, `scope`; `exit_code` is always `null` (the store does not record one) | `Validates` edge to the repair with exact `tested_head` | retained; exit code absent in store |
| Verification output text | `VerificationResult.output` retained in store; not exported | invisible to the consumer | retained, not exported |
| Exact heads | `reviewed_head`, `target_head`, `result_head`, `tested_head` all exported as recorded literals | resolved on `history`/`explain` | retained |
| Artifacts / provenance | `event:<seq>` descriptors per record, digest-verified, fetched by `evidence artifact`; wrong digest → `digest_mismatch` exit 5 | fetched, hash-checked, cited in `explain` provenance | retained |
| External review ingestion | **No ingestion path exists**: findings enter only through sealed `Review` observations from the bound review actor (`seal_round`); nothing imports outside review comments | cannot be traced | absent |

## Isolated smoke results (synthetic state)

Commands run from a throwaway directory outside the tree holding the
seeded `workloop.db` (`$D` below); the rui home (`$H`) and the producer
config path (`$C`) were likewise throwaway:

```sh
cd $D   # contains the seeded workloop.db
rui --home $H init
rui --home $H source add taisan --id t1 --bin /opt/homebrew/bin/taisan --config $C
rui --home $H sync --source t1        # 30 entities, 25 links, 20 artifact descriptors, 6 body gaps
rui --home $H sync --source t1        # repeat: answered, 0 records inspected — idempotent
rui --home $H status --source t1      # 6 Body/NotRecorded coverage rows visible
rui --home $H history --source t1 --finding key-occ-flaky   # 1 bundle, answer: incomplete
rui --home $H recall --source t1 --category bug             # abstained (3 uncategorized + body gaps)
rui --home $H recall --source t1 --invariant inv-x          # abstained (body gaps)
rui --home $H explain --source t1 --record verification:v-b1 # typed view + artifact citations
# append correction judgment + second verification, then:
rui --home $H sync --source t1        # delta committed; binding edge retargeted to occ-stale@r2
# negative case — a second throwaway cwd with no workloop.db:
cd $D2 && rui --home $H2 init && rui --home $H2 source add taisan --id t1 --bin /opt/homebrew/bin/taisan --config $C
rui --home $H2 sync --source t1       # silent empty sync: producer auto-created workloop.db, empty index committed
rui --home $H sync --source t1        # same cwd, committed home: installation_mismatch, exit 5
```

Direct producer checks: `evidence artifact` with a wrong digest →
`digest_mismatch` (exit 5). Full + incremental export, idempotent
re-sync, gap reporting and artifact retrieval all behaved as the
contract requires on synthetic state. This does not certify any real
installation.

## Documented-limitation recheck

Both limitations from `docs/taisan-live-interop-acceptance.md` **still
apply at v0.3.0**, and each is sharper than recorded:

1. **Finding-body/category abstention — still applies, reason
   inaccurate.** The exporter emits `body: null` with a
   `not_recorded`/`body` gap whose reason reads "finding body text is
   not retained". The store does retain the text
   (`FindingOccurrence.summary`, `severity`, `position`, `thread_id`);
   the exporter chooses not to emit it. By static inspection the
   exporter emits `body: null`, `category: null` and no invariant
   binding for every finding revision, so `recall` can only abstain on
   v0.3.0 evidence — observed on the synthetic run, inferred (not
   measured) for production stores.
2. **Working-directory limitation — still applies, with a new sharp
   edge.** The consumer never passes `--db` and never sets the child's
   working directory; the producer resolves its default `workloop.db`
   relative to rui's cwd. At v0.3.0 a missing file is **auto-created**:
   running `sync` from a directory without a store mints a fresh empty
   store (new `store_id`/`epoch`) and the export succeeds with an empty
   history. A **fresh** rui home then commits that empty index as a
   successful sync with zero warnings. An already-committed home fails
   correctly with `installation_mismatch` (exit 5), so the silent-empty
   case only affects the first sync of a home.

## Gap classification: blocks recall vs blocks collection only

| Gap | Class | Blocks |
| --- | --- | --- |
| Finding body text not exported (retained as `summary`) | retained, withheld | **useful recall** — no way to judge what a finding was about |
| No category on findings | absent in store (the adjacent `severity` field is retained but is not a category and is not exported either) | **useful recall** — `--category` can never match |
| No `finding_violates_invariant` links / `invariants: []` | absent | **useful recall** — `--invariant` can never match findings |
| No external review ingestion path | absent | **coverage of external findings** — collection is complete for sealed rounds only |
| `VerificationResult.output` not exported | retained, withheld | reduced explainability of a check |
| `exit_code` on verifications | absent in store | minor — state/scope still exported |
| Store location inexpressible + silent auto-create on wrong cwd | defect-class usability gap | **collection correctness** — a fresh home can silently index an empty store |
| `next_execution`/`invocation` detail, spec `sources` | partially exported | collection only |

**Verdict:** collection (continuous `sync`) is viable — full and
incremental export are contract-correct and idempotent on the exercised
synthetic state. Useful **recall is not**: every `recall` query abstains
because no exported finding carries body text, a category or an
invariant binding — and of the three only the body text exists in the
store at all (as `summary`).
`history` is partially useful (identities, dispositions, repair and
verification chains with exact heads and provenance) but cannot tell the
user what the finding said.

## Follow-up issues filed

- ttbc-dev/taisan#544: export the retained finding `summary` (or correct
  the `not_recorded`/`body` gap reason)
- ttbc-dev/taisan#545: export a category/invariant binding for findings
  (`severity` retained, `finding_violates_invariant` never emitted)
- ttbc-dev/taisan#546: `evidence export`/`artifact` silently create an
  empty store at the `--db` path instead of failing
- #61: source registration cannot express the producer store location
  (`--db`/working directory)

## Boundaries

- Synthetic state only; nothing here certifies a real installation or
  production evidence. Compatibility of any given taisan install must be
  checked before relying on it.
- No live dispatch, credential change or production write was performed.
- The seed tooling lives outside this tree; only revisions, digests and
  synthetic ids are recorded here.
