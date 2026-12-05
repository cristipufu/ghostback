#!/usr/bin/env python3
"""Starts real acpee subagents for a state directory, the way a coordinator would:
through `acpee --state-dir <dir> stdio`. Then leaves one worktree clean, one with
uncommitted work, one with a commit, and optionally one switched to another branch.
Stays alive, holding the connection, until it is killed."""
import json, os, subprocess, sys, time
from pathlib import Path

# The Rust harness runs Python in isolated mode.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from coordinator_mcp import connection

state, repo, acpee = sys.argv[1], sys.argv[2], sys.argv[3]
switched = "--switched" in sys.argv
def git(cwd, *args):
    subprocess.run(["git", "-C", cwd, "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", *args], check=True, capture_output=True)

def pause_assignment(client, worker):
    item = client.call("create_work_item", {"title": "Verify the handoff"})["work_item_id"]
    task = client.call("dispatch_prompts", {"items": [{
        "agent_id": worker, "work_item_id": item, "prompt": "pause for handoff"
    }]})[0]
    pending = client.call("await_events", {"agent_ids": [worker], "compact": True,
        "since_seq": task["wait_seq"], "wake_on": "interrupt_or_any_done", "timeout_secs": 5})
    return {"item": item, "task": task["task_id"], "interrupt": pending["pending_interrupts"][0]["id"]}


with connection(acpee, state, "outgoing") as client:
    names = ["b-clean", "b-dirty", "b-committed"] + (["b-switched"] if switched else [])
    made = client.call("spawn_agents", {"agents": [{"name": n, "profile": "grok", "role": "builder", "repo_root": repo, "group_id": "grp_fixture"} for n in names]})
    agents = {entry["name"] if "name" in entry else names[i]: entry for i, entry in enumerate(made)}
    ids = {name: agents[name]["agent_id"] for name in names}
    status = json.loads(subprocess.run([acpee, "--state-dir", state, "status"], capture_output=True, text=True, check=True).stdout)
    cwd = {a["name"]: a["cwd"] for a in status["agents"]}
    client.call("spawn_agents", {"agents": [{"name": "r-dirty", "profile": "grok", "role": "reviewer", "worktree_of": ids["b-dirty"], "group_id": "grp_fixture"}]})
    open(os.path.join(cwd["b-dirty"], "notes.txt"), "w").write("not committed\n")
    open(os.path.join(cwd["b-dirty"], "README.md"), "a").write("an edit nobody committed\n")
    open(os.path.join(cwd["b-committed"], "feature.txt"), "w").write("committed work\n")
    git(cwd["b-committed"], "add", "feature.txt"); git(cwd["b-committed"], "commit", "-q", "-m", "A committed change")
    if switched:
        git(cwd["b-switched"], "checkout", "-q", "-b", "elsewhere")
    ready = {"ids": ids, "cwd": cwd}
    if "--handoff" in sys.argv and client.supports("create_work_item"):
        ready["assignment"] = pause_assignment(client, ids["b-committed"])
    Path(state, "fixture-ready").write_text(json.dumps(ready))
    print("fixture ready", flush=True)
    while True:
        time.sleep(3600)
