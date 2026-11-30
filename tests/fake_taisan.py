#!/usr/bin/env python3
"""Test double for the proposed taisan evidence CLI.

Replays a tape directory (env RUI_FAKE_TAISAN_TAPE):

- export-<NN>.json        docs of {"request": {...}, "envelope": {...}}
                          served when argv maps to the recorded request
- artifact-<id>.json      {"request": {...}, "envelope": {...}} docs
- artifact-<id>.bin       payload bytes written to --output

Requests map to argv per the proposal: `evidence export` carries
--after/--cursor/--limit; `evidence artifact` carries --id/--sha256/--output.

Test hooks:

- RUI_FAKE_TAISAN_ARGV    append the verbatim argv (JSON list) per call
- RUI_FAKE_TAISAN_MODE    short-circuit the tape:
    replay          default tape behaviour
    garbage         print non-JSON to stdout, exit 0
    garbage-nonzero print non-JSON to stdout, exit 7
    nonzero-empty   exit 7 with no stdout
    hang            sleep past any reasonable deadline
    huge            print more than any small byte bound
- RUI_FAKE_TAISAN_ERROR   in mode "error", path to a bare error-envelope
                          doc printed verbatim, exit 0
- RUI_FAKE_TAISAN_VERSION in mode "version", rewrite the served
                          envelope's result.protocol_version to this value
- RUI_FAKE_TAISAN_NO_BIN  in artifact replay, emit the accepted envelope
                          but skip writing the --output payload
- RUI_FAKE_TAISAN_TRUNC   in artifact replay, truncate the --output
                          payload to N bytes
- RUI_FAKE_TAISAN_PAD     in artifact replay, append N 'z' bytes to the
                          --output payload
- RUI_FAKE_TAISAN_EXIT    override the exit code (error, huge, exact modes)
- RUI_FAKE_TAISAN_BYTES   mode "exact": print exactly this many 'x'
                          bytes (read_capped boundary pins)
- RUI_FAKE_TAISAN_STDERR  mode "giant-stderr": dump N bytes (default
                          8192) + END-MARKER to stderr, garbage to
                          stdout, exit 7
"""

import json
import os
import sys
import time
from pathlib import Path


def flag(args, name):
    # A value starting with '-' is treated as absent: it is the next
    # flag, not a value. Tokens legitimately starting with '-' would
    # need a different sentinel — none exist in the fixture corpus.
    if name not in args:
        return None
    i = args.index(name)
    v = args[i + 1] if i + 1 < len(args) else None
    return v if v is not None and not v.startswith("-") else None


def main():
    args = sys.argv[1:]
    log = os.environ.get("RUI_FAKE_TAISAN_ARGV")
    if log:
        with open(log, "a") as f:
            f.write(json.dumps(args) + "\n")

    rc_override = os.environ.get("RUI_FAKE_TAISAN_EXIT")
    if rc_override is not None:
        rc_override = int(rc_override)

    mode = os.environ.get("RUI_FAKE_TAISAN_MODE", "replay")
    if mode == "garbage":
        print("this is not an envelope")
        return 0
    if mode == "garbage-nonzero":
        print("this is not an envelope")
        return 7
    if mode == "nonzero-empty":
        return 7
    if mode == "hang":
        time.sleep(120)
        return 0
    if mode == "huge":
        sys.stdout.write("x" * (1024 * 1024) + "\n")
        return rc_override or 0
    if mode == "exact":
        sys.stdout.write("x" * int(os.environ["RUI_FAKE_TAISAN_BYTES"]))
        return rc_override or 0
    if mode == "giant-stderr":
        sys.stderr.write(
            "y" * int(os.environ.get("RUI_FAKE_TAISAN_STDERR", "8192"))
            + "END-MARKER"
        )
        print("this is not an envelope")
        return 7
    if mode == "error":
        sys.stdout.write(Path(os.environ["RUI_FAKE_TAISAN_ERROR"]).read_text())
        return rc_override or 0

    if mode != "replay":
        raise SystemExit(f"unknown RUI_FAKE_TAISAN_MODE {mode!r}")

    tape = Path(os.environ["RUI_FAKE_TAISAN_TAPE"])
    while args and args[0] in ("--config", "--db"):
        args = args[2:]

    version = os.environ.get("RUI_FAKE_TAISAN_VERSION")

    if args[:2] == ["evidence", "export"]:
        after = flag(args, "--after")
        cursor = flag(args, "--cursor")
        limit = int(flag(args, "--limit") or 0)
        for doc_path in sorted(tape.glob("export-*.json")):
            doc = json.loads(doc_path.read_text())
            req = doc.get("request") or {}
            if (
                req.get("after") == after
                and req.get("cursor") == cursor
                and req.get("limit") == limit
            ):
                envelope = doc["envelope"]
                if version and envelope.get("result"):
                    envelope["result"]["protocol_version"] = version
                print(json.dumps(envelope))
                return 0
        print(
            f"no export doc for after={after} cursor={cursor} limit={limit}",
            file=sys.stderr,
        )
        return 9

    if args[:2] == ["evidence", "artifact"]:
        artifact_id = flag(args, "--id")
        sha = flag(args, "--sha256")
        out = flag(args, "--output")
        doc = json.loads((tape / f"artifact-{artifact_id}.json").read_text())
        req = doc.get("request") or {}
        if req.get("artifact_id") != artifact_id or req.get("sha256") != sha:
            print(
                f"artifact request mismatch for {artifact_id}", file=sys.stderr
            )
            return 9
        if not os.environ.get("RUI_FAKE_TAISAN_NO_BIN"):
            payload = (tape / f"artifact-{artifact_id}.bin").read_bytes()
            trunc = os.environ.get("RUI_FAKE_TAISAN_TRUNC")
            pad = os.environ.get("RUI_FAKE_TAISAN_PAD")
            if trunc is not None:
                payload = payload[: int(trunc)]
            if pad is not None:
                payload = payload + b"z" * int(pad)
            Path(out).write_bytes(payload)
        print(json.dumps(doc["envelope"]))
        return 0

    print(f"unexpected argv: {args}", file=sys.stderr)
    return 9


if __name__ == "__main__":
    sys.exit(main())
