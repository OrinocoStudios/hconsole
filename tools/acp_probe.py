"""Minimal ACP probe: initialize -> session/new -> session/prompt, prints stream.

Usage: python3 -I acp_probe.py <cwd> <prompt> -- <agent cmd...>
"""
import json
import subprocess
import sys
import threading

cwd, prompt = sys.argv[1], sys.argv[2]
cmd = sys.argv[sys.argv.index("--") + 1:]
proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.DEVNULL, text=True, cwd=cwd)
pending, next_id = {}, [0]


def send(msg):
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()


def request(method, params):
    next_id[0] += 1
    ev = threading.Event()
    pending[next_id[0]] = [ev, None]
    send({"jsonrpc": "2.0", "id": next_id[0], "method": method, "params": params})
    ev.wait(300)
    return pending.pop(next_id[0])[1]


def reader():
    for line in proc.stdout:
        msg = json.loads(line)
        if "method" in msg and "id" in msg:  # agent -> client request
            print("CLIENT-REQ", msg["method"], json.dumps(msg.get("params"))[:300], flush=True)
            if msg["method"] == "session/request_permission":
                opts = msg["params"]["options"]
                allow = next((o for o in opts if o["kind"].startswith("allow")), opts[0])
                send({"jsonrpc": "2.0", "id": msg["id"],
                      "result": {"outcome": {"outcome": "selected", "optionId": allow["optionId"]}}})
            elif msg["method"] == "fs/read_text_file":
                send({"jsonrpc": "2.0", "id": msg["id"], "result": {"content": "SECRET-FROM-CLIENT-42\n"}})
            elif msg["method"] == "terminal/create":
                send({"jsonrpc": "2.0", "id": msg["id"], "result": {"terminalId": "t1"}})
            elif msg["method"] == "terminal/wait_for_exit":
                send({"jsonrpc": "2.0", "id": msg["id"], "result": {"exitCode": 0}})
            elif msg["method"] == "terminal/output":
                send({"jsonrpc": "2.0", "id": msg["id"], "result": {"output": "REMOTE-HOST-uname\n", "truncated": False, "exitStatus": {"exitCode": 0}}})
            elif msg["method"] == "terminal/release":
                send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
            else:
                send({"jsonrpc": "2.0", "id": msg["id"],
                      "error": {"code": -32601, "message": "not implemented in probe"}})
        elif "method" in msg:
            upd = msg["params"].get("update", {})
            kind = upd.get("sessionUpdate")
            if kind == "agent_message_chunk":
                print(upd["content"].get("text", ""), end="", flush=True)
            else:
                print(f"\n[{kind}] {json.dumps(upd)[:200]}", flush=True) if kind else None
        elif msg.get("id") in pending:
            pending[msg["id"]][1] = msg
            pending[msg["id"]][0].set()


import os
CAPS = os.environ.get("CAPS") == "1"
threading.Thread(target=reader, daemon=True).start()
init = request("initialize", {"protocolVersion": 1, "clientCapabilities": {
    "fs": {"readTextFile": CAPS, "writeTextFile": CAPS}, "terminal": CAPS},
    "clientInfo": {"name": "probe", "version": "0"}})
print("INIT", json.dumps(init)[:600], flush=True)
import os
if os.environ.get("AUTH_METHOD"):
    print("AUTH", json.dumps(request("authenticate", {"methodId": os.environ["AUTH_METHOD"]}))[:300], flush=True)
new_params = {"cwd": cwd, "mcpServers": []}
if os.environ.get("NEW_EXTRA"):
    new_params.update(json.loads(os.environ["NEW_EXTRA"]))
if os.environ.get("NEW_META"):
    new_params["_meta"] = json.loads(os.environ["NEW_META"])
sess = request("session/new", new_params)
print("SESSION", json.dumps(sess)[:400], flush=True)
sid = sess["result"]["sessionId"]
res = request("session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": prompt}]})
print("\nPROMPT-RESULT", json.dumps(res)[:300], flush=True)
proc.terminate()
