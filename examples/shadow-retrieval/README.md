# Shadow retrieval example (issue #29)

A fail-open shadow wrapper that logs `rui` retrievals as
`rui-shadow/1` JSON-lines records for later usefulness analysis —
read-only toward the producer and the caller's decision path (its only
writes are the log itself and rui's own `sync` refresh of its committed
index). The schema, outcome classes, immutable-ID rules, and adoption
contract live in `docs/shadow-retrieval-logging.md`.

- `shadow_retrieval.py` — the wrapper (Python 3, stdlib only).
- `run-synthetic-demo.sh` — runs the real `rui` binary against a
  synthetic tape served by `tests/fake_taisan.py` and emits every
  outcome class plus an outcome-correlation record.
- `sample-log.jsonl` — the verbatim output of that run.

Reproduce:

```sh
cargo build
examples/shadow-retrieval/run-synthetic-demo.sh /tmp/shadow.jsonl target/debug/rui
```

All rui state is synthetic and thrown away under `mktemp`; nothing
private is touched or logged. The wrapper always exits 0.
