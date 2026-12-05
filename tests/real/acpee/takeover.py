#!/usr/bin/env python3
"""The acpee connection of an agent that takes a coordinator over.

It connects through `acpee --state-dir <dir> stdio`, as an agent's MCP client
does, asks the daemon that is already running what it has, writes the answer
down, and stays connected until it is killed."""
import json, os, re, sys, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from coordinator_mcp import connection


def finish_assignment(client, state):
    note = (state / "handoff/001-to-codex.md").read_text().split("\n---\n", 1)[0]
    saved = re.search(r"since_seq: (\d+)", note)
    assert saved, "handoff guidance has no wait cursor"
    cursor = int(saved.group(1))
    item, = client.call("list_work_items", {})["items"]
    item_id = item["work_item_id"]
    detail = client.call("get_work_item", {"work_item_id": item_id})
    turn, = detail["turns"]
    interrupt, = detail["pending_interrupts"]
    client.call("resolve_interrupt", {"interrupt_id": interrupt["id"], "action": "allow_once"})
    result = client.call("await_events", {"agent_ids": [turn["agent_id"]], "compact": True,
        "since_seq": cursor, "wake_on": "interrupt_or_all_done", "timeout_secs": 5})
    assert not result["timed_out"] and any(row["id"] == turn["task_id"] and
        row["status"] == "completed" for row in result["tasks"])
    full = client.call("get_work_item_turn", {"work_item_id": item_id, "task_id": turn["task_id"]})
    assert full["task"]["status"] == "completed"
    client.call("update_work_item", {"work_item_id": item_id, "state": "done",
                                     "resolution": "Verified by the incoming coordinator"})
    assert not client.call("list_work_items", {})["items"]
    return {"item": item_id, "task": turn["task_id"], "interrupt": interrupt["id"]}


state, acpee, out = sys.argv[1:]
with connection(acpee, state, "incoming") as client:
    assignment = finish_assignment(client, Path(state)) if client.supports("list_work_items") else None
    watch = {"group_id": "grp_fixture", "wake_on": "interrupt_or_all_done", "timeout_secs": 2}
    if assignment is not None:
        note = Path(state, "handoff/001-to-codex.md").read_text()
        workers = re.findall(r"^> - `([^`]+)` ", note, re.MULTILINE)
        watch.update({"compact": True, "agent_ids": workers})
    seen = client.call("await_events", watch)
    if assignment is not None:
        assert not seen["tasks"], "an idle compact wait replayed completed turns"
    answer = {"agents": sorted(agent["name"] for agent in seen["agents"]), "assignment": assignment}
    Path(out + ".part").write_text(json.dumps(answer))
    os.replace(out + ".part", out)
    while True:
        time.sleep(3600)
