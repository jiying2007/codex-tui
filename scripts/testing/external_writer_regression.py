#!/usr/bin/env python3
"""Actual-binary Linux external writer discovery and read-only native history."""
import argparse
import fcntl
import hashlib
import json
from pathlib import Path
import re
import signal
import tempfile

from app_server_transport_regression import require
from runtime_fault_regression import Session, environment

THREAD = "01a231af-85e0-7d43-a76b-3d7780029a62"
TITLE = "EXTERNAL_ACTIVE_SESSION"

MOCK = r'''#!/usr/bin/python3
import json, os, sys
from pathlib import Path
home = Path(os.environ["HOME"])
mode = os.environ["MOCK_MODE"]
thread = "01a231af-85e0-7d43-a76b-3d7780029a62"
target = {"id": thread, "name": "EXTERNAL_ACTIVE_SESSION", "cwd": str(home),
          "updatedAt": 100, "source": "cli", "status": {"type": "notLoaded"}}
rows = {str(i): {"id": str(i), "name": "HISTORICAL_%02d" % i, "cwd": str(home),
                 "updatedAt": 1000-i, "source": "cli", "status": {"type": "notLoaded"}}
        for i in range(25)}
rows[thread] = target
log = open(os.environ["MOCK_LOG"], "a", buffering=1)
def emit(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method, params = request.get("method"), request.get("params", {})
    ident = params.get("threadId")
    log.write(json.dumps({"method": method, "params": params}) + "\n")
    if method == "initialize":
        result = {"serverInfo": {"name": "external-writer-fixture", "version": "0.0.0"},
                  "codexHome": str(home / "codex")}
    elif method == "thread/list":
        result = {"data": [row for key, row in rows.items()
                           if mode not in ("kernel-missing", "deferred") or key != thread], "nextCursor": None}
    elif method == "thread/loaded/list":
        result = {"data": [], "nextCursor": None}
    elif method == "thread/goal/get":
        result = {"goal": None}
    elif method == "thread/resume":
        emit({"id": request["id"], "error": {"code": -32600,
              "message": "thread %s already has an active writer" % ident}})
        continue
    elif method == "thread/unsubscribe":
        result = {"status": "notSubscribed"}
    elif method == "thread/read":
        if mode == "deferred" and ident == thread and not (home / "persisted").exists():
            emit({"id": request["id"], "error": {"code": -32600, "message": "thread not yet persisted"}})
            continue
        result = {"thread": rows[ident]}
    elif method == "thread/turns/list":
        result = {"data": [{"id": "external-turn", "status": "inProgress" if mode == "leave" else "completed"}], "nextCursor": None}
    elif method == "thread/items/list":
        body = "UPDATED_EXTERNAL_HISTORY" if (home / "update").exists() else "EXTERNAL_HISTORY"
        result = {"data": [{"turnId": "external-turn",
                             "item": {"id": "external-item", "type": "agentMessage", "text": body}}],
                  "nextCursor": None}
    else:
        emit({"id": request["id"], "error": {"code": -32601, "message": "unsupported fixture"}})
        continue
    emit({"id": request["id"], "result": result})
'''


def records(path):
    if not path.exists():
        return []
    data = path.read_text(encoding="utf-8")
    return [json.loads(line) for line in data[:data.rfind("\n") + 1].splitlines()]


def validate_wire(trace, mode):
    writes = {"turn/start", "turn/steer", "turn/interrupt"}
    require(not any(row["method"] in writes for row in trace), "read-only view issued native mutation")
    resumes = [row for row in trace if row["method"] == "thread/resume"]
    require(len(resumes) == int(mode == "conflict"), "writer acquisition count incorrect")
    require(all(row["params"].get("threadId") == THREAD for row in resumes), "wrong resume identity")
    reads = [row for row in trace if row["method"] == "thread/read"
             and row["params"].get("threadId") == THREAD]
    require(len(reads) >= 2, "initial and refreshed history not observed")


def case(binary, output, mode):
    with tempfile.TemporaryDirectory(prefix="codex-tui-external-writer-") as temp:
        home = Path(temp)
        lock_dir = home / "codex" / "thread-writer-locks"
        lock_dir.mkdir(parents=True)
        lock = None
        if mode != "conflict":
            lock = (lock_dir / (THREAD + ".lock")).open("w")
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # A stale lock filename must not be mistaken for held ownership.
        (lock_dir / "01a231af-85e0-7d43-a76b-3d7780029a63.lock").touch()
        log = home / "server.jsonl"
        env = environment(home, log, mode)
        shim = home / "bin" / "codex"
        shim.write_text(MOCK, encoding="utf-8")
        config = home / "config" / "codex-tui"
        config.mkdir(parents=True)
        (config / "config.toml").write_text(
            '[ui]\nlanguage="en"\n[app_server]\nactive="fixture"\n'
            '[app_server.targets.fixture]\ntransport="stdio"\ncodex_bin=' + json.dumps(str(shim)) + '\n',
            encoding="utf-8",
        )
        app = Session(binary, output / "terminal", home, env)
        try:
            app.wait(lambda: "total" in app.screen() and "HISTORICAL_" in app.screen(),
                     "native registry missing")
            if mode == "deferred":
                app.wait(lambda: "WRITERS PARTIAL" in app.screen() and any(
                    row["method"] == "thread/read" and row["params"].get("threadId") == THREAD
                    for row in records(log)), "unresolved writer coverage not visible")
                require(not any("OWNED" in line and TITLE in line for line in app.screen().splitlines()),
                        "unresolved native metadata was fabricated")
                (output / "partial.screen.txt").write_text(app.screen(), encoding="utf-8")
                (home / "persisted").touch()
            if mode != "conflict":
                app.wait(lambda: any("OWNED" in line and TITLE in line for line in app.screen().splitlines()),
                         "held writer outside recent window missing")
                (output / "registry.screen.txt").write_text(app.screen(), encoding="utf-8")
            # Select the exact title without relying on registry selection order.
            app.send(b"/")
            app.send(TITLE.encode("ascii") + b"\r")
            app.wait(lambda: TITLE in app.screen(), "exact session search missing")
            app.send(b"\r")
            app.wait(lambda: "EXTERNAL_HISTORY" in app.screen()
                     and "Read-only" in app.screen(), "external writer history unavailable")
            (output / "read-only.screen.txt").write_text(app.screen(), encoding="utf-8")
            app.send(b"a")
            require("Read-only" in app.screen(), "external writer opened writable composer")
            (home / "update").touch()
            app.wait(lambda: "UPDATED_EXTERNAL_HISTORY" in app.screen(), "read-only snapshot did not refresh")
            if mode == "deferred":
                require("WRITERS PARTIAL" not in app.screen(), "recovered coverage still marked partial")
            if mode == "leave":
                app.send(b"\x1b")
                app.wait(lambda: "Mission Control" in app.screen() and "Read-only" not in app.screen(),
                         "read-only view could not be left")
                app.drain(3.5)
                def reads():
                    return sum(row["method"] == "thread/read" and row["params"].get("threadId") == THREAD
                               for row in records(log))
                before = reads()
                app.drain(4)
                require(reads() == before, "external in-progress history retained a background watch")
                (output / "left.screen.txt").write_text(app.screen(), encoding="utf-8")
            result = app.finish(signal.SIGTERM)
            trace = records(log)
            validate_wire(trace, mode)
            return {"mode": mode, "passed": True, "terminal": result,
                    "nativeResumeCount": int(mode == "conflict"), "nativeTurnMutations": 0}
        finally:
            app.close()
            if lock is not None:
                lock.close()
            (output / "server.json").write_text(json.dumps(records(log), indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--source-sha", required=True)
    args = parser.parse_args()
    require(re.fullmatch(r"[0-9a-f]{40}", args.source_sha), "invalid source SHA")
    binary = args.binary.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    receipt = {"schema": "codex-tui/external-writer-regression/v1", "status": "failed",
               "sourceSha": args.source_sha, "binarySha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
               "fixtureOnly": True, "realCodexQualification": False, "checks": []}
    try:
        for mode in ("kernel", "kernel-missing", "conflict", "deferred", "leave"):
            output = args.output / mode
            output.mkdir()
            receipt["checks"].append(case(binary, output, mode))
        receipt["status"] = "passed"
    finally:
        (args.output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
