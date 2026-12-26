"""Two independent studios, local model, real device messages and worker approvals."""
import contextlib
import urllib.error
import urllib.request
import http.server
import json
from pathlib import Path
import socket
import sqlite3
import struct
import subprocess
import tempfile
import threading
import time

from runtime import BINARY, Model, requests


@contextlib.contextmanager
def studio(root):
    def call(op, **fields):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(10)
            sock.connect(str(root / ".ipc/rpc"))
            data = json.dumps({"op": op, **fields}).encode()
            sock.sendall(struct.pack(">I", len(data)) + data)
            with sock.makefile("rb") as source:
                size = struct.unpack(">I", source.read(4))[0]
                reply = json.loads(source.read(size))
                assert "Ok" in reply, reply
                return reply["Ok"]

    proc = subprocess.Popen([BINARY, "--xihe-runtime", root])
    try:
        until(lambda: (root / ".ipc/rpc").exists())
        yield call
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def until(fn):
    for _ in range(300):
        value = fn()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError("Timed out waiting for remote job")


def devices(call, kind="list", **fields):
    return call("devices", action={"kind": kind, **fields})


def start(call):
    snapshot = devices(call, "enable", enabled=True)
    addr = until(lambda: next((a for a in devices(call)["addresses"]
                              if a.startswith("/ip4/127.0.0.1/tcp/")), None))
    return snapshot["identity"], addr


def test(root, port):
    with studio(root/"phone") as phone, studio(root/"computer") as host:
        config = {"base": f"http://127.0.0.1:{port}/v1", "name": "mock"}
        model = host("save_model", model=config, key="")["data"]["models"][0]["id"]
        peer, addr = start(phone)
        computer, mac = start(host)
        devices(host, "pair", name="phone", address=addr, tasks=True)
        devices(phone, "pair", name="desktop", address=mac, tasks=False)
        target = {"agent":"main", "model":model, "route":"device:"+peer}

        def send(text):
            packet = devices(phone, "send", peers=[computer], agent="", model="",
                    content={"kind":"board", "text":text, "title":""}, delay=0)
            key = packet["items"][0]["id"]
            return until(lambda: next((r["answer"] for r in devices(phone)["items"]
                                  if r["id"]==key and r["answer"]), None))

        def notice(state):
            return until(lambda: next((r["content"] for r in devices(phone)["items"]
                        if r["content"]["kind"]=="notice" and
                        r["content"]["title"].startswith(state+" ")), None))

        assert "未授权" in send("no authority")
        assert not requests
        host("grant", target=target, enabled=True)
        assert "执行中" in send("make a report\nfixture")
        prompt=notice("approval")
        _,task,version=prompt["title"].split()
        assert "write_file" in prompt["text"]
        assert "执行中" in send(f"/approve {task} {version}")
        review=notice("review")
        assert "board-result" in review["text"]
        assert "版本" in send(f"/approve {task} {version}")
        assert "执行中" in send(f"/accept {task} {review['title'].split()[2]}")
        assert "board-result" in notice("accepted")["text"]
        assert task in send("/jobs")
        assert "board-result" in send(f"/result {task} 1")
        assert len(requests)==2
        source = "  fixture\t \r\n\r\n"
        second=send("make a report again\n" + source)
        second_id=second.split("/status ")[1].split()[0]
        def find_second():
            return next((row for row in host("board",model=model,action={"kind":"list"})["tasks"]
                         if row["id"]==second_id and row["state"]=="approval"),None)
        pending=until(find_second)
        host("board", model=model, action={"kind":"decide","id":second_id,"revision":pending["revision"],"decision":"cancel"})
        host("grant",target=target,enabled=False)
        host("grant",target=target,enabled=True)
        assert "不可用" in send(f"/status {task}")
        assert task not in send("/jobs")
        assert "不可用" in send(f"/result {task}")
        assert len(requests)==3
        assert "SQLite ok" in host("diagnose")
        hook = host("hook",agent="main",model=model,enabled=True).splitlines()
        url, auth = hook[0].split()[1], hook[1].split(": ",1)[1]
        def post(text, token=auth):
            req=urllib.request.Request(url,json.dumps({"event":"repeat","text":text}).encode(),
                  headers={"Content-Type":"application/json","Authorization":token})
            try:
                with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req,timeout=5) as response:
                    return json.load(response)
            except urllib.error.HTTPError as e:
                return e.code
        assert post("/task webhook","invalid")==401
        assert post(f"/approve {task} 1")==400
        assert "执行中" in post("/task webhook")
        post("/task webhook")
        def rows():
            return host("board",model=model,action={"kind":"list"})["tasks"]
        job=until(lambda:next((r for r in rows() if r["state"]=="approval"),None))
        assert len(rows())==3
        assert len(requests)==4
        host("board", model=model, action={"kind":"decide","id":job["id"],"revision":job["revision"],"decision":"cancel"})
        host("hook",agent="main",model=model,enabled=False)
        host("grant", target=target, enabled=False)
        host("grant", target={**target, "profile":"clock"}, enabled=True)
        clock_id = send("check time").split("/status ")[1].split()[0]

        def clock_state(state):
            return until(lambda: next((r for r in rows() if r["state"] == state
                                      and r["id"] == clock_id), None))

        clock = clock_state("approval")
        assert clock["detail"]["tool"] == "clock" and clock["profile"] == "clock"
        assert "执行中" in send(f"/approve {clock_id} {clock['revision']}")
        clock = clock_state("review")
        assert clock["detail"]["clean"]
        assert "finished" in send(f"/result {clock_id}")
        assert "执行中" in send(f"/accept {clock_id} {clock['revision']}")
        clock_state("accepted")
    with sqlite3.connect(root/"computer"/"boards"/f"{model}.sqlite") as db:
        assert db.execute("SELECT count(*) FROM training WHERE task=?", (task,)).fetchone()==(1,)
        def history(key):
            row = db.execute("SELECT history FROM inputs WHERE task=?", (key,)).fetchone()
            return json.loads(row[0])["history"]
        assert len(history(second_id))==1
        assert db.execute("SELECT source FROM inputs WHERE task=?", (second_id,)).fetchone() == (source,)
        assert not history(job["id"])
        assert db.execute("SELECT action FROM decisions WHERE task=? ORDER BY revision",(task,)).fetchall()==[("approve",),("accept",)]
    subprocess.run([BINARY,"--xihe-backup",root/"computer",root/"backup"],check=True)
    subprocess.run([BINARY,"--xihe-restore",root/"backup",root/"restored"],check=True)
    assert not (root/"restored"/"devices.sqlite").exists()
    with studio(root/"restored") as restored:
        assert not restored("load")["grants"]
        tasks=restored("board",model=model,action={"kind":"list"})["tasks"]
        assert any(row["id"]==task and row["state"]=="accepted" for row in tasks)
    print("PASS webhook authentication, deduplication, isolated restore, isolated grants, remote submission, approvals, stale decisions, delivery and learning")


if __name__ == "__main__":
    with (tempfile.TemporaryDirectory(dir="/tmp") as tmp,
          http.server.ThreadingHTTPServer(("127.0.0.1",0), Model) as server):
        threading.Thread(target=server.serve_forever,daemon=True).start()
        test(Path(tmp),server.server_port)
