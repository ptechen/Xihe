"""Exercise the real detached runtime, SQLite, worker processes and IPC offline."""

import http.server
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

BINARY = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/xihe-app").resolve()
requests = []


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        requests.append(body)
        if self.path == "/v1/embeddings":
            inputs = body["input"]
            vectors = [
                {
                    "index": i,
                    "embedding": (
                        [1.0, 0.0] if i == 0 or "红色星球" in t else [0.0, 1.0]
                    ),
                }
                for i, t in enumerate(inputs)
            ]
            self.send_response(200)
            self.end_headers()
            self.wfile.write(json.dumps({"data": vectors[::-1]}).encode())
            return
        msgs = body["messages"]
        message = {"role": "assistant", "content": "finished"}
        if "根据协作者名称把任务分工" in msgs[0]["content"]:
            message["content"] = '["查询时间"]'
        elif any(t["function"]["name"] in ("world_clock", "clock", "sort_lines", "write_file") for t in body.get("tools", [])) and not any(m["role"] == "tool" for m in msgs):
            tools = [t["function"]["name"] for t in body["tools"]]
            name = next(
                (t for t in ["world_clock", "clock", "sort_lines"] if t in tools),
                "write_file",
            )
            args = (
                {}
                if name != "write_file"
                else {"path": "result.md", "text": "board-result"}
            )
            message.update(
                content="",
                tool_calls=[
                    {
                        "id": "one",
                        "type": "function",
                        "function": {"name": name, "arguments": json.dumps(args)},
                    }
                ],
            )
        raw = json.dumps(
            {
                "model": "mock",
                "choices": [
                    {
                        "message": message,
                        "index": 0,
                        "finish_reason": "tool_calls"
                        if "tool_calls" in message
                        else "stop",
                    }
                ],
            }
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


def wait(fn):
    for _ in range(150):
        value = fn()
        if value:
            return value
        time.sleep(0.08)
    raise AssertionError("condition timed out")


def node_fixture(root, port):
    script = root / "xihe-node.py"
    script.write_bytes((Path(__file__).parent / "xihe-node.py").read_bytes())
    (root / "model.json").write_text(json.dumps({"model": "mock", "port": port}))
    (root / "shared.txt").write_text("shared")

    def node(action):
        data = json.dumps({"action": action, "question": "offline"})
        return json.loads(
            subprocess.check_output(
                [sys.executable, "-I", script], input=data, text=True
            )
        )

    assert node("status")["result"]["system"]
    assert node("note")["result"] == "shared"
    assert node("ask")["result"] == "finished"
    assert "error" in node("other")
    (root / "shared.txt").unlink()
    (root / "shared.txt").symlink_to(root / "model.json")
    assert "error" in node("note")


def tool_training(root, call, model, addon):
    import torch
    from tokenizers import Tokenizer, models, pre_tokenizers
    from transformers import LlamaConfig, LlamaForCausalLM, PreTrainedTokenizerFast

    torch.set_num_threads(1)
    torch.manual_seed(20)
    os.environ["HF_HUB_OFFLINE"] = "1"
    path = root / "mock"
    answer = {"name": "world_clock", "arguments": {"zone": "UTC"}}
    label = json.dumps(answer, separators=(",", ":"))
    vocab = {"<unk>": 0, "<eos>": 1, "clock": 2, label: 3}
    tk = Tokenizer(models.WordLevel(vocab, unk_token="<unk>"))
    tk.pre_tokenizer = pre_tokenizers.WhitespaceSplit()
    tok = PreTrainedTokenizerFast(
        tokenizer_object=tk, unk_token="<unk>", eos_token="<eos>"
    )
    tok.save_pretrained(path)
    lm = LlamaForCausalLM(
        LlamaConfig(
            vocab_size=4,
            hidden_size=16,
            intermediate_size=32,
            num_hidden_layers=1,
            num_attention_heads=2,
            num_key_value_heads=2,
            max_position_embeddings=128,
            eos_token_id=1,
            bos_token_id=None,
        )
    )
    opt = torch.optim.AdamW(lm.parameters(), lr=0.01)
    # Teach this toy fixture the response grammar, without reading any evaluation data.
    x = torch.tensor([[0, 0, 2, 3, 1]])
    for _ in range(40):
        opt.zero_grad()
        scores = lm(input_ids=x[:, :-1]).logits[:, -2:]
        torch.nn.functional.cross_entropy(
            scores.flatten(0, 1), x[:, -2:].flatten()
        ).backward()
        opt.step()
    lm.save_pretrained(path, safe_serialization=True)

    def evolve(kind, **args):
        return call("evolution", model=model, action=dict(kind=kind, **args))[
            "evolution"
        ][model]

    evolve("enable", target=str(path.resolve()), mps=False)
    rows = [
        json.dumps(
            {
                "question": f"case {n} clock",
                "tools": ["world_clock"],
                "tool_call": answer,
            }
        )
        for n in range(180)
    ]
    evolve("import", jsonl="\n".join(rows))
    evolve("train")
    status = wait(lambda: v if not (v := evolve("refresh"))["running"] else None)
    assert status["route"] == "canary", status
    print("PASS synthetic tool training", status["passed"], status["evaluated"])
    call("toggle", agent="main", id=addon, enable=True)
    call(
        "desk",
        agent="main",
        model=model,
        action={
            "kind": "intelligence",
            "history": False,
            "embedding": "",
            "tool_lora": True,
        },
    )
    room = call("send", agent="main", room="16", text="live clock")
    prompt = wait(lambda: (call("status", room=room) or {}).get("approval"))
    assert prompt["name"] == "world_clock"
    call("decide_mcp", room=room, id=prompt["id"], allow=True)
    wait(lambda: room not in call("load")["busy"])
    turn = next(t for t in call("load")["data"]["rooms"] if t["id"] == room)["turns"][0]
    assert not turn["error"], turn
    assert turn["evolution"]["release"]
    assert label in requests[-2]["messages"][-1]["content"], requests[-2]
    assert turn["tools"] == ["world_clock"]
    print("PASS native allowlisted tool suggestion")
    evolve("rollback")
    assert (
        model
        not in call("evolution", model=model, action={"kind": "disable"})["evolution"]
    )


def test(root, port):
    path = str(root / ".ipc/rpc")

    def call(op, **data):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(15)
            sock.connect(path)
            raw = json.dumps(dict(op=op, **data)).encode()
            sock.sendall(struct.pack(">I", len(raw)) + raw)
            with sock.makefile("rb") as f:
                result = json.loads(f.read(struct.unpack(">I", f.read(4))[0]))
                assert "Ok" in result, result
                return result["Ok"]

    def start():
        nonlocal process
        process = subprocess.Popen([BINARY, "--xihe-runtime", root, "--attached"])

        def ready():
            assert process.poll() is None
            try:
                return call("load")
            except OSError:
                return False

        wait(ready)
        return process

    def board(kind="list", **data):
        return call("board", model=model, action=dict(kind=kind, **data))["tasks"]

    def find(key):
        return next(t for t in board() if t["id"] == key)

    def state(key, expected):
        def ready():
            t = find(key)
            assert t["state"] not in ("interrupted", "blocked"), t
            return t if t["state"] == expected else None

        return wait(ready)

    def decide(t, action):
        return board("decide", id=t["id"], decision=action, revision=t["revision"])

    def create(question, after="", profile="default"):
        tasks = board(
            "create",
            agent="main",
            profile=profile,
            question=question,
            source="offline",
            after=after,
        )
        return next(t for t in tasks if question in t["question"])

    # Exercise legacy import with a stable canary bucket in the disposable workspace.
    (root / "library.json").write_text(json.dumps({
        "agents": [{"id": "main", "name": "羲和助手"}],
        "rooms": [{"id": "16", "agent": "main", "title": "fixture", "turns": []}],
    }))
    process = None
    try:
        start()
        call("background", enabled=True)
        config = {"base": f"http://127.0.0.1:{port}/v1", "name": "mock"}
        model = call("save_model", model=config, key="")["data"]["models"][0]["id"]
        for file, body in [("SOUL.md", "公开角色"), ("MEMORY.md", "个人笔记")]:
            call("save_agent_file", agent="main", file=file, previous="", body=body)
        role = call("read_agent_file", agent="main", file="SOUL.md")
        assert Path(role["directory"]).resolve() == (root / "agents/main").resolve()
        key = create("first")["id"]
        t = state(key, "approval")
        assert "公开角色" in t["question"] and "个人笔记" not in t["question"]
        try:
            call("delete", kind="model", id=model)
        except AssertionError as e:
            assert "未结束的看板作业" in str(e)
        else:
            raise AssertionError("deleted model with active tasks")
        assert t["detail"]["tool"] == "write_file"
        other = create("second", key, "clock")
        assert other["state"] == "waiting"
        process.terminate()
        process.wait(timeout=8)
        start()
        decide(state(key, "suspended"), "resume")
        t = state(key, "approval")
        decide(t, "approve")
        try:
            decide(t, "approve")
        except AssertionError as e:
            assert "stale" in str(e)
        else:
            raise AssertionError("stale approval accepted")
        t = state(key, "review")
        assert t["detail"]["artifact"] == "board-result", t
        decide(t, "accept")
        state(key, "accepted")
        t = state(other["id"], "approval")
        assert t["detail"]["tool"] == "clock", t
        decide(t, "approve")
        t = state(other["id"], "review")
        assert t["detail"]["clean"], t
        decide(t, "accept")
        state(other["id"], "accepted")
        peer = call(
            "save_agent", agent={"name": "reviewer", "model": model}
        )["data"]["agents"][-1]["id"]
        call("save_agent_file", agent=peer, file="AGENTS.md", previous="", body="协作")
        addon = call(
            "install", plugin=True, source="xihe:clock", trusted=True, icon=None
        )["data"]["addons"][0]["id"]
        call("toggle", agent=peer, id=addon, enable=True)
        room = call(
            "run_task",
            agent="main",
            model=model,
            plan={
                "text": "check",
                "execute_peers": True,
                "peers": [peer + ":" + model],
            },
        )
        wait(lambda: room not in call("load")["busy"])
        turn = next(x for x in call("load")["data"]["rooms"] if x["id"] == room)[
            "turns"
        ][0]
        assert turn["consulted"][0]["tools"] == ["world_clock"], turn
        assert not turn["tools"]
        third = create("third", key, "sort_lines")["id"]
        decide(state(third, "approval"), "approve")
        t = state(third, "review")
        assert t["detail"]["clean"] and "board-result" in json.dumps(requests[-1]), t
        decide(t, "reject")
        state(third, "rejected")
        call(
            "desk",
            agent="main",
            model=model,
            action={
                "kind": "write",
                "id": "",
                "skill": False,
                "pinned": False,
                "title": "红色星球",
                "body": "太阳系",
            },
        )
        call(
            "desk",
            agent="main",
            model=model,
            action={
                "kind": "intelligence",
                "history": True,
                "embedding": str(port) + "/toy",
                "tool_lora": False,
            },
        )
        room = call("send", agent="main", room="", text="Mars")
        wait(lambda: room not in call("load")["busy"])
        assert "红色星球" in requests[-1]["messages"][0]["content"]
        assert "个人笔记" in requests[-1]["messages"][0]["content"]
        assert "个人笔记".encode() not in (root / "library.sqlite").read_bytes()
        assert not (root / "agents/main/BOOTSTRAP.md").read_text()
        assert "协作" not in str(requests[-2]["input"])
        node_fixture(root, port)
        if os.environ.get("XIHE_TOOL_TEST"):
            tool_training(root, call, model, addon)
        call("background", enabled=False)
        assert process.wait(timeout=12) == 0
        print(
            "PASS runtime, approvals, restart, dependent sandbox jobs, child agent, shutdown"
        )
    finally:
        if process and process.poll() is None:
            process.terminate()
            process.wait(timeout=8)


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory(dir="/tmp") as tmp,
        http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as server,
    ):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        test(Path(tmp), server.server_port)
