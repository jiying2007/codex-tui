#!/usr/bin/env python3
"""One-off evidence: official native Codex + exact frozen TUI; synthetic history, no inference."""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
import uuid

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()

class Peer:
    def __init__(self, codex, root, env, name):
        self.errors = (root / (name + ".stderr")).open("wb")
        self.proc = subprocess.Popen([str(codex), "app-server", "--listen", "stdio://"],
                                     cwd=root, env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=self.errors,
                                     start_new_session=True)
        self.events = queue.Queue(maxsize=256)
        self.next_id = 1
        def drain():
            try:
                for line in self.proc.stdout:
                    self.events.put(json.loads(line), timeout=2)
            except Exception as error:
                self.events.put({"fixtureError": str(error)})
        threading.Thread(target=drain, daemon=True).start()
        self.calls = []
    def request(self, method, params, expected_error=None):
        ident = self.next_id
        self.next_id += 1
        self.calls.append(method)
        self.proc.stdin.write((json.dumps({"id": ident, "method": method, "params": params}) + "\n").encode())
        self.proc.stdin.flush()
        until = time.monotonic() + 12
        while time.monotonic() < until:
            message = self.events.get(timeout=max(.01, until-time.monotonic()))
            require("fixtureError" not in message, "native output decode failed")
            if "method" in message and "id" in message:
                raise RuntimeError("unexpected native request during read-only test")
            if message.get("id") != ident:
                continue
            if expected_error is not None:
                error = message.get("error", {})
                require(error.get("code") == -32600 and expected_error in error.get("message", ""),
                        "native writer conflict did not match expected code/message: " + str(error))
                return error
            require("result" in message, "native " + method + " failed: " + str(message.get("error")))
            return message["result"]
        raise RuntimeError("native RPC timeout")
    def initialize(self, home):
        reply = self.request("initialize", {"clientInfo":{"name":"native-writer-evidence","version":"1"},
                                            "capabilities":{"experimentalApi":True}})
        require(Path(reply.get("codexHome", "")).resolve() == home.resolve(), "native CODEX_HOME mismatch")
        self.proc.stdin.write(b'{"method":"initialized"}\n')
        self.proc.stdin.flush()
    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, signal.SIGTERM)
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait(timeout=3)
        self.errors.close()

def held_writer(home, thread):
    path = home / "thread-writer-locks" / (thread + ".lock")
    try:
        meta = path.lstat()
    except FileNotFoundError:
        return False
    if not stat.S_ISREG(meta.st_mode):
        return False
    key = os.major(meta.st_dev), os.minor(meta.st_dev), meta.st_ino
    for line in Path("/proc/locks").read_text().splitlines():
        fields = line.split()
        if len(fields) >= 8 and fields[1:4] == ["FLOCK", "ADVISORY", "WRITE"]:
            major, minor, inode = fields[5].split(":")
            if (int(major, 16), int(minor, 16), int(inode)) == key:
                return True
    return False

def seed(home, cwd):
    # Same minimal JSONL shape as upstream app-server/tests/common/rollout.rs.
    thread = str(uuid.uuid4())
    now = datetime.datetime.now(datetime.timezone.utc)
    stamp = now.isoformat()
    directory = home / "sessions" / now.strftime("%Y/%m/%d")
    directory.mkdir(parents=True)
    file = directory / ("rollout-" + now.strftime("%Y-%m-%dT%H-%M-%S") + "-" + thread + ".jsonl")
    sentinel = "NATIVE_WRITER_HISTORY_SENTINEL"
    payloads = [
        ("session_meta", {"account_scoped":False,"attached_thread":False,"id":thread,
                          "session_id":thread,"timestamp":stamp,"cwd":str(cwd),"originator":"codex",
                          "cli_version":"0.171.0","source":"cli","model_provider":"fixture"}),
        ("response_item", {"type":"message","role":"user","content":[{"type":"input_text","text":sentinel}]}),
        ("event_msg", {"type":"user_message","message":sentinel,"kind":"plain"}),
    ]
    file.write_text("".join(json.dumps({"timestamp":stamp,"type":kind,"payload":body})+"\n"
                            for kind,body in payloads),encoding="utf-8")
    return thread, sentinel

# The pass-through logger is not a model or App Server substitute. It forwards
# original wire bytes to the official executable; reject every mutation at this
# boundary so the TUI cannot send or acquire the other writer in this test.
PROXY = r'''#!/usr/bin/python3
import json, os, subprocess, sys
from pathlib import Path
child = subprocess.Popen([os.environ["NATIVE_CODEX"], *sys.argv[1:]], stdin=subprocess.PIPE)
allowed = {"initialize","initialized","thread/list","thread/loaded/list","thread/read",
           "thread/turns/list","thread/items/list","thread/goal/get","thread/unsubscribe",
           "thread/search","thread/searchOccurrences"}
with open(os.environ["NATIVE_WIRE_LOG"],"a",buffering=1) as log:
    try:
        for line in sys.stdin.buffer:
            request=json.loads(line)
            method=request.get("method")
            log.write(json.dumps({"method":method,"threadId":request.get("params",{}).get("threadId")})+"\n")
            if method not in allowed:
                raise RuntimeError("unexpected TUI native method: "+str(method))
            child.stdin.write(line)
            child.stdin.flush()
    finally:
        child.stdin.close()
        try: child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.terminate()
            child.wait(timeout=5)
'''

def run(args):
    sys.path.insert(0, str(args.helpers))
    from runtime_fault_regression import Session
    root = args.output
    receipt = {"schema":"codex-tui/native-writer-evidence/v1","status":"failed",
               "sourceSha":args.source_sha,"sourceTree":args.source_tree,
               "tuiSha256":digest(args.tui),"nativeBinarySha256":digest(args.codex),
               "nativeVersion":subprocess.check_output([str(args.codex),"--version"],text=True,timeout=8).strip(),
               "syntheticHistory":True,"realNativeProcesses":True,
               "realAccountQualification":False,"realSshQualification":False,
               "modelTurnsStarted":0,"observations":{}}
    require("0.171.0" in receipt["nativeVersion"], "wrong native version")
    # The workflow executes in a separate network namespace with no routes.
    require(not any(line.split()[1]=="00000000" for line in Path("/proc/net/route").read_text().splitlines()[1:]),
            "unexpected external network route")
    try:
        with tempfile.TemporaryDirectory(prefix="native-writer-") as d:
            home = Path(d)
            codex_home = home / "codex"
            codex_home.mkdir()
            cwd = home / "repo"
            cwd.mkdir()
            (codex_home/"config.toml").write_text(
                'model = "gpt-5.4"\nmodel_provider = "fixture"\n'
                'approval_policy = "on-request"\nsandbox_mode = "read-only"\n'
                '[model_providers.fixture]\nname = "Offline test"\n'
                'base_url = "http://127.0.0.1:9/v1"\nwire_api = "responses"\n'
                'request_max_retries = 0\nstream_max_retries = 0\n',encoding="utf-8")
            env = {"HOME":str(home),"CODEX_HOME":str(codex_home),
                   "XDG_DATA_HOME":str(home/"data"),"XDG_CONFIG_HOME":str(home/"config"),
                   "XDG_CACHE_HOME":str(home/"cache"),"XDG_STATE_HOME":str(home/"state"),
                   "PATH":"/usr/bin:/bin","TERM":"xterm-256color","LANG":"C.UTF-8"}
            thread, sentinel = seed(codex_home,cwd)
            owner = Peer(args.codex, root, env, "owner")
            reader = None
            try:
                owner.initialize(codex_home)
                resumed = owner.request("thread/resume", {"threadId":thread,"excludeTurns":True})
                require(resumed["thread"]["id"] == thread, "owner resumed wrong thread")
                require(held_writer(codex_home,thread), "official native process did not hold FLOCK")
                receipt["observations"]["nativeHeldWriter"] = True
                reader = Peer(args.codex, root, env, "reader")
                reader.initialize(codex_home)
                meta = reader.request("thread/read", {"threadId":thread,"includeTurns":False})
                require(meta["thread"]["id"] == thread, "native read identity mismatch")
                reader.request("thread/resume", {"threadId":thread,"excludeTurns":True},
                               expected_error=f"thread {thread} already has an active writer")
                require(held_writer(codex_home,thread), "other reader changed writer")
                receipt["observations"]["nativeConflictReproduced"] = True
                reader.close()
                reader = None

                wrapper = home/"codex-proxy"
                wrapper.write_text(PROXY,encoding="utf-8")
                wrapper.chmod(0o700)
                config = home/"config"/"codex-tui"
                config.mkdir(parents=True)
                (config/"config.toml").write_text(
                    '[ui]\nlanguage="en"\n[app_server]\nactive="fixture"\n'
                    '[app_server.targets.fixture]\ntransport="stdio"\ncodex_bin='+
                    json.dumps(str(wrapper))+'\n',encoding="utf-8")
                wire = root/"tui-wire.jsonl"
                env.update(NATIVE_CODEX=str(args.codex),NATIVE_WIRE_LOG=str(wire))
                app = Session(args.tui,root/"terminal",home,env)
                try:
                    app.wait(lambda:any("OWNED" in line and sentinel in line for line in app.screen().splitlines()),
                             "exact official native owner did not appear as OWNED",seconds=25)
                    (root/"registry.screen.txt").write_text(app.screen(),encoding="utf-8")
                    app.send(b"\r")
                    app.wait(lambda:"Read-only" in app.screen() and sentinel in app.screen(),
                             "official native read-only history not visible",seconds=18)
                    (root/"history.screen.txt").write_text(app.screen(),encoding="utf-8")
                    app.send(b"a")
                    require("Read-only" in app.screen(), "external writer opened writable composer")
                    require(held_writer(codex_home,thread), "TUI changed native writer")
                    receipt["observations"]["actualTuiOwnedAndReadOnly"] = True
                    receipt["terminal"] = app.finish(signal.SIGTERM)
                finally:
                    app.close()
                records = [json.loads(line) for line in wire.read_text().splitlines()]
                require(any(row["method"]=="thread/read" and row["threadId"]==thread for row in records),
                        "TUI never read the native history")
                require(not any(row["method"] in ("thread/resume","turn/start","turn/steer","turn/interrupt") for row in records),
                        "unexpected TUI acquisition or mutation")
                receipt["observations"]["tuiResumeCount"] = 0
                receipt["observations"]["tuiTurnMutations"] = 0
                receipt["observations"]["ownerStillHeldAfterTuiExit"] = held_writer(codex_home,thread)
                require(receipt["observations"]["ownerStillHeldAfterTuiExit"],"owner disappeared")
                receipt["ownerMethods"] = owner.calls
                receipt["status"] = "passed"
            finally:
                if reader is not None:
                    reader.close()
                owner.close()
    finally:
        (root/"receipt.json").write_text(json.dumps(receipt,indent=2)+"\n",encoding="utf-8")
    print(json.dumps(receipt,indent=2))

if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    for name in ("tui","codex","helpers","output"):
        parser.add_argument("--"+name,required=True,type=lambda value:Path(value).resolve(strict=True))
    parser.add_argument("--source-sha",required=True)
    parser.add_argument("--source-tree",required=True)
    args=parser.parse_args()
    require(re.fullmatch(r"[0-9a-f]{40}",args.source_sha),"invalid source SHA")
    require(re.fullmatch(r"[0-9a-f]{40}",args.source_tree),"invalid tree SHA")
    run(args)
