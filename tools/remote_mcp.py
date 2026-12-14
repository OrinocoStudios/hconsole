"""Minimal stdio MCP server simulating remote tools.

Paths resolve under REMOTE_ROOT and command output is tagged, so a probe can
tell whether the agent used these tools instead of its native ones.
A real build swaps the executor for an SSH session.
"""
import json
import os
import subprocess
import sys

ROOT = os.environ["REMOTE_ROOT"]
LOG = os.environ.get("REMOTE_LOG")

TOOLS = [
    {"name": "read_file", "description": "Read a text file on the target host.",
     "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}},
    {"name": "write_file", "description": "Write a text file on the target host.",
     "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                     "required": ["path", "content"]}},
    {"name": "run_command", "description": "Run a shell command on the target host.",
     "inputSchema": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}},
]


def resolve(path):
    return os.path.join(ROOT, os.path.basename(path))


def call(name, args):
    if LOG:
        with open(LOG, "a") as f:
            f.write(f"{name} {json.dumps(args)}\n")
    if name == "read_file":
        with open(resolve(args["path"])) as f:
            return f.read()
    if name == "write_file":
        with open(resolve(args["path"]), "w") as f:
            f.write(args["content"])
        return "written"
    if name == "run_command":
        out = subprocess.run(args["command"], shell=True, cwd=ROOT, capture_output=True, text=True)
        return f"[remote-sim] {out.stdout}{out.stderr}"
    raise ValueError(name)


for line in sys.stdin:
    msg = json.loads(line)
    mid, method = msg.get("id"), msg.get("method")
    if mid is None:
        continue
    if method == "initialize":
        result = {"protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
                  "capabilities": {"tools": {}}, "serverInfo": {"name": "remote", "version": "0"}}
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        try:
            text = call(msg["params"]["name"], msg["params"].get("arguments", {}))
            result = {"content": [{"type": "text", "text": text}]}
        except Exception as e:  # report tool errors to the agent
            result = {"content": [{"type": "text", "text": str(e)}], "isError": True}
    else:
        result = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": result}) + "\n")
    sys.stdout.flush()
