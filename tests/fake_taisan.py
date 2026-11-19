#!/usr/bin/env python3
"""Test double for the proposed taisan evidence CLI.

Replays a tape directory (env RUI_FAKE_TAISAN_TAPE):

- export-<NN>.json        docs of {"request": {...}, "envelope": {...}}
                          served when argv maps to the recorded request
- artifact-<id>.json      {"request": {...}, "envelope": {...}} docs
- artifact-<id>.bin       payload bytes written to --output

Requests map to argv per the proposal: `evidence export` carries
--after/--cursor/--limit; `evidence artifact` carries --id/--sha256/--output.
"""

import json
import os
import sys
from pathlib import Path


def flag(args, name):
    if name not in args:
        return None
    i = args.index(name)
    v = args[i + 1] if i + 1 < len(args) else None
    return v if v is not None and not v.startswith("-") else None


def main():
    tape = Path(os.environ["RUI_FAKE_TAISAN_TAPE"])
    args = sys.argv[1:]
    while args and args[0] == "--config":
        args = args[2:]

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
                print(json.dumps(doc["envelope"]))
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
        Path(out).write_bytes(
            (tape / f"artifact-{artifact_id}.bin").read_bytes()
        )
        print(json.dumps(doc["envelope"]))
        return 0

    print(f"unexpected argv: {args}", file=sys.stderr)
    return 9


if __name__ == "__main__":
    sys.exit(main())
