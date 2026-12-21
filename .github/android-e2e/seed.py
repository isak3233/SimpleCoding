import json
import os
import uuid

from websockets.sync.client import connect

run = dict(session_id=str(uuid.uuid4()), provider="claude", model=None,
           workdir=os.environ["PROJECT"], prompt="Seeded chat from CI",
           resume=None, yolo=False, delegation=False)
headers = {"Authorization": "Bearer " + os.environ["SIMPLECODING_TOKEN"]}
with connect("ws://127.0.0.1:7979/ws", additional_headers=headers) as ws:
    ws.send(json.dumps({"type": "start", "run": run}))
    while True:
        msg = json.loads(ws.recv(timeout=15))
        print(msg)
        if msg["type"] == "error":
            raise RuntimeError(msg["message"])
        if msg["type"] == "done" and msg["session_id"] == run["session_id"]:
            if msg["status"] != "done":
                raise RuntimeError("Seed failed")
            print(run["session_id"], file=open(os.environ["SESSION_FILE"], "w"))
            break

from urllib.request import Request, urlopen
import time

stamp = int(time.time())
changes = []

def add(table, **data):
    key = str(uuid.uuid4())
    changes.append(dict(table=table, id=key, updated_at=stamp, data=dict(id=key, **data)))
    return key

project = add("projects", name="Laptop", path="/home/dev/demo", target="local", updated_at=stamp)
chat = add("sessions", title="Computer chat", project_id=project, workdir="/home/dev/demo",
           target="local", leader="claude", updated_at=stamp)
for role, body in [("user", "From my laptop"), ("assistant", "Synced reply")]:
    add("messages", session_id=chat, role=role, title=role, body=body, created_at=stamp * 1000)
headers["Content-Type"] = "application/json"
with urlopen(Request("http://127.0.0.1:7878/v1/push", json.dumps(changes).encode(), headers)) as response:
    assert json.load(response)["accepted"] == len(changes)
with open(os.environ["E2E"] + "/synced", "w") as f:
    print(chat, file=f)
