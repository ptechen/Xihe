"""Stdio fixture shared by the local evaluation and deployment checks."""
import json
import subprocess


class McpProbe:
    def __init__(self, binary, *args, max_output_tokens=None):
        if max_output_tokens is not None:
            args = (*args, "--max-output-tokens", str(max_output_tokens))
        self._child = subprocess.Popen(
            [binary, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8"
        )
        self._id = 0
        try:
            info = self._request("initialize", {
                "protocolVersion": "2025-06-18",
                "clientInfo": {"name": "xihe-checks", "version": "0.1"},
                "capabilities": {}
            })
            if info["protocolVersion"] != "2025-06-18":
                raise RuntimeError("Unsupported MCP revision")
            self._request("notifications/initialized", {}, notify=True)
        except BaseException:
            self.close()
            raise

    def _request(self, method, params, notify=False):
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notify:
            self._id += 1
            msg["id"] = self._id
        self._child.stdin.write(json.dumps(msg, ensure_ascii=False) + "\n")
        self._child.stdin.flush()
        if notify:
            return
        line = self._child.stdout.readline()
        if not line:
            raise RuntimeError("xihe-mcp closed its output. Check the binary features and launch options.")
        reply = json.loads(line)
        if reply.get("id") != self._id or "error" in reply:
            raise RuntimeError(reply.get("error", "Unexpected response ID"))
        return reply["result"]

    def call(self, name, **arguments):
        result = self._request("tools/call", {"name": name, "arguments": arguments})
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise ValueError(text)
        return json.loads(text)

    def submit(self, question):
        return self.call("xihe_runtime", action="submit", question=question)["task"]

    def run(self):
        return self.call("xihe_runtime", action="run", frames=8)

    def feedback(self, task, accepted):
        return self.call("xihe_runtime", action="feedback", task=task, accepted=accepted)

    def reset(self):
        return self.call("xihe_runtime", action="reset")

    def close(self):
        try:
            self._child.stdin.close()
        finally:
            try:
                self._child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self._child.kill()
                self._child.wait()
            self._child.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
