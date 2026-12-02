#!/usr/bin/env python3
"""The acpee connection of an agent that takes a coordinator over.

It connects through `acpee --state-dir <dir> stdio`, as an agent's MCP client
does, asks the daemon that is already running what it has, writes the answer
down, and stays connected until it is killed."""
import json, os, subprocess, sys, time

state, acpee, out = sys.argv[1], sys.argv[2], sys.argv[3]
proc = subprocess.Popen([acpee, "--state-dir", state, "stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
counter = 0
def send(frame):
    proc.stdin.write(json.dumps(frame) + "\n"); proc.stdin.flush()
def rpc(method, params):
    global counter
    counter += 1
    send({"jsonrpc": "2.0", "id": counter, "method": method, "params": params})
    while True:
        line = proc.stdout.readline()
        if not line:
            raise SystemExit("acpee stdio closed")
        frame = json.loads(line)
        if frame.get("id") == counter:
            if "error" in frame:
                raise SystemExit(f"{method} failed: {frame['error']}")
            return frame["result"]

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "takeover", "version": "0"}})
send({"jsonrpc": "2.0", "method": "notifications/initialized"})
result = rpc("tools/call", {"name": "await_events", "arguments": {"group_id": "grp_fixture", "wake_on": "interrupt_or_all_done", "timeout_secs": 2}})
seen = json.loads(result["content"][0]["text"])
answer = {"agents": sorted(agent["name"] for agent in seen.get("agents", [])), "error": bool(result.get("isError"))}
with open(out + ".part", "w") as file:
    json.dump(answer, file)
os.replace(out + ".part", out)
while True:
    time.sleep(3600)
