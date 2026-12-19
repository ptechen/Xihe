"""Synchronous, local Xihe MCP client. No third-party dependencies."""
import json
import subprocess


class Xihe:
    def __init__(self, binary="xihe-mcp", *, demo=False, local=None):
        """Opt in to an isolated demo or a host-selected (port, model) on loopback."""
        if demo and local is not None:
            raise ValueError("Choose one runtime")
        args = ["--runtime-demo"] if demo else []
        if local is not None:
            port, model = local
            args = ["--local", str(port), model]
        self._child = subprocess.Popen(
            [binary, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8"
        )
        self._id = 0
        try:
            info = self._request("initialize", {
                "protocolVersion": "2025-06-18",
                "clientInfo": {"name": "xihe-python", "version": "0.1"},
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
        reply = json.loads(self._child.stdout.readline())
        if reply.get("id") != self._id or "error" in reply:
            raise RuntimeError(reply.get("error", "Unexpected response ID"))
        return reply["result"]

    def tools(self):
        return self._request("tools/list", {})["tools"]

    def call(self, name, **arguments):
        result = self._request("tools/call", {"name": name, "arguments": arguments})
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise ValueError(text)
        return json.loads(text)

    def plan(self, target, offers):
        return self.call("xihe_plan", target=target, offers=offers)["steps"]

    def validate(self, nodes):
        return self.call("xihe_validate_graph", nodes=nodes)

    def simulate(self, nodes):
        """Execute a bounded task graph with an isolated mock worker."""
        return self.call("xihe_simulate", nodes=nodes)

    def metrics(self):
        """Read the snapshot configured by XIHE_METRICS_DIR on the server."""
        return self.call("xihe_metrics")

    def runtime(self, action="status", **params):
        return self.call("xihe_runtime", action=action, **params)

    def submit(self, question):
        return self.runtime("submit", question=question)["task"]

    def run(self, frames=8):
        return self.runtime("run", frames=frames)

    def cancel(self, task):
        return self.runtime("cancel", task=task)

    def feedback(self, task, accepted):
        return self.runtime("feedback", task=task, accepted=accepted)

    def rollback(self):
        return self.runtime("rollback")

    def reset(self):
        return self.runtime("reset")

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
