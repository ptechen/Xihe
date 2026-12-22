"""Synchronous, local Xihe MCP client. No third-party dependencies."""
import json
import subprocess


class StaleReviewTicket(ValueError):
    """The rollout no longer accepts feedback for this prediction."""


class Xihe:
    def __init__(self, binary="xihe-mcp", *, demo=False, local=None, cluster=None, remote_cluster=None,
                 allow_submit=False, allow_manage=False, allow_monitor=False,
                 allow_cancel=False, allow_retry=False, max_output_tokens=None, session_db=None):
        """Opt in to an isolated demo or a host-selected (port, model) on loopback."""
        if (sum((bool(demo), local is not None, cluster is not None, remote_cluster is not None)) > 1
                or (any((allow_submit, allow_manage, allow_monitor, allow_cancel, allow_retry))
                    and cluster is None and remote_cluster is None)):
            raise ValueError("Choose one runtime")
        args = ["--runtime-demo"] if demo else []
        if cluster is not None or remote_cluster is not None:
            path, capability = cluster if remote_cluster is None else remote_cluster
            args = ["--cluster" if remote_cluster is None else "--remote-cluster", str(path), capability]
            if allow_monitor:
                args.append("--allow-monitor")
            if allow_cancel:
                args.append("--allow-cancel")
            if allow_retry:
                args.append("--allow-retry")
            if allow_manage:
                args.append("--allow-manage")
            if allow_submit:
                args.append("--allow-submit")
        if max_output_tokens is not None and (local is None or type(max_output_tokens) is not int
                                              or not 0 < max_output_tokens <= 4294967295):
            raise ValueError("a positive output budget needs a local model")
        if local is not None:
            port, model = local
            args = ["--local", str(port), model]
            if max_output_tokens is not None:
                args.extend(["--max-output-tokens", str(max_output_tokens)])
        self.session_identity = (list(local) if local else ["demo"], max_output_tokens)
        if session_db is not None:
            if not demo and local is None:
                raise ValueError("session persistence requires a runtime")
            args.extend(["--session-db", str(session_db)])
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
        line = self._child.stdout.readline()
        if not line:
            raise RuntimeError("xihe-mcp closed its output. Check the binary features and launch options.")
        reply = json.loads(line)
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

    def verify_order(self, nodes, proposed):
        """Verify a proposed execution order, correcting only an unambiguous DAG."""
        expected = self.validate(nodes)["order"]
        dependencies = {node["id"]: set(node.get("after", ())) for node in nodes}
        seen = set()
        if isinstance(proposed, (list, tuple)) and len(proposed) == len(expected):
            for step in proposed:
                if (not isinstance(step, str) or step in seen or step not in dependencies
                        or not dependencies[step].issubset(seen)):
                    break
                seen.add(step)
            else:
                return list(proposed)
        # A DAG has a unique order iff every adjacent pair is joined by an edge.
        if any(a not in dependencies[b] for a, b in zip(expected, expected[1:])):
            return None
        return expected

    def simulate(self, nodes):
        """Execute a bounded task graph with an isolated mock worker."""
        return self.call("xihe_simulate", nodes=nodes)

    def metrics(self):
        """Read the snapshot configured by XIHE_METRICS_DIR on the server."""
        return self.call("xihe_metrics")

    def monitor(self, after=0):
        return self.call("xihe_cluster", action="monitor", after=after)

    def events(self, after=0, interval=0.25):
        """Yield events in order and fail visibly when retention has overtaken the cursor."""
        import time
        if interval <= 0:
            raise ValueError("positive interval required")
        while True:
            page = self.monitor(after)
            if page["gap"]:
                raise RuntimeError("event cursor expired")
            yield from page["events"]
            after = page["cursor"]
            if not page["more"]:
                time.sleep(interval)

    def capacity(self):
        return self.call("xihe_cluster", action="capacity")

    def job(self, job_id):
        return self.call("xihe_cluster", action="status", id=job_id)

    def dispatch(self, job_id, prompt):
        return self.call("xihe_cluster", action="submit", id=job_id, prompt=prompt)

    def cancel_job(self, job_id):
        return self.call("xihe_cluster", action="cancel", id=job_id)

    def retry_job(self, job_id, new_id):
        return self.call("xihe_cluster", action="retry", id=job_id, new_id=new_id)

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

    def solve(self, question, *, session, pipeline, verify, frames=8, learn=True, practice=False, study=None, strategies=None):
        """Run an independently judged text task and enqueue approved data for learning."""
        if not callable(verify) or not isinstance(session, str) or not session.strip():
            raise ValueError("session and independent verifier required")
        if type(learn) is not bool or type(frames) is not int or not 1 <= frames <= 32:
            raise ValueError("expected 1-32 frames")
        if type(practice) is not bool:
            raise ValueError("invalid practice setting")
        if practice:
            learn, ticket = False, None
            answer, served = pipeline.probe(session, question) if pipeline is not None else (None, False)
        else:
            answer, ticket = pipeline.predict(session, question) if pipeline is not None else (None, None)
            served = answer is not None or ticket is not None
        task = None
        clean = True
        if not served:
            prompt, arm = (strategies.apply(question) if strategies is not None and not practice
                           else (question, None))
            task = self.submit(prompt)
            try:
                result = self.run(frames)
                if result["task"] != task or result["status"] != "finished":
                    raise RuntimeError("incomplete task")
            except Exception:
                # An exhausted frame budget must not keep this session busy.
                try:
                    self.cancel(task)
                except (ValueError, RuntimeError, OSError):
                    pass
                raise
            answer = result["answer"]
            clean = result.get("clean") is True
        accepted = False if answer is None else verify(question, answer)
        if type(accepted) is not bool:
            raise ValueError("verification must return a boolean")
        accepted = accepted and clean
        if not practice and task is not None:
            self.feedback(task, accepted)
            if strategies is not None and learn:
                strategies.observe(question, arm, accepted)
        if ticket is not None:
            try:
                pipeline.review(ticket, accepted)
            except StaleReviewTicket:
                # Verification may span a rollout change. Keep the result without scoring a new release.
                pass
        captured = False
        if not practice and learn and not accepted and study is not None:
            study.learn_from_failure(question)
        if learn and pipeline is not None:
            captured = pipeline.capture(question, answer, accepted=accepted and clean, online=True)
            pipeline.schedule()
        return dict(answer=answer, accepted=accepted, captured=captured, task=task)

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
