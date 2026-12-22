"""Offline checks for inference-only agent evolution. HTTPS uses an ephemeral loopback CA."""
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from xihe import InconclusiveReview, InferenceError, OnlineModel, VerificationPanel, Xihe
from xihe_routing import ModelRoute, ModelRouter
from xihe_strategy import PromptAuthor, StrategySearch

BINARY = os.environ.get("XIHE_MCP", "target/debug/xihe-mcp")


class OnlineTests(unittest.TestCase):
    def test_configuration_boundaries(self):
        for url in ("http://host.invalid", "https://name@host.invalid", "https://host.invalid?key=1",
                    "https://host.invalid/v1#fragment", "https://host.invalid\\bad", "https://"):
            with self.assertRaises(ValueError):
                OnlineModel("fixed", url)
        with patch.dict(os.environ, {"XIHE_MODEL": "fixed", "OPENAI_MODEL": "other",
                                    "OPENAI_BASE_URL": "https://host.invalid/v1/"}, clear=True):
            config = OnlineModel.from_env()
            self.assertEqual(config, OnlineModel("fixed", "https://host.invalid/v1"))
            with self.assertRaisesRegex(ValueError, "key"):
                Xihe(BINARY, online=config)
            with self.assertRaisesRegex(ValueError, "one runtime"):
                Xihe(BINARY, online=config, demo=True)

    @unittest.skipUnless(os.environ.get("XIHE_TEST_INFERENCE"), "needs openai,persist and openssl")
    def test_https_inference_scoped_recovery_and_billing(self):
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append((self.path, self.headers["Authorization"], body["model"], body["max_tokens"]))
                response = json.dumps(dict(model=body["model"], choices=[
                    dict(message=dict(role="assistant", content="42"), finish_reason="stop")],
                    usage=dict(prompt_tokens=100, completion_tokens=10, total_tokens=110))).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(response)))
                self.end_headers()
                self.wfile.write(response)

        with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Handler) as server, \
                patch.dict(os.environ, TEST_PROVIDER_TOKEN="offline-secret", NO_PROXY="127.0.0.1",
                           no_proxy="127.0.0.1"):
            root = Path(tmp)
            def openssl(*args):
                subprocess.run(["openssl", *args], cwd=root, check=True, capture_output=True)
            openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=Xihe-test-root", "-keyout", "ca.key", "-out", "ca.pem",
                    "-addext", "basicConstraints=critical,CA:TRUE")
            openssl("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost",
                    "-keyout", "server.key", "-out", "server.csr")
            (root / "extensions").write_text("subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n")
            openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
                    "-CAcreateserial", "-out", "server.pem", "-extfile", "extensions", "-days", "1")
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(root / "server.pem", root / "server.key")
            server.socket = context.wrap_socket(server.socket, server_side=True)
            thread = threading.Thread(target=server.serve_forever, args=(0.01,))
            thread.start()
            def client(model):
                config = OnlineModel(model, f"https://127.0.0.1:{server.server_port}/v1",
                                     key_env="TEST_PROVIDER_TOKEN", ca_file=root / "ca.pem")
                return Xihe(BINARY, online=config, session_db=root / "world.db", max_output_tokens=32)
            try:
                slot = "a" * 32
                with client("fixed") as c, closing(ModelRouter(root, "qa", {
                    "hosted": ModelRoute(c, 0.01, input_per_million=2, output_per_million=5)
                }, cost_scale=1)) as router:
                    result = router.solve("private", verify=lambda q, a: a == "42", difficulty=4)
                    self.assertTrue(result["accepted"])
                    self.assertAlmostEqual(result["cost"], 0.00025)
                    self.assertNotIn("offline-secret", repr((c._child.args, c.session_identity, c.tools())))
                    c.runtime("save", slot=slot)
                with client("another") as c:
                    with self.assertRaises(ValueError):
                        c.runtime("restore", slot=slot, sequence=1)
                with client("fixed") as c:
                    self.assertEqual(c.runtime("restore", slot=slot, sequence=1)["learning"]["accepted"], 1)
                self.assertNotIn(b"offline-secret", (root / "world.db").read_bytes())
            finally:
                server.shutdown()
                thread.join()
            self.assertEqual(requests, [("/v1/chat/completions", "Bearer offline-secret", "fixed", 32)])


class StrategyTests(unittest.TestCase):
    def test_generated_candidate_needs_approval_fresh_cases_and_live_success(self):
        author = Mock(side_effect=["unapproved text", "Try the inverse.", "Check twice."])
        approve = lambda hint: hint in ("Try the inverse.", "Check twice.")
        cases = iter([("hidden-1", "label"), ("hidden-2", "label")])
        with tempfile.TemporaryDirectory() as root:
            with closing(StrategySearch(root, [], minimum=1, budget=3, author=author, approve=approve,
                                        validation_source=lambda: cases,
                                        infer=lambda p: "label" if p.startswith("Check twice.") else "wrong")) as s:
                self.assertEqual(s.observe("live-secret", "[]", False), ["rejected","rejected","promoted"])
                self.assertEqual(s.apply("next")[0], "Check twice.\nnext")
                self.assertNotIn("unapproved text", str(list(s.db.iterdump())))
                for private in ("hidden-", "live-secret", "label"):
                    self.assertNotIn(private, repr(author.call_args_list))
            with closing(StrategySearch(root, [], minimum=1, budget=3, author=author, approve=lambda h: False)) as s:
                with self.assertRaisesRegex(ValueError, "authorized"):
                    s.apply("unapproved")
            with closing(StrategySearch(root, [], minimum=1, budget=3, author=author, approve=approve)) as s:
                _, arm = s.apply("next")
                s.observe("next", arm, False)
                self.assertEqual(s.apply("after")[0], "after")
                self.assertEqual(s.experiment([], Mock()), "idle")
                self.assertEqual(author.call_count, 3)

    def test_author_uses_an_isolated_session_and_never_rewards_a_regression(self):
        with Xihe(BINARY, demo=True) as client, tempfile.TemporaryDirectory() as root, closing(StrategySearch(
                root, [], author=PromptAuthor(client, "qa"), approve=lambda h: h == "ok",
                minimum=2, floor=0.5, budget=1)) as s:
            s.observe("private", "[]", False)
            verdict = s.experiment([("a", "correct"), ("b", "correct")],
                                   lambda p: "correct" if p in ("a", "ok\nb") else "incorrect")
            self.assertEqual(verdict, "rejected")
            self.assertEqual(s.apply("live")[0], "live")
            self.assertEqual(client.runtime()["learning"]["reviewed"], 0)


class ReviewTests(unittest.TestCase):
    @patch("xihe_autonomy.fetch", return_value="42")
    def test_study_does_not_learn_from_a_split_decision(self, fetch):
        from xihe_autonomy import StudyLoop, Topic
        panel = VerificationPanel(dict(a=lambda q,a: True, b=lambda q,a: False))
        topic = Topic("q", ("https://a.invalid", "https://b.invalid"))
        with tempfile.TemporaryDirectory() as tmp, Xihe(BINARY, demo=True) as client, closing(
                StudyLoop(tmp, "qa", {"a":topic, "b":topic}, lambda n,x:x, panel, budget=2)) as study:
            self.assertEqual(study.tick(client=client), "inconclusive")
            fetch.assert_not_called()
            self.assertEqual(study.tick(), "inconclusive")
            self.assertEqual(study.db.execute("SELECT SUM(misses) FROM agenda").fetchone()[0], 0)
            self.assertIsNone(study.recall("b"))

    def test_majority_veto_abstentions_and_duplicate_verifiers(self):
        yes, agree, no = lambda q,a: True, lambda q,a: True, lambda q,a: False
        checks = dict(first=yes, second=agree, third=no)
        self.assertTrue(VerificationPanel(checks)("q", "a"))
        self.assertFalse(VerificationPanel(checks, required=["third"])("q", "a"))
        with self.assertRaises(ValueError):
            VerificationPanel(dict(first=yes, second=yes))
        with self.assertRaises(ValueError):
            VerificationPanel(checks, quorum=1)
        with self.assertRaises(InconclusiveReview) as caught:
            VerificationPanel(dict(first=yes, second=lambda q,a: 1, third=no))("q","a")
        self.assertEqual(caught.exception.votes, dict(first=True, second=None, third=False))

    def test_no_feedback_on_uncertain_votes(self):
        panel = VerificationPanel(dict(a=lambda q,a: True, b=Mock(side_effect=OSError("secret"))))
        study, strategies, pipeline = Mock(), Mock(), Mock()
        strategies.apply.return_value = "test", "[]"
        with Xihe(BINARY, demo=True) as client:
            with self.assertRaises(InconclusiveReview):
                client.solve("test", verify=panel, study=study, strategies=strategies)
            self.assertEqual(client.runtime()["learning"]["reviewed"], 0)
            strategies.observe.assert_not_called()
            study.learn_from_failure.assert_not_called()
            pipeline.predict.return_value = "candidate", "ticket"
            with self.assertRaises(InconclusiveReview):
                client.solve("test", session="s", verify=panel, pipeline=pipeline)
            pipeline.discard_review.assert_called_once_with("ticket")
            pipeline.review.assert_not_called()
            pipeline.schedule.assert_not_called()
            pipeline.capture.assert_not_called()


class RoutingTests(unittest.TestCase):
    def test_adaptation_cost_latency_difficulty_and_recovery(self):
        with tempfile.TemporaryDirectory() as tmp, Xihe(BINARY, demo=True) as a, Xihe(BINARY, demo=True) as b:
            routes = {"fast": ModelRoute(a, 0.01, quality=0.7, seconds=1),
                      "deep": ModelRoute(b, 0.21, quality=0.9, seconds=2)}
            def router():
                return closing(ModelRouter(tmp, "qa", routes, cost_scale=1, seconds_scale=10,
                                           classify=lambda q: 1, exploration=0))
            with router() as r:
                with self.assertRaisesRegex(ValueError, "ceiling"):
                    r.solve("q", verify=lambda q,a: True, max_cost=0)
                with patch("xihe_routing.time.monotonic", side_effect=[0.0, 5.0]):
                    result = r.solve("private task", verify=lambda q,a: False)
                self.assertEqual((result["route"], result["seconds"]), ("fast", 5))
                self.assertEqual(r.solve("next", verify=lambda q,a: True)["route"], "deep")
                self.assertNotIn("private task", str(list(r.db.iterdump())))
            with router() as r:
                self.assertEqual(r.scores(1)["fast"]["attempts"], 1)
                self.assertEqual(r.solve("hard", difficulty=5, verify=lambda q,a: True)["route"], "deep")
                result = r.solve("limited", difficulty=5, max_cost=0.1, verify=lambda q,a: True, practice=True)
                self.assertEqual(result["route"], "fast")
                self.assertEqual(r.scores(5)["fast"]["attempts"], 0)
                with self.assertRaises(InconclusiveReview):
                    r.solve("split", verify=VerificationPanel(dict(a=lambda q,a: True, b=lambda q,a: False)))
                self.assertEqual(r.scores(1)["deep"]["attempts"], 1)
            b.session_identity = (["online", "https://example.invalid", "replacement"], None)
            with router() as r:
                self.assertEqual(r.scores(1)["deep"]["attempts"], 0)

    def test_timeout_counts_once_and_does_not_replay_on_another_model(self):
        with tempfile.TemporaryDirectory() as tmp, Xihe(BINARY, demo=True) as a, Xihe(BINARY, demo=True) as b, \
                closing(ModelRouter(tmp, "qa", {"a": ModelRoute(a, 0), "b": ModelRoute(b, 0)},
                                    cost_scale=1)) as router:
            with patch.object(a, "run", return_value=dict(task=1, status="running")):
                with self.assertRaises(InferenceError):
                    router.solve("timeout", difficulty=3, verify=lambda q,a: True)
            self.assertEqual(router.scores(3)["a"]["attempts"], 1)
            self.assertIsNone(b.runtime()["task"])
            self.assertEqual(router.solve("new", difficulty=3, verify=lambda q,a: True)["route"], "b")


if __name__ == "__main__":
    unittest.main()
