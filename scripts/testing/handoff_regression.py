#!/usr/bin/env python3
"""Actual TUI keyboard + SQLite + isolated native wire evidence, never real model qualification."""
import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import tempfile

from app_server_transport_regression import require
from runtime_fault_regression import Session, environment

LEDGER_READER = '''
def ledger(home):
    databases = list((home / "data").rglob("state-v2.sqlite3"))
    if not databases:
        return {"items": {}}
    if len(databases) != 1:
        raise RuntimeError("ambiguous fixture database")
    with closing(sqlite3.connect(databases[0].as_uri() + "?mode=ro", uri=True, timeout=3)) as db:
        row = db.execute(
            "SELECT value_json FROM operator_state WHERE key=?",
            ("g23-workrefs-v1",),
        ).fetchone()
    return json.loads(row[0]) if row else {"items": {}}
'''
# Keep the exact read-only observer identical in the harness and native fixture.
exec(LEDGER_READER)

MOCK = r'''#!/usr/bin/python3
from contextlib import closing
import json, os, sqlite3, sys
from pathlib import Path
''' + LEDGER_READER + r'''
home = Path(os.environ["HOME"])
mode = os.environ["MOCK_MODE"]
rows = {
    "source": {"id": "source", "name": "SOURCE_SESSION", "cwd": str(home / "repo-a"),
               "updatedAt": 2000000001, "status": {"type": "idle"}},
    "recipient": {"id": "recipient", "name": "RECIPIENT_SESSION", "cwd": str(home / "repo-b"),
                  "updatedAt": 2000000000, "status": {"type": "idle"}},
}
submitted = False
log = open(os.environ["MOCK_LOG"], "a", buffering=1)

def emit(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)

for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method, params = request.get("method"), request.get("params", {})
    ident = params.get("threadId")
    trace = {"method": method, "params": params}
    if method == "turn/start":
        items = ledger(home)["items"]
        records = [h for item in items.values() for h in item["handoffs"]]
        trace["reservationAtStart"] = len(records) == 1 and records[0]["status"] == "unknown"
    log.write(json.dumps(trace) + "\n")
    if method == "initialize":
        result = {"serverInfo": {"name": "collaboration-fixture", "version": "0.0.0"},
                  "codexHome": str(home / "codex")}
    elif method == "thread/list":
        result = {"data": list(rows.values()), "nextCursor": None}
    elif method == "thread/loaded/list":
        result = {"data": list(rows), "nextCursor": None}
    elif method == "thread/resume":
        result = {"thread": rows[ident]}
    elif method == "thread/unsubscribe":
        result = {"status": "unsubscribed"}
    elif method == "thread/read":
        row = dict(rows[ident])
        if ident == "recipient" and mode == "drift":
            row["cwd"] = str(home / "changed-cwd")
        result = {"thread": row}
    elif method == "thread/turns/list":
        turn = "native-receipt" if ident == "recipient" and submitted else "initial-turn"
        result = {"data": [{"id": turn, "status": "completed"}], "nextCursor": None}
    elif method == "thread/items/list":
        done = ident == "recipient" and submitted
        turn = "native-receipt" if done else "initial-turn"
        item = "result-item" if done else "initial-item"
        text = "FIXTURE_PRIVATE_RESULT" if done else ("SOURCE_READY" if ident == "source" else "RECIPIENT_READY")
        result = {"data": [{"turnId": turn, "item": {"id": item, "type": "agentMessage", "text": text}}],
                  "nextCursor": None}
    elif method == "turn/start":
        if ident != "recipient" or submitted or not trace["reservationAtStart"] or mode != "success":
            emit({"id": request["id"], "error": {"code": -32000, "message": "fixture rejected unsafe delivery"}})
            continue
        submitted = True
        result = {"turn": {"id": "native-receipt"}}
    else:
        emit({"id": request["id"], "error": {"code": -32601, "message": "unsupported fixture"}})
        continue
    emit({"id": request["id"], "result": result})
'''

TASK = "Inspect the shared protocol"


def trace_rows(path):
    if not path.exists():
        return []
    data = path.read_text(encoding="utf-8")
    return [json.loads(line) for line in data[:data.rfind("\n") + 1].splitlines()]


def validate_wire(rows, delivered):
    starts = [row for row in rows if row["method"] == "turn/start"]
    require(not any(row["method"] == "turn/steer" for row in rows), "implicit steer occurred")
    require(len(starts) == int(delivered), "unexpected native turn count")
    reads = [row for row in rows if row["method"] == "thread/read"
             and row["params"].get("threadId") == "recipient"]
    require(reads, "recipient was not freshly checked")
    if delivered:
        start = starts[0]
        require(start["params"]["threadId"] == "recipient", "wrong recipient")
        require(start["reservationAtStart"] is True, "native send preceded SQLite reservation")
        require(start["params"]["input"][0]["text"].endswith("\n" + TASK), "unexpected payload")
        require(rows.index(reads[0]) < rows.index(start), "fresh recipient check must precede native send")


def validate_ledger(data, home, delivered):
    items = data["items"]
    require(len(items) == 1, "expected one local pair")
    key, item = next(iter(items.items()))
    require(item["provider"] == "local-draft" and item["url"] is None,
            "local collaboration created external authority")
    require(len(item["sessions"]) == 2 and len(item["handoffs"]) == 1, "unexpected pair cardinality")
    handoff = item["handoffs"][0]
    source, to = item["sessions"][handoff["fromAlias"]], item["sessions"][handoff["toAlias"]]
    require(source["threadId"] == "source" and to["threadId"] == "recipient", "wrong durable identities")
    require(source["targetIdentity"] == to["targetIdentity"], "cross-target leakage")
    require(source["codexHome"] == to["codexHome"] == str(home / "codex"), "wrong Codex home")
    require(source["repository"] == str(home / "repo-a") and to["repository"] == str(home / "repo-b"),
            "wrong durable CWD")
    require(handoff["summary"] == TASK, "wrong durable message")
    if delivered:
        require(handoff["status"] == "completed" and handoff["receipt"] == "native-turn:native-receipt",
                "missing exact native completion")
        require(handoff["observedAssistantItems"] == ["result-item"], "missing assistant result reference")
    else:
        require(handoff["status"] == "unknown" and handoff["receipt"] is None,
                "identity drift must preserve an uncertain reservation")
    require("FIXTURE_PRIVATE_RESULT" not in json.dumps(data), "assistant body persisted in workref")
    return key


def open_editor(app):
    app.send(b"\x0b")
    app.send(b"collaborate")
    app.wait(lambda: "Collaborate with session" in app.screen(), "collaboration command missing")
    app.send(b"\r")
    app.wait(lambda: "Recipient / action" in app.screen(), "recipient picker missing")
    # Existing test has only one candidate; exercise the actual arrow routing.
    app.send(b"\x1b[B")
    app.send(b"\x1b[A")


def preview(app):
    open_editor(app)
    app.send(TASK.encode("ascii"))
    app.send(b"\r")
    app.wait(lambda: "REVIEW EXACT RECIPIENT" in app.screen() and TASK in app.screen(),
             "complete recipient preview missing")


def native_mutations(path):
    return [row for row in trace_rows(path) if row["method"] in ("turn/start", "turn/steer")]


def run_case(binary, output, mode):
    with tempfile.TemporaryDirectory(prefix="codex-tui-handoff-") as temporary:
        home = Path(temporary)
        for name in ("repo-a", "repo-b"):
            (home / name).mkdir()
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
            app.wait(lambda: "2 total" in app.screen(), "registry did not load")
            app.send(b"\r")
            app.wait(lambda: "SOURCE_READY" in app.screen(), "wrong initial source")
            preview(app)
            (output / "preview.screen.txt").write_text(app.screen(), encoding="utf-8")
            require(not ledger(home)["items"] and not native_mutations(log), "preview had side effects")
            app.send(b"\x1b")
            app.wait(lambda: "SOURCE_READY" in app.screen(), "cancel did not return")
            require(not ledger(home)["items"] and not native_mutations(log), "cancel had side effects")
            preview(app)
            app.send(b"\r")
            if mode == "success":
                def completed():
                    return any(h["status"] == "completed" and h.get("observedAssistantItems")
                               for item in ledger(home)["items"].values() for h in item["handoffs"])
                app.wait(completed, "durable result receipt missing")
            else:
                app.wait(lambda: "handoff outcome unknown" in app.screen(), "drift was not rejected")
                (output / "drift-rejected.screen.txt").write_text(app.screen(), encoding="utf-8")
            data = ledger(home)
            key = validate_ledger(data, home, mode == "success")
            validate_wire(trace_rows(log), mode == "success")
            # Reopen the same pair in the same live process. Its unchanged
            # message must fail before confirmation or an additional native RPC.
            if mode == "success":
                open_editor(app)
                app.send(TASK.encode("ascii"))
                app.send(b"\r")
                app.wait(lambda: "already has a receipt or uncertain outcome" in app.screen(),
                         "duplicate delivery was not rejected")
                app.send(b"\x1b")
            result = app.finish(signal.SIGTERM)
            persisted = subprocess.run(
                [str(binary), "workref", "show", "--key", key],
                cwd=home, env=env, capture_output=True, text=True, timeout=10, check=True,
            )
            require(json.loads(persisted.stdout) == data["items"][key], "reopened SQLite receipt changed")
            validate_wire(trace_rows(log), mode == "success")
            return {"mode": mode, "passed": True, "terminal": result,
                    "nativeTurnStarts": int(mode == "success"), "reopenedReceipt": True}
        finally:
            app.close()
            (output / "server.json").write_text(json.dumps(trace_rows(log), indent=2) + "\n")
            (output / "ledger.json").write_text(json.dumps(ledger(home), indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--source-sha", required=True)
    args = parser.parse_args()
    require(re.fullmatch(r"[0-9a-f]{40}", args.source_sha), "invalid exact source SHA")
    binary = args.binary.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    receipt = {"schema": "codex-tui/handoff-regression/v1", "status": "failed",
               "sourceSha": args.source_sha, "binarySha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
               "fixtureOnly": True, "realCodexQualification": False, "realSshQualification": False, "checks": []}
    try:
        for mode in ("success", "drift"):
            output = args.output / mode
            output.mkdir()
            receipt["checks"].append(run_case(binary, output, mode))
        receipt["status"] = "passed"
    finally:
        (args.output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
