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
