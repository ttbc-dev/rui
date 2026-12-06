# rui v0.1.0 — release notes draft

Draft for the `v0.1.0` GitHub Release. Publication of the tag and release
is an owner-only action; this document is the proposed text.

---

## rui v0.1.0

First public source release of **rui**, a local CLI that pulls execution
history from a compatible producer (taisan) through a read-only evidence
export, normalizes it into an experience graph, and searches that graph
with provenance intact.

An experience graph for software factories: turning execution history
into reusable, evidence-backed knowledge.

### What is implemented

- `rui init` — create a home directory (`config.toml`, `graph/`,
  `objects/sha256/`, `receipts/`, `staging/`, `lock`).
- `rui source add taisan --id ID --bin PATH --config PATH --db PATH` —
  register a single evidence source per home: producer executable, its
  config file, and its declared store path.
- `rui sync --source ID` — spawn the producer's `evidence export` /
  `evidence artifact` commands, stage and validate every page, verify
  artifact SHA-256 digests, and commit nodes, edges, coverage rows and
  the resumption checkpoint in one atomic Relate transaction. A failed
  run publishes nothing; a rerun resumes from the committed checkpoint
  without duplicates.
- `rui status --source ID` — report the committed checkpoint, sync state
  and declared coverage.
- `rui history --source ID --finding KEY` — repair attempts recorded for
  a finding, ordered by attempt sequence, each bound to the
  verifications that tested it.
- `rui recall --source ID (--invariant ID | --category CATEGORY)` —
  retrieve past findings sharing an invariant or category, with their
  attempts and verifications.
- `rui explain --source ID --record KEY` — expand one record into its
  typed view, artifact citations and incident edges.
- A versioned output contract (`rui-output/1`): every answer carries
  `answer.status`, `last_sync`, `coverage`, `missing_conditions` and
  `warnings`; errors exit with a typed class code (2 usage, 3 source, 4
  store, 5 conflict).

### Design properties

- **Evidence-backed.** Every node and edge keeps its full source
  identity `(installation_id, store_epoch, source_id, revision)` plus
  body digest, assertion kind, fetch time and artifact citations. Edges
  bind the exact endpoint revision the source named; a corrected head is
  never rebound to an old verification.
- **Honest gaps.** Missing evidence commits as coverage rows — never as
  fabricated edges or silent absence. `incomplete`/`abstained` answers
  name what could not be established.
- **Embedded store.** The graph lives in a Relate directory store under
  the home; no server, no separate database. rui never writes to the
  source and never reads the source's internal store.

### Verification status

Three evidence tiers, kept separate:

- **Automated fixture verification** — the protocol, normalize, graph,
  sync-recovery and retrieval contract suites over the committed fixture
  corpus, plus the fake-executable suite. This is what CI runs on every
  change: `cargo fmt --all --check`, `cargo build --locked`,
  `cargo test --locked`, `cargo clippy --locked --all-targets --
  -D warnings`, and fixture regeneration with a clean-tree check.
- **Isolated real-CLI synthetic interoperability** — one manual
  acceptance run of the real consumer against a real compatible
  producer CLI on a seeded synthetic store, recorded in
  `docs/taisan-live-interop-acceptance.md` (issue #26). It exercised the
  real process boundary once; it is not a reproducible CI gate and does
  not certify any installed producer.
- **Production operation — not yet verified.** rui has not run against a
  production installation or production history. Whether a given
  producer installation speaks `rui-evidence/1` must be checked per
  machine (see `docs/source-contract.md`).

This release makes no claims of measured improvement, fix-rate or cost
reduction, or autonomous self-improvement. Retrieval is deterministic
traversal of source-asserted relations — no embeddings, no ranking
model, no feedback into the source.

### Install

```sh
git clone https://github.com/ttbc-dev/rui.git
cd rui
cargo install --path . --locked
```

Rust 1.99.1 (pinned by `rust-toolchain.toml`). All dependencies resolve
from public sources — crates.io plus the pinned public Relate git
revision. A reproducible end-to-end quickstart on synthetic evidence is
in `README.md`.

### Known limitations and notes

- Exactly one source registers per home; use a separate home per
  producer installation.
- Compatibility is per installation: confirm the producer binary offers
  `evidence export` and `evidence artifact` (protocol `rui-evidence/1`)
  before registering.
- Transitive dependency advisories via the pinned Relate revision —
  `heapless` soundness advisories and `chrono`/`chrono-tz` maintenance
  status — are an accepted residual risk: the static reachability
  analysis is not a formal safety proof, `relate` stays pinned, and
  issue #74 remains open as the upstream-update tracker. Details are in
  the OSS publication readiness audit.
- `publish = false`: this is a source release; there is no crates.io
  publication and no binary distribution in this release.

### License

MIT OR Apache-2.0, at your option (`LICENSE-MIT`, `LICENSE-APACHE`).
The hero illustration at `assets/rui-hero.webp` is excluded; see
`assets/LICENSE.md` for its terms.

### Release revision

Tag `v0.1.0` is to be created by the owner on the final approved
`main` revision after the pre-publication checklist in
`docs/prepublication-checklist-v0.1.0.md` is signed off.
