"""Offline studio checks. All I/O targets temporary studios or loopback only."""
import base64
import http.server
import io
import json
import os
from pathlib import Path
import tempfile
import threading
import zipfile

from remote_jobs import Model, studio, until

queries = []
prompts = []


class Search(Model):
    def do_GET(self):
        queries.append(self.path)
        self.send_response(200)
        if self.path == "/page":
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<body><p id='summary'>browser-proof</p></body>")
            return
        self.end_headers()
        self.wfile.write(b'{"title":"local index", "count":7}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        prompts.append(json.dumps(body))
        message = {"role": "assistant", "content": "seven"}
        if any(t["function"]["name"] == "web_search" for t in body.get("tools", [])):
            if not any(m["role"] == "tool" for m in body["messages"]):
                message.update(content="", tool_calls=[{
                    "id": "test", "type": "function",
                    "function": {"name": "web_search", "arguments": '{"query":"hello"}'}
                }])
        if any(t["function"]["name"] == "read_page" for t in body.get("tools", [])):
            if not any(m["role"] == "tool" for m in body["messages"]):
                message.update(content="", tool_calls=[{
                    "id": "read", "type": "function",
                    "function": {"name": "read_page", "arguments": "{}"}
                }])
        reason = "tool_calls" if message.get("tool_calls") else "stop"
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps({"model": "mock", "choices": [
            {"index": 0, "message": message, "finish_reason": reason}
        ]}).encode())


def test(call, base):
    for name, xml in [("notes.docx", "word/document.xml"),
                      ("deck.pptx", "ppt/slides/slide1.xml")]:
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr(xml, "<w:p><w:t>Demo &amp; test</w:t></w:p>")
            if name == "deck.pptx":
                rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                archive.writestr("ppt/presentation.xml",
                    f'<p:presentation xmlns:p="urn:ppt" xmlns:r="{rel}"><p:sldIdLst>'
                    '<p:sldId id="300" r:id="last"/><p:sldId id="256" r:id="first"/>'
                    '</p:sldIdLst></p:presentation>')
                archive.writestr("ppt/_rels/presentation.xml.rels",
                    f'<Relationships><Relationship Id="first" Type="{rel}/slide" Target="slides/slide1.xml"/>'
                    f'<Relationship Id="last" Type="{rel}/slide" Target="/ppt/slides/slide9.xml"/></Relationships>')
                archive.writestr("ppt/slides/slide9.xml", "<a:t>Intro</a:t>")
                archive.writestr("ppt/slides/slide2.xml", "<a:t>orphan</a:t>")
        text = call("extract_document", name=name,
                    data=base64.b64encode(data.getvalue()).decode())
        assert "Demo & test" in text
        if name == "deck.pptx":
            assert text.startswith("[slide 1]\nIntro") and "[slide 2]\nDemo" in text
            assert "orphan" not in text

    config = {"base": base + "/v1", "name": "mock"}
    model = call("save_model", model=config, key="")["data"]["models"][0]["id"]
    call("desk", agent="main", model=model, action={
        "kind": "connect", "connections": {"search": base + "/index"}
    })

    def board(kind="list", **values):
        return call("board", model=model, action={"kind": kind, **values})["tasks"]

    def pending(state):
        return until(lambda: next((r for r in board() if r["state"] == state), None))

    board("create", agent="main", question="lookup", profile="search", source="", after="",
          rule="contains", expected="sev\nven")
    task = pending("approval")
    assert task["detail"]["tool"] == "web_search" and queries == []
    assert task["detail"]["network"] == {"url": base + "/index"}
    data = call("save_model", model={**config, "name": "other"}, key="")["data"]
    other = next(m["id"] for m in data["models"] if m["id"] != model)
    inbox = call("board", model=other, action={"kind": "inbox"})
    assert any(r["id"] == task["id"] and r["origin_model"] == model for r in inbox["tasks"])
    assert not call("board", model=other, action={"kind": "list"})["tasks"]
    board("decide", id=task["id"], revision=task["revision"], decision="approve")
    task = pending("review")
    assert task["detail"]["check"]["passed"]
    assert queries == ["/index?q=hello"] and task["detail"]["clean"], task
    board("decide", id=task["id"], revision=task["revision"], decision="accept")
    pending("accepted")
    assert len(queries) == 1
    # Establish a suggestion, observe two independent rejections, then verify recovery.
    for index in range(2, 12):
        reject = index in (3, 6)
        expected = "hidden-no-leak" if reject else "seven"
        board("create", agent="main", question="lookup", profile="search", source="",
              after="", rule="exact", expected=expected)
        task = pending("approval")
        key = task["id"]
        board("decide", id=key, revision=task["revision"], decision="approve")
        task = pending("review")
        detail = task["detail"]
        assert detail["check"]["passed"] != reject
        assert bool(detail.get("advice")) == (index in (3, 6, 11)), (index, detail)
        assert bool(detail.get("suggestions_paused")) == (7 <= index <= 10), index
        if reject:
            try:
                board("decide", id=key, revision=task["revision"], decision="accept")
            except AssertionError as error:
                assert "invalid state" in str(error), error
            else:
                raise AssertionError("Failed reference accepted")
        board("decide", id=key, revision=task["revision"],
              decision="reject" if reject else "accept")
        until(lambda: any(r["id"] == key and r["state"] in ("accepted","rejected")
                          for r in board()))
    report = call("growth", model=model)
    assert report["windows"][0]["reviewed"] == 11
    assert report["windows"][0]["matched"] == 9
    assert report["groups"][1]["reviewed"] == 3
    assert report["groups"][0]["paused"] == 4
    assert len(queries) == 11
    assert all("hidden-no-leak" not in body for body in prompts)
    print("PASS office inputs, search approval, private grading, growth and recovery")

    if os.environ.get("XIHE_CHROME"):
        call("desk", agent="main", model=model, action={
            "kind": "connect",
            "connections": {"page": base + "/page",
                            "steps": json.dumps([{"op":"read","selector":"#summary"}])}
        })
        board("create", agent="main", question="page", profile="browser", source="", after="")
        task = pending("approval")
        assert task["detail"]["tool"] == "read_page" and "/page" not in queries
        assert task["detail"]["network"] == {
            "url": base + "/page", "actions": [{"op": "read", "selector": "#summary"}]
        }
        board("decide", id=task["id"], revision=task["revision"], decision="approve")
        task = pending("review")
        assert task["detail"]["clean"] and "browser-proof" in prompts[-1], task
        board("decide", id=task["id"], revision=task["revision"], decision="accept")
        until(lambda: any(r["id"] == task["id"] and r["state"] == "accepted" for r in board()))
        assert queries.count("/page") == 1, queries
        print("PASS browser board approval and isolated page read")


if __name__ == "__main__":
    with (tempfile.TemporaryDirectory(dir="/tmp") as root,
          http.server.ThreadingHTTPServer(("127.0.0.1", 0), Search) as server,
          studio(Path(root) / "studio") as run):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        test(run, f"http://127.0.0.1:{server.server_port}")
