#!/usr/bin/env python3
"""Starts real acpee subagents for a state directory, the way a coordinator would:
through `acpee --state-dir <dir> stdio`. Then leaves one worktree clean, one with
uncommitted work, one with a commit, and optionally one switched to another branch.
Stays alive, holding the connection, until it is killed."""
import json, os, subprocess, sys, time

state, repo, acpee = sys.argv[1], sys.argv[2], sys.argv[3]
switched = "--switched" in sys.argv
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
def tool(name, arguments):
    result = rpc("tools/call", {"name": name, "arguments": arguments})
    text = result["content"][0]["text"]
    if result.get("isError"):
        raise SystemExit(f"{name} failed: {text}")
    return json.loads(text)
def git(cwd, *args):
    subprocess.run(["git", "-C", cwd, "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", *args], check=True, capture_output=True)

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "fixture", "version": "0"}})
send({"jsonrpc": "2.0", "method": "notifications/initialized"})
names = ["b-clean", "b-dirty", "b-committed"] + (["b-switched"] if switched else [])
made = tool("spawn_agents", {"agents": [{"name": n, "profile": "grok", "role": "builder", "repo_root": repo, "group_id": "grp_fixture"} for n in names]})
agents = {entry["name"] if "name" in entry else names[i]: entry for i, entry in enumerate(made)}
ids = {name: agents[name]["agent_id"] for name in names}
status = json.loads(subprocess.run([acpee, "--state-dir", state, "status"], capture_output=True, text=True, check=True).stdout)
cwd = {a["name"]: a["cwd"] for a in status["agents"]}
tool("spawn_agents", {"agents": [{"name": "r-dirty", "profile": "grok", "role": "reviewer", "worktree_of": ids["b-dirty"], "group_id": "grp_fixture"}]})
open(os.path.join(cwd["b-dirty"], "notes.txt"), "w").write("not committed\n")
open(os.path.join(cwd["b-dirty"], "README.md"), "a").write("an edit nobody committed\n")
open(os.path.join(cwd["b-committed"], "feature.txt"), "w").write("committed work\n")
git(cwd["b-committed"], "add", "feature.txt"); git(cwd["b-committed"], "commit", "-q", "-m", "A committed change")
if switched:
    git(cwd["b-switched"], "checkout", "-q", "-b", "elsewhere")
open(os.path.join(state, "fixture-ready"), "w").write(json.dumps({"ids": ids, "cwd": cwd}))
print("fixture ready", flush=True)
while True:
    time.sleep(3600)
