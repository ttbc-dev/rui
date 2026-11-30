#!/bin/sh
# Reproduce the shadow-retrieval example log against a synthetic store.
#
# Runs the real `rui` binary (cargo build output or --rui-bin equivalent)
# against a tape replayed by tests/fake_taisan.py — the same fixture-serving
# fake the contract tests use. No real taisan installation and no private
# data is involved. Usage:
#
#   run-synthetic-demo.sh <output.jsonl> [rui-bin]
#
# The log is written to <output.jsonl>; all rui state lives in a throwaway
# mktemp directory printed at the end.
set -eu

OUT=${1:?usage: run-synthetic-demo.sh <output.jsonl> [rui-bin]}
RUI_BIN=$(cd "$(dirname "${2:-target/debug/rui}")" && pwd)/$(basename "${2:-target/debug/rui}")
REPO=$(cd "$(dirname "$0")/../.." && pwd)
FIXTURES="$REPO/tests/fixtures/taisan-evidence-v1"
WORK=$(mktemp -d /tmp/rui-shadow-demo.XXXXXX)
TAPE="$WORK/tape"
HOME_DIR="$WORK/home"
SOURCE_ID=taisan-tape

mkdir -p "$TAPE"
# The populated export plus its declared-available artifact — the
# happy-path tape the contract tests assemble the same way.
cp "$FIXTURES/populated/export-page-01.json" "$TAPE/"
cp "$FIXTURES/populated/export-page-02.json" "$TAPE/"
# Drop the declared retention gap from this tape copy: with history
# before the retained boundary declared purged, every answer downgrades
# to `incomplete` and the `answered` class can never be exercised. The
# revision/artifact gaps stay — they keep `abstained`-under-gaps honest.
python3 - "$TAPE/export-page-01.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
gaps = doc["envelope"]["result"]["gaps"]
doc["envelope"]["result"]["gaps"] = [
    g for g in gaps if (g.get("scope") or {}).get("kind") != "history"
]
json.dump(doc, open(sys.argv[1], "w"))
PY
cp "$FIXTURES/artifacts/fetch-observations.json" "$TAPE/artifact-observations.json"
cp "$FIXTURES/artifacts/observations.json" "$TAPE/artifact-observations.bin"
cp "$REPO/tests/fake_taisan.py" "$WORK/taisan"
chmod +x "$WORK/taisan"
: > "$WORK/taisan.toml"
# The declared producer store: the fake ignores `--db` (it replays the
# tape), but rui requires a real regular file at registration and again
# before every spawn.
: > "$WORK/workloop.db"

# A rui binary that always fails — drives the `error` outcome records.
printf '#!/bin/sh\nexit 3\n' > "$WORK/broken-rui"
chmod +x "$WORK/broken-rui"

export RUI_FAKE_TAISAN_TAPE="$TAPE"

"$RUI_BIN" init --home "$HOME_DIR" >/dev/null
"$RUI_BIN" source add taisan --id "$SOURCE_ID" --bin "$WORK/taisan" \
    --config "$WORK/taisan.toml" --db "$WORK/workloop.db" --home "$HOME_DIR" >/dev/null

# Extend the tape with a delta page continuing the committed checkpoint,
# so the next wrapper run's `rui sync` succeeds (`unchanged`) instead of
# hitting a missing tape doc. `extend_tape link` instead ships new
# content: a second `repair_addresses_finding` edge (repair-c →
# finding-a) so the following `history` answer has two bundles and
# `--limit 1` truncates it — the `incomplete` demonstration.
DELTA_SEQ=0
extend_tape() {
    checkpoint=$("$RUI_BIN" status --source "$SOURCE_ID" --home "$HOME_DIR" \
        | python3 -c 'import json,sys; b=json.load(sys.stdin)["bundles"][0]; print(b["checkpoint"] or "")')
    [ -n "$checkpoint" ] || return 0
    DELTA_SEQ=$((DELTA_SEQ + 1))
    CHECKPOINT="$checkpoint" SEQ=$DELTA_SEQ EXTRA="${1:-}" python3 - "$TAPE" <<'PY'
import hashlib, json, os, sys
tape = sys.argv[1]
seq = int(os.environ["SEQ"])
with_link = os.environ.get("EXTRA") == "link"
links = []
artifacts = []
if with_link:
    # The link cites its own observation row at /binding-shadow-c-a/r1 —
    # the corpus convention (each link's source_refs resolve to a row in
    # a declared artifact). The shared `observations` fixture has no such
    # row and its digest is pinned corpus-wide, so the demo ships a small
    # artifact of its own in this delta page and serves it from the tape.
    artifact_id = "shadow-observations"
    payload = (
        json.dumps(
            {
                "binding-shadow-c-a": {
                    "r1": "Synthetic retained observation for binding-shadow-c-a r1."
                }
            },
            separators=(",", ":"),
        )
        + "\n"
    ).encode()
    payload_sha = hashlib.sha256(payload).hexdigest()
    descriptor = {
        "artifact_id": artifact_id,
        "availability": "available",
        "byte_length": len(payload),
        "identity": {
            "installation_id": "install-fixture",
            "revision": "r1",
            "revision_seq": 1,
            "source_id": "shadow-observation-bundle",
            "store_epoch": "epoch-fixture",
        },
        "media_type": "application/json",
        "sha256": payload_sha,
    }
    with open(f"{tape}/artifact-{artifact_id}.bin", "wb") as fh:
        fh.write(payload)
    with open(f"{tape}/artifact-{artifact_id}.json", "w") as fh:
        json.dump(
            {
                "envelope": {
                    "command": {
                        "actor": "rui-fixture",
                        "id": None,
                        "idempotency_key": None,
                        "kind": "evidence_artifact",
                    },
                    "evidence_refs": [],
                    "execution_id": None,
                    "reason": None,
                    "result": {
                        "bytes_written": len(payload),
                        "descriptor": descriptor,
                        "protocol_version": "rui-evidence/1",
                    },
                    "schema_version": "1",
                    "status": "accepted",
                    "work_id": None,
                },
                "request": {
                    "artifact_id": artifact_id,
                    "protocol_version": "rui-evidence/1",
                    "sha256": payload_sha,
                },
            },
            fh,
        )
    artifacts = [descriptor]
    body = {
        "record_kind": "link",
        "source_id": "binding-shadow-c-a",
        "revision": "r1",
        "revision_seq": 1,
        "work_id": "work-ledger-check",
        "assertion": {"kind": "observed"},
        "source_refs": [
            {
                "artifact_id": artifact_id,
                "sha256": payload_sha,
                "locator": {"kind": "json_pointer", "pointer": "/binding-shadow-c-a/r1"},
            }
        ],
        "operation": "link",
        "relation": "repair_addresses_finding",
        "from": {"source_id": "repair-c", "revision": "r1"},
        "to": {"source_id": "finding-a", "revision": "r1"},
    }
    body_json = json.dumps(body, separators=(",", ":")) + "\n"
    links = [
        {
            "body_json": body_json,
            "body_sha256": hashlib.sha256(body_json.encode()).hexdigest(),
            "change_seq": 41,
            "revision": "r1",
            "revision_seq": 1,
            "source_id": "binding-shadow-c-a",
        }
    ]
snapshot_seq = 41 if with_link else 40
doc = {
    "request": {
        "after": os.environ["CHECKPOINT"],
        "cursor": None,
        "limit": 100,
        "protocol_version": "rui-evidence/1",
    },
    "envelope": {
        "as_of": snapshot_seq,
        "command": {
            "actor": "rui-fixture",
            "id": None,
            "idempotency_key": None,
            "kind": "evidence_export",
        },
        "evidence_refs": [],
        "execution_id": None,
        "reason": None,
        "schema_version": "1",
        "sources": [
            {
                "availability": "known",
                "observed_unix_seconds": 1700000600 + seq,
                "source": "taisan-fixture-source",
            }
        ],
        "status": "accepted",
        "work_id": None,
        "result": {
            "after_seq": 40,
            "artifacts": artifacts,
            "checkpoint": f"checkpoint-shadow-delta-{seq}",
            "entities": [],
            "gaps": [],
            "installation_id": "install-fixture",
            "links": links,
            "next_cursor": None,
            "protocol_version": "rui-evidence/1",
            "retained_from_seq": 3,
            "snapshot_id": "snapshot-populated",
            "snapshot_seq": snapshot_seq,
            "store_epoch": "epoch-fixture",
        },
    },
}
with open(f"{tape}/export-shadow-delta-{seq:02d}.json", "w") as fh:
    json.dump(doc, fh)
PY
}

: > "$OUT"
SHADOW="$REPO/examples/shadow-retrieval/shadow_retrieval.py"

# 1. `answered` retrievals: history + recall both return grounded bundles.
python3 "$SHADOW" retrieve --home "$HOME_DIR" --source "$SOURCE_ID" \
    --rui-bin "$RUI_BIN" --log "$OUT" \
    --finding rule-ledger-dup --category ledger \
    --finding-id converge-finding-001

# 2. `empty`: a finding key the index has never recorded.
extend_tape
python3 "$SHADOW" retrieve --home "$HOME_DIR" --source "$SOURCE_ID" \
    --rui-bin "$RUI_BIN" --log "$OUT" \
    --finding rule-never-seen \
    --finding-id converge-finding-002

# 3. `incomplete`: a delta binds a second attempt to the finding, then
# --limit 1 truncates the two-bundle answer.
extend_tape link
python3 "$SHADOW" retrieve --home "$HOME_DIR" --source "$SOURCE_ID" \
    --rui-bin "$RUI_BIN" --log "$OUT" \
    --finding rule-ledger-dup --limit 1 \
    --finding-id converge-finding-003

# 4. `stale`: the producer now fails (nonzero exit with garbage output);
# sync errors out but retrieval still answers from the committed index.
RUI_FAKE_TAISAN_MODE=garbage-nonzero \
python3 "$SHADOW" retrieve --home "$HOME_DIR" --source "$SOURCE_ID" \
    --rui-bin "$RUI_BIN" --log "$OUT" \
    --finding rule-ledger-dup \
    --finding-id converge-finding-004

# 5. `error`: rui exits 3 on every call — every call classified, exit 0.
python3 "$SHADOW" retrieve --home "$HOME_DIR" --source "$SOURCE_ID" \
    --rui-bin "$WORK/broken-rui" --log "$OUT" \
    --finding rule-ledger-dup --category ledger \
    --finding-id converge-finding-005

# 6. Outcome records: correlate a later recorded verification result to
# the run-1 retrieval and finding, by immutable ids only.
python3 - "$OUT" "$SHADOW" <<'PY'
import json, subprocess, sys
log_path, shadow = sys.argv[1], sys.argv[2]
records = [json.loads(line) for line in open(log_path)]
answered = next(
    r for r in records
    if r["record_kind"] == "retrieval" and r["outcome"] == "answered"
)
subject = next(
    e for e in answered["retrieval"]["evidence_ids"] if "verification" in e["roles"]
)
subprocess.run(
    [
        sys.executable,
        shadow,
        "outcome",
        "--log", log_path,
        "--finding-id", answered["caller"]["finding_id"],
        "--retrieval-id", answered["retrieval_id"],
        "--subject-kind", "verification",
        "--subject-id", subject["source_id"],
        "--subject-revision", subject["revision"],
        "--subject-node-id", subject["node_id"],
        "--result", "passed",
        "--note", "synthetic: verification outcome recorded after shadow retrieval",
    ],
    check=True,
)
PY

echo "wrote $OUT"
echo "synthetic workdir (throwaway): $WORK"
