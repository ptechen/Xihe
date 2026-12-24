"""Xihe SSH node for macOS, Linux and Android Termux. Only stdin is untrusted."""

import json
import os
import platform
import stat
import sys
from pathlib import Path
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def read_file(path, size):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as data:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("regular files only")
        value = data.read(size + 1)
        if len(value) > size:
            raise ValueError("too large")
        return value.decode()


def respond(request, directory):
    action = request["action"]
    if action == "status":
        return {"system": platform.system(), "architecture": platform.machine()}
    if action == "note":
        return read_file(directory / "shared.txt", 12000)
    if action != "ask":
        raise ValueError("unknown operation")
    question = request["question"]
    config = json.loads(read_file(directory / "model.json", 2048))
    port = int(config["port"])
    if (
        not 0 < port < 65536
        or not isinstance(question, str)
        or not 1 <= len(question) <= 4000
    ):
        raise ValueError("invalid inputs")
    payload = {
        "model": config["model"],
        "messages": [{"role": "user", "content": question}],
        "stream": False,
        "max_tokens": 1024,
    }
    client = build_opener(ProxyHandler({}), NoRedirect())
    req = Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
    )
    with client.open(req, timeout=50) as response:
        choice = json.loads(response.read(256 * 1024))["choices"][0]
    if choice.get("finish_reason") != "stop" or choice["message"].get("tool_calls"):
        raise ValueError("incomplete response")
    return choice["message"]["content"][:8000]


if __name__ == "__main__":
    try:
        data = json.loads(sys.stdin.buffer.read(32768))
        print(
            json.dumps(
                {"result": respond(data, Path(__file__).parent)}, ensure_ascii=False
            )
        )
    except (OSError, ValueError, IndexError, KeyError, TypeError):
        print('{"error":"request unavailable"}')
