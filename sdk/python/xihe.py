"""Synchronous Xihe MCP client. No third-party dependencies."""
from dataclasses import dataclass
import json
import os
import subprocess
from urllib.parse import urlsplit


@dataclass(frozen=True)
class OnlineModel:
    """Host-selected OpenAI-compatible endpoint. Only the key's environment name is retained."""
    model: str
    base_url: str = "https://api.openai.com/v1"
    key_env: str = "OPENAI_API_KEY"
    ca_file: str = None

    def __post_init__(self):
        url = urlsplit(self.base_url)
        if (url.scheme != "https" or not url.hostname or url.port == 0
                or any(c in self.base_url for c in "@?#\\")
                or any(c.isspace() or not c.isprintable() for c in self.base_url)
                or not self.model.strip() or self.model != self.model.strip()
                or len(self.model) > 128 or not self.model.isprintable()
                or not self.key_env.isidentifier()):
            raise ValueError("invalid online model configuration")
        object.__setattr__(self, "base_url", self.base_url.rstrip("/"))

    @classmethod
    def from_env(cls):
        """Use the same names, precedence and defaults as Rust OpenAiConfig."""
        url = os.environ.get("XIHE_OPENAI_BASE_URL", os.environ.get("OPENAI_BASE_URL", "")).strip()
        model = os.environ.get("XIHE_MODEL", os.environ.get("OPENAI_MODEL", "")).strip()
        return cls(model or "gpt-4o-mini", url or cls.base_url, ca_file=os.environ.get("XIHE_ONLINE_CA_FILE"))

    def _environment(self):
        env = os.environ.copy()
        token = env.get(self.key_env, "").strip()
        if not token or not token.isascii() or not token.isprintable():
            raise ValueError("missing or invalid online model key")
        env.update(XIHE_OPENAI_BASE_URL=self.base_url, XIHE_MODEL=self.model, OPENAI_API_KEY=token)
        env.pop("XIHE_ONLINE_CA_FILE", None)
        if self.ca_file:
            env["XIHE_ONLINE_CA_FILE"] = os.fspath(self.ca_file)
        return env


class StaleReviewTicket(ValueError):
    """The rollout no longer accepts feedback for this prediction."""


class InferenceError(RuntimeError):
    """An agent task could not finish within the runtime limits."""


class InconclusiveReview(RuntimeError):
    """No independent quorum. No feedback, adaptation or routing credit was issued."""

    def __init__(self, votes):
        super().__init__("inconclusive verification")
        self.votes = votes


class VerificationPanel:
    """Named independent checks. Errors, absent votes and non-booleans count as abstentions."""

    def __init__(self, checks, *, quorum=None, required=()):
        self.checks = tuple(checks.items())
        self.required = frozenset(required)
        count = len(self.checks)
        self.quorum = count // 2 + 1 if quorum is None else quorum
        identities = {(id(getattr(check, "__self__", None)), id(getattr(check, "__func__", check)))
                      for _, check in self.checks}
        if (count < 2 or len(identities) != count or not self.required.issubset(checks)
                or type(self.quorum) is not int or not count // 2 < self.quorum <= count
                or any(not isinstance(k, str) or not k.strip() or not callable(v) for k, v in self.checks)):
            raise ValueError("expected distinct checks, known required checks and a strict majority")

    def __call__(self, question, answer):
        votes = {}
        for name, check in self.checks:
            try:
                vote = check(question, answer)
            except Exception:
                vote = None
            votes[name] = vote if type(vote) is bool else None
        if any(votes[name] is False for name in self.required) or list(votes.values()).count(False) >= self.quorum:
            return False
        if all(votes[name] is True for name in self.required) and list(votes.values()).count(True) >= self.quorum:
            return True
        raise InconclusiveReview(votes)


class Xihe:
    def __init__(self, binary="xihe-mcp", *, demo=False, local=None, online=None, cluster=None, remote_cluster=None,
                 allow_submit=False, allow_manage=False, allow_monitor=False,
                 allow_cancel=False, allow_retry=False, max_output_tokens=None, session_db=None):
        """Opt in to an isolated demo, loopback model, hosted model or cluster."""
        if (sum((bool(demo), local is not None, online is not None, cluster is not None, remote_cluster is not None)) > 1
                or (any((allow_submit, allow_manage, allow_monitor, allow_cancel, allow_retry))
                    and cluster is None and remote_cluster is None)):
            raise ValueError("Choose one runtime")
        args = ["--runtime-demo"] if demo else []
        env = None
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
        identity = list(local) if local else ["demo"]
        if local is not None:
            port, model = local
            args = ["--local", str(port), model]
        if online is not None:
            if not isinstance(online, OnlineModel):
                raise ValueError("expected OnlineModel")
            args = ["--online"]
            env = online._environment()
            identity = ["online", online.base_url, online.model]
        if max_output_tokens is not None:
            if ((local is None and online is None) or type(max_output_tokens) is not int
                    or not 0 < max_output_tokens <= 4294967295):
                raise ValueError("a positive output budget needs a local or online model")
            args.extend(["--max-output-tokens", str(max_output_tokens)])
        self.session_identity = (identity, max_output_tokens)
        if session_db is not None:
            if not demo and local is None and online is None:
                raise ValueError("session persistence requires a runtime")
            args.extend(["--session-db", str(session_db)])
        self._child = subprocess.Popen(
            [binary, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8", env=env
        )
        self._id = 0
        self.last_usage = {}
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

    def submit(self, question, *, prefix=""):
        """Apply an optional user-message prefix for this task only."""
        if prefix:
            return self.runtime("submit", question=question, prefix=prefix)["task"]
        return self.runtime("submit", question=question)["task"]

    def run(self, frames=8):
        return self.runtime("run", frames=frames)

    def cancel(self, task):
        return self.runtime("cancel", task=task)

    def feedback(self, task, accepted):
        return self.runtime("feedback", task=task, accepted=accepted)

    def solve(self, question, *, verify, session=None, pipeline=None, frames=8, learn=True,
              practice=False, study=None, strategies=None):
        """Review an agent task. Only an explicit model pipeline can serve adapters or train."""
        if not callable(verify):
            raise ValueError("independent verifier required")
        if (pipeline is not None or session is not None) and (not isinstance(session, str) or not session.strip()):
            raise ValueError("model routing requires a nonempty session")
        if type(learn) is not bool or type(frames) is not int or not 1 <= frames <= 32:
            raise ValueError("expected 1-32 frames")
        if type(practice) is not bool:
            raise ValueError("invalid practice setting")
        learn = learn and not practice
        self.last_usage = {}
        answer, ticket, served = None, None, False
        if pipeline is not None:
            if practice:
                answer, served = pipeline.probe(session, question)
            elif callable(getattr(type(pipeline), "predict_routed", None)):
                answer, ticket, served = pipeline.predict_routed(session, question)
            else:
                # Legacy adapters use a pair and reserve (None, None) for a routing miss.
                answer, ticket = pipeline.predict(session, question)
                served = answer is not None or ticket is not None
        task = None
        clean = True
        if not served:
            prefix, arm = "", None
            if strategies is not None and not practice:
                prompt, arm = strategies.apply(question)
                if not question or not prompt.endswith(question):
                    raise ValueError("a strategy may only prefix the original question")
                prefix = prompt[:-len(question)]
            task = self.submit(question, prefix=prefix) if prefix else self.submit(question)
            try:
                result = self.run(frames)
                self.last_usage = result.get("usage", {})
                if result["task"] != task or result["status"] != "finished":
                    raise InferenceError("incomplete task")
            except Exception:
                # An exhausted frame budget must not keep this session busy.
                try:
                    self.cancel(task)
                except (ValueError, RuntimeError, OSError):
                    pass
                raise
            answer = result["answer"]
            clean = result.get("clean") is True
        try:
            verdict = None if answer is None else verify(question, answer)
            if answer is not None and type(verdict) is not bool:
                raise ValueError("verification must return a boolean")
        except Exception:
            if ticket is not None and callable(getattr(pipeline, "discard_review", None)):
                pipeline.discard_review(ticket)
            raise
        accepted = verdict is True and clean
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
        if learn and verdict is False and study is not None:
            study.learn_from_failure(question)
        if learn and pipeline is not None:
            captured = pipeline.capture(question, answer, accepted=accepted, online=True)
            pipeline.schedule()
        return dict(answer=answer, accepted=accepted, captured=captured, task=task)

    def rollback(self):
        """Revert the agent's active tool strategy. Model releases use pipeline.rollback()."""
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
