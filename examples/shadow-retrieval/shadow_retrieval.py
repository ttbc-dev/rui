#!/usr/bin/env python3
"""Shadow retrieval logger for rui — emits `rui-shadow/1` JSONL records.

Read-only toward the producer and the caller's decision path: the
wrapper writes nothing but its own log — the `rui sync` it performs is
rui's normal refresh of its own committed index, not a write to the
source. It is fail-open: every `rui` invocation is bounded by a timeout,
every failure is classified into a log record, and this wrapper always
exits 0 so shadow collection can never fail a caller (e.g. a Converge
run). The full schema, outcome classes, and immutable-ID rules are
documented in `docs/shadow-retrieval-logging.md`.

Subcommands:
  retrieve  run `rui sync` (best-effort), then `rui history` and an
            optional `rui recall`; emit one retrieval record per query.
  outcome   append a repair/verification outcome record linked to a
            prior retrieval by `retrieval_id`/`finding_id`.
"""

import argparse
import json
import subprocess
import sys
import time
import uuid
from datetime import datetime, timezone

SCHEMA_VERSION = "rui-shadow/1"

OUTCOME_ANSWERED = "answered"
OUTCOME_EMPTY = "empty"
OUTCOME_INCOMPLETE = "incomplete"
OUTCOME_STALE = "stale"
OUTCOME_ERROR = "error"


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace(
        "+00:00", "Z"
    )


def new_id() -> str:
    # Immutable per docs: assigned once at record creation, never updated
    # or reused. UUIDv4 needs no coordination between writers.
    return uuid.uuid4().hex


def run_rui(rui_bin: str, args: list, timeout: float) -> dict:
    """Run one rui command under a deadline; never raises."""
    started = time.monotonic()
    try:
        proc = subprocess.run(
            [rui_bin, *args],
            capture_output=True,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return {
            "exit_code": None,
            "stdout": b"",
            "stderr": b"",
            "duration_ms": int((time.monotonic() - started) * 1000),
            "error": {"kind": "timeout", "exit_code": None},
        }
    except OSError:
        return {
            "exit_code": None,
            "stdout": b"",
            "stderr": b"",
            "duration_ms": int((time.monotonic() - started) * 1000),
            "error": {"kind": "spawn_failed", "exit_code": None},
        }
    result = {
        "exit_code": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "duration_ms": int((time.monotonic() - started) * 1000),
        "error": None,
    }
    if proc.returncode != 0:
        result["error"] = {"kind": "nonzero_exit", "exit_code": proc.returncode}
    return result


def parse_envelope(raw: bytes):
    """Decode the rui-output/1 envelope, or None when output is not the contract."""
    try:
        doc = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(doc, dict) or doc.get("schema_version") != "rui-output/1":
        return None
    answer = doc.get("answer")
    if not isinstance(answer, dict) or answer.get("status") not in (
        "answered", "incomplete", "abstained", "unanswerable"
    ):
        return None
    if not isinstance(doc.get("bundles"), list) or not isinstance(
        doc.get("coverage"), dict
    ):
        return None
    return doc


def rui_version(rui_bin: str, timeout: float) -> str:
    result = run_rui(rui_bin, ["--version"], timeout)
    if result["exit_code"] != 0:
        return None
    text = result["stdout"].decode("utf-8", "replace").strip()
    # `rui --version` prints "rui <version>".
    return text.split(" ", 1)[1] if " " in text else text or None


def sync_block(rui_bin: str, home: str, source: str, timeout: float) -> dict:
    result = run_rui(
        rui_bin,
        ["sync", "--source", source, "--home", home],
        timeout,
    )
    block = {
        "attempted": True,
        "outcome": None,
        "duration_ms": result["duration_ms"],
        "checkpoint": None,
        "unchanged": None,
        "pages": None,
        "records": None,
        "coverage_count": None,
        "error": result["error"],
    }
    if result["error"] is not None:
        block["outcome"] = "error"
        return block
    envelope = parse_envelope(result["stdout"])
    if envelope is None:
        block["outcome"] = "error"
        block["error"] = {"kind": "unparseable_output", "exit_code": 0}
        return block
    bundles = envelope.get("bundles")
    report = bundles[0] if bundles and isinstance(bundles[0], dict) else None
    if report is None:
        block["outcome"] = "error"
        block["error"] = {"kind": "unparseable_output", "exit_code": 0}
        return block
    block["checkpoint"] = report.get("checkpoint")
    block["unchanged"] = report.get("unchanged")
    block["pages"] = report.get("pages")
    block["records"] = report.get("records")
    coverage = report.get("coverage")
    block["coverage_count"] = len(coverage) if isinstance(coverage, list) else None
    block["outcome"] = "unchanged" if report.get("unchanged") else "committed"
    return block


def index_block(
    rui_bin: str, home: str, source: str, timeout: float, sync: dict
) -> dict:
    """The committed-index state via `rui status` (read-only, best-effort)."""
    block = {
        "checkpoint": None,
        "snapshot_seq": None,
        "installation_id": None,
        "store_epoch": None,
        "committed_at": None,
        "coverage_count": None,
        "refreshed": sync.get("outcome") in ("committed", "unchanged"),
        "status_error": None,
    }
    result = run_rui(
        rui_bin,
        ["status", "--source", source, "--home", home],
        timeout,
    )
    envelope = parse_envelope(result["stdout"]) if result["exit_code"] == 0 else None
    if envelope is None:
        block["status_error"] = result["error"] or {
            "kind": "unparseable_output",
            "exit_code": result["exit_code"],
        }
        return block
    bundles = envelope.get("bundles")
    status = bundles[0] if bundles and isinstance(bundles[0], dict) else None
    if status is None:
        block["status_error"] = {"kind": "unparseable_output", "exit_code": 0}
        return block
    block["checkpoint"] = status.get("checkpoint")
    block["snapshot_seq"] = status.get("snapshot_seq")
    block["installation_id"] = status.get("installation_id")
    block["store_epoch"] = status.get("store_epoch")
    block["committed_at"] = status.get("committed_at")
    rows = envelope.get("coverage").get("rows")
    block["coverage_count"] = len(rows) if isinstance(rows, list) else None
    if block["checkpoint"] is None:
        # `status` failed or home never synced; the retrieval envelope's
        # own `last_sync` fills this in per record.
        block["checkpoint"] = envelope.get("last_sync")
    return block


def evidence_ids(bundles: list) -> list:
    """Every (source_id, revision) identity reachable from answer bundles.

    `node_id` is rui's deterministic content-derived id for the node/edge
    revision — the immutable evidence id defined in
    docs/shadow-retrieval-logging.md.

    Unbound-verification links arrive as `RevisionRef`s — the protocol's
    `{source_id, revision}` pair carries no node id. When the referenced
    revision is present in the same answer as a node, the endpoint's
    evidence identity is that node, so the role merges into it instead of
    a separate `node_id: None` row. An endpoint whose node is absent from
    the answer keeps `node_id: None`, as does the unbound link row itself
    (a ledger row, not a graph node).
    """
    seen = {}

    def add(source_id, revision, node_id, role):
        # Malformed bundle fields must not crash the record build: a
        # non-str source_id or revision cannot form an identity, and a
        # non-str node_id degrades to "no node id" so dedup and the
        # source_id sort never see mixed types.
        if not isinstance(source_id, str) or not source_id:
            return
        if revision is not None and not isinstance(revision, str):
            return
        if node_id is not None and not isinstance(node_id, str):
            node_id = None
        key = (source_id, revision, node_id)
        entry = seen.setdefault(
            key,
            {
                "source_id": source_id,
                "revision": revision,
                "node_id": node_id,
                "roles": [],
            },
        )
        if role not in entry["roles"]:
            entry["roles"].append(role)

    def add_node(obj, role):
        provenance = obj.get("provenance")
        identity = (
            provenance.get("identity") if isinstance(provenance, dict) else None
        )
        if not isinstance(identity, dict):
            identity = {}
        add(identity.get("source_id"), identity.get("revision"), obj.get("id"), role)

    for bundle in bundles:
        if not isinstance(bundle, dict):
            continue
        for key, role in (("attempt", "attempt"), ("finding", "finding")):
            node = bundle.get(key)
            if isinstance(node, dict):
                add_node(node, role)
        for edge_key in ("binding_edge", "match_edge"):
            edge = bundle.get(edge_key)
            if isinstance(edge, dict):
                add_node(edge, "edge")
        for ver in bundle.get("verifications") or []:
            if not isinstance(ver, dict):
                continue
            verification = ver.get("verification")
            if isinstance(verification, dict):
                add_node(verification, "verification")
            edge = ver.get("edge")
            if isinstance(edge, dict):
                add_node(edge, "edge")
            link = ver.get("link")
            if isinstance(link, dict):
                add(
                    link.get("source_id"),
                    link.get("revision"),
                    None,
                    "link",
                )
                for endpoint, role in (("from", "link_from"), ("to", "link_to")):
                    ref = link.get(endpoint)
                    if isinstance(ref, dict):
                        add(ref.get("source_id"), ref.get("revision"), None, role)
    node_ids = {}
    for source_id, revision, node_id in seen:
        if node_id is not None:
            node_ids.setdefault((source_id, revision), set()).add(node_id)
    resolved = {}
    for (source_id, revision, node_id), entry in seen.items():
        if node_id is None:
            candidates = node_ids.get((source_id, revision))
            if candidates is not None and len(candidates) == 1:
                node_id = next(iter(candidates))
        key = (source_id, revision, node_id)
        target = resolved.setdefault(
            key,
            {
                "source_id": source_id,
                "revision": revision,
                "node_id": node_id,
                "roles": [],
            },
        )
        for role in entry["roles"]:
            if role not in target["roles"]:
                target["roles"].append(role)
    out = list(resolved.values())
    out.sort(key=lambda e: (e["source_id"], e["revision"] or ""))
    return out


def classify_retrieval(result: dict, envelope, sync: dict, index: dict, max_age) -> tuple:
    """One outcome class per retrieval — precedence per the schema doc:

    error > stale > (status map: incomplete | empty | answered).
    Returns (outcome, answer_status_or_None, stale_reason_or_None).
    """
    if result["error"] is not None:
        return OUTCOME_ERROR, None, None
    if envelope is None:
        return OUTCOME_ERROR, None, None
    # parse_envelope guarantees an in-enum answer.status.
    status = envelope["answer"]["status"]
    committed_checkpoint = envelope.get("last_sync") or index.get("checkpoint")
    if sync.get("attempted") and not index.get("refreshed") and committed_checkpoint:
        return OUTCOME_STALE, status, "sync_failed"
    committed_at = index.get("committed_at")
    if (
        max_age is not None
        and isinstance(committed_at, (int, float))
        and time.time() - committed_at > max_age
    ):
        return OUTCOME_STALE, status, "index_age"
    if status == "incomplete" or envelope.get("truncated"):
        return OUTCOME_INCOMPLETE, status, None
    if status in ("unanswerable", "abstained"):
        return OUTCOME_EMPTY, status, None
    return OUTCOME_ANSWERED, status, None


def retrieval_record(
    run_id, rui_bin, home, source, finding_id, query_args, query_desc, sync, index,
    timeout, max_age,
) -> dict:
    result = run_rui(rui_bin, query_args, timeout)
    envelope = parse_envelope(result["stdout"]) if result["exit_code"] == 0 else None
    outcome, answer_status, stale_reason = classify_retrieval(
        result, envelope, sync, index, max_age
    )
    env_error = result["error"]
    if env_error is None and envelope is None:
        env_error = {"kind": "unparseable_output", "exit_code": result["exit_code"]}
    bundles = (envelope or {}).get("bundles") or []
    coverage = ((envelope or {}).get("coverage") or {}).get("rows")
    record = {
        "schema_version": SCHEMA_VERSION,
        "record_kind": "retrieval",
        "retrieval_id": new_id(),
        "run_id": run_id,
        "recorded_at": utc_now(),
        "caller": {"finding_id": finding_id},
        "source": {"id": source},
        "sync": sync,
        "index": {
            "checkpoint": (envelope or {}).get("last_sync") or index.get("checkpoint"),
            "snapshot_seq": index.get("snapshot_seq"),
            "installation_id": index.get("installation_id"),
            "store_epoch": index.get("store_epoch"),
            "committed_at": index.get("committed_at"),
            "coverage_count": (
                len(coverage)
                if isinstance(coverage, list)
                else index.get("coverage_count")
            ),
            "refreshed": index.get("refreshed"),
            "status_error": index.get("status_error"),
        },
        "query": query_desc,
        "outcome": outcome,
        "retrieval": {
            "exit_code": result["exit_code"],
            "duration_ms": result["duration_ms"],
            "answer_status": answer_status,
            "bundle_count": len(bundles),
            "evidence_ids": evidence_ids(bundles),
            "missing_conditions": (envelope or {}).get("missing_conditions") or [],
            "warnings": (envelope or {}).get("warnings") or [],
            "truncated": bool((envelope or {}).get("truncated")),
            "dropped_bundles": (envelope or {}).get("dropped_bundles") or 0,
            "rows_inspected": (envelope or {}).get("rows_inspected") or 0,
            "error": env_error,
            "stale_reason": stale_reason,
        },
    }
    return record


def cmd_retrieve(args) -> int:
    run_id = new_id()
    if args.no_sync:
        sync = {
            "attempted": False,
            "outcome": "skipped",
            "duration_ms": 0,
            "checkpoint": None,
            "unchanged": None,
            "pages": None,
            "records": None,
            "coverage_count": None,
            "error": None,
        }
    else:
        sync = sync_block(args.rui_bin, args.home, args.source, args.timeout)
    index = index_block(args.rui_bin, args.home, args.source, args.timeout, sync)
    index["refreshed"] = sync.get("outcome") in ("committed", "unchanged")

    history_args = [
        "history",
        "--source",
        args.source,
        "--finding",
        args.finding,
        "--limit",
        str(args.limit),
        "--home",
        args.home,
    ]
    history_desc = {"command": "history", "finding": args.finding, "limit": args.limit}
    # Emit each record as soon as it is built: an internal error in a
    # later record must not take an already-completed record down with
    # it — each executed query emits exactly one retrieval record.
    history_record = retrieval_record(
        rui_bin=args.rui_bin,
        run_id=run_id,
        home=args.home,
        source=args.source,
        finding_id=args.finding_id,
        query_args=history_args,
        query_desc=history_desc,
        sync=sync,
        index=index,
        timeout=args.timeout,
        max_age=args.max_index_age_sec,
    )
    history_record["rui"] = {"version": rui_version(args.rui_bin, args.timeout)}
    emit(args.log, history_record)

    if args.invariant is not None or args.category is not None:
        recall_args = ["recall", "--source", args.source, "--limit", str(args.limit)]
        recall_desc = {"command": "recall", "limit": args.limit}
        if args.invariant is not None:
            recall_args += ["--invariant", args.invariant]
            recall_desc["invariant"] = args.invariant
        else:
            recall_args += ["--category", args.category]
            recall_desc["category"] = args.category
        recall_args += ["--home", args.home]
        recall_record = retrieval_record(
            rui_bin=args.rui_bin,
            run_id=run_id,
            home=args.home,
            source=args.source,
            finding_id=args.finding_id,
            query_args=recall_args,
            query_desc=recall_desc,
            sync=sync,
            index=index,
            timeout=args.timeout,
            max_age=args.max_index_age_sec,
        )
        recall_record["rui"] = history_record["rui"]
        emit(args.log, recall_record)
    return 0


def cmd_outcome(args) -> int:
    record = {
        "schema_version": SCHEMA_VERSION,
        "record_kind": "outcome",
        "outcome_id": new_id(),
        "run_id": None,
        "recorded_at": utc_now(),
        "caller": {"finding_id": args.finding_id},
        "retrieval_id": args.retrieval_id,
        "subject": {
            "kind": args.subject_kind,
            "source_id": args.subject_id,
            "revision": args.subject_revision,
            "node_id": args.subject_node_id,
        },
        "result": args.result,
        "note": args.note,
    }
    emit(args.log, record)
    return 0


def emit(log_path: str, record: dict) -> None:
    line = json.dumps(record, sort_keys=True, separators=(",", ":"))
    if log_path == "-":
        print(line)
        return
    try:
        with open(log_path, "a", encoding="utf-8") as handle:
            handle.write(line + "\n")
    except OSError as exc:
        # Fail-open even when the sink is gone: the caller's work must not
        # block on shadow logging.
        print(f"shadow-retrieval: cannot append to {log_path}: {exc}", file=sys.stderr)
        print(line)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="shadow_retrieval.py",
        description="Emit rui-shadow/1 JSONL records around rui retrieval. Always exits 0.",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    retrieve = sub.add_parser(
        "retrieve", help="best-effort sync, then history (+ optional recall) for a finding"
    )
    retrieve.add_argument("--home", required=True, help="rui home directory")
    retrieve.add_argument("--source", required=True, help="registered rui source id")
    retrieve.add_argument("--finding", required=True, help="source finding key for `rui history`")
    retrieve.add_argument(
        "--finding-id",
        default=None,
        help="caller's immutable finding id (Converge assigns once; carried verbatim)",
    )
    anchor = retrieve.add_mutually_exclusive_group()
    anchor.add_argument("--invariant", default=None, help="also run `rui recall --invariant ID`")
    anchor.add_argument("--category", default=None, help="also run `rui recall --category CAT`")
    retrieve.add_argument("--limit", type=int, default=5, help="bundle limit 1-20 (default 5)")
    retrieve.add_argument("--rui-bin", default="rui", help="rui executable (default: rui on PATH)")
    retrieve.add_argument("--log", default="-", help="JSONL sink path (default: stdout)")
    retrieve.add_argument("--timeout", type=float, default=30.0, help="per-call deadline, seconds")
    retrieve.add_argument(
        "--max-index-age-sec",
        type=float,
        default=None,
        help="classify answers older than this many seconds as `stale`",
    )
    retrieve.add_argument("--no-sync", action="store_true", help="skip the sync attempt")
    retrieve.set_defaults(func=cmd_retrieve)

    outcome = sub.add_parser(
        "outcome", help="append a repair/verification outcome linked to a retrieval"
    )
    outcome.add_argument("--log", required=True, help="JSONL sink path")
    outcome.add_argument("--finding-id", required=True, help="caller's immutable finding id")
    outcome.add_argument(
        "--retrieval-id",
        default=None,
        help="retrieval_id of the shadow record this outcome relates to, if any",
    )
    outcome.add_argument(
        "--subject-kind",
        default="verification",
        choices=("repair_attempt", "verification", "other"),
        help="kind of the recorded subject",
    )
    outcome.add_argument("--subject-id", required=True, help="subject source_id")
    outcome.add_argument("--subject-revision", default=None, help="subject revision, if known")
    outcome.add_argument("--subject-node-id", default=None, help="subject rui node id, if known")
    outcome.add_argument(
        "--result",
        required=True,
        choices=("passed", "failed", "unknown"),
        help="recorded outcome",
    )
    outcome.add_argument("--note", default=None, help="short operator-reviewed note (optional)")
    outcome.set_defaults(func=cmd_outcome)
    return parser


def main(argv) -> int:
    try:
        args = build_parser().parse_args(argv)
    except SystemExit:
        # argparse already wrote usage diagnostics to stderr; the wrapper
        # still never exits nonzero.
        return 0
    try:
        args.func(args)
    except Exception as exc:  # fail-open: logging must never block the caller
        print(f"shadow-retrieval: internal error: {exc}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
