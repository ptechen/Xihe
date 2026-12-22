"""Run after cargo build -p xihe-ecs-agent --bin xihe-mcp."""
import os
import unittest
from xihe import Xihe


class TestXihe(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("XIHE_TEST_INFERENCE"), "requires openai and persist features")
    def test_rolled_back_prompt_does_not_survive_practice_or_restore(self):
        import json
        import threading
        from contextlib import closing
        from http.server import BaseHTTPRequestHandler, HTTPServer
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from xihe_strategy import StrategySearch

        requests = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append(data["messages"])
                body = json.dumps(dict(model=data["model"], choices=[
                    dict(message=dict(role="assistant", content="ok"), finish_reason="stop")])).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        with TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Provider) as server, \
                patch.dict(os.environ, XIHE_LOCAL_TOKEN="offline-test"), \
                closing(StrategySearch(tmp, ["withdrawn hint"], minimum=1)) as search:
            search.observe("seed", "[]", False)
            self.assertEqual(search.experiment([("held", "yes")],
                             lambda p: "yes" if p.startswith("withdrawn hint\n") else "no"), "promoted")
            def session():
                return Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"),
                            local=(server.server_port, "fixed"), session_db=Path(tmp)/"world.db")

            thread = threading.Thread(target=server.serve_forever, args=(0.01,))
            thread.start()
            try:
                with session() as client:
                    with self.assertRaises(ValueError):
                        client.submit("x" * 8192, prefix="y")
                    client.solve("original", verify=lambda q,a: False, strategies=search)
                    self.assertEqual(search.apply("baseline")[0], "baseline")
                    slot = "b" * 32
                    saved = client.runtime("save", slot=slot)
                    client.solve("baseline", verify=lambda q,a: True, strategies=search)
                    client.solve("practice", verify=lambda q,a: True, strategies=search, practice=True)
                with session() as client:
                    client.runtime("restore", slot=slot, sequence=saved["sequence"])
                    client.solve("restored", verify=lambda q,a: True, strategies=search)
            finally:
                server.shutdown()
                thread.join()
        self.assertEqual(len(requests), 4)
        self.assertEqual(requests[0][-1]["role"], "user")
        self.assertEqual(requests[0][-1]["content"], "withdrawn hint\noriginal")
        for messages in requests[1:]:
            self.assertNotIn("withdrawn hint", repr(messages))
            self.assertIn("original", [m["content"] for m in messages if m["role"] == "user"])

    def test_topic_discovery_requires_an_explicit_rejection(self):
        from unittest.mock import Mock
        client = Xihe.__new__(Xihe)
        pipeline, study, verify = Mock(), Mock(), Mock(return_value=True)
        pipeline.predict.return_value = None, "ticket"
        result = client.solve("truncated", session="s", pipeline=pipeline, verify=verify, study=study)
        self.assertFalse(result["accepted"])
        verify.assert_not_called()
        pipeline.review.assert_called_once_with("ticket", False)
        study.learn_from_failure.assert_not_called()
        client.submit, client.feedback = Mock(return_value=1), Mock()
        client.run = Mock(return_value=dict(status="finished", task=1, answer="ok", clean=False))
        client.solve("tool denied", verify=verify, study=study)
        client.feedback.assert_called_once_with(1, False)
        study.learn_from_failure.assert_not_called()
        client.run.return_value["clean"] = True
        verify.return_value = False
        client.solve("incorrect", verify=verify, study=study)
        study.learn_from_failure.assert_called_once_with("incorrect")

    def test_agent_evolves_without_a_model_pipeline(self):
        from tempfile import TemporaryDirectory
        from contextlib import closing
        from xihe_strategy import StrategySearch

        with TemporaryDirectory() as root, closing(StrategySearch(
                root, ["check"], minimum=1, validation_source=lambda: [("held", "yes")],
                infer=lambda prompt: "yes" if prompt.startswith("check\n") else "no")) as search:
            with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"), demo=True) as client:
                result = client.solve("first", verify=lambda q, a: False, strategies=search)
                self.assertFalse(result["accepted"] or result["captured"])
                self.assertEqual(search.apply("next")[0], "check\nnext")
                result = client.solve("next", verify=lambda q, a: (q, a) == ("next", "ok"), strategies=search)
                self.assertTrue(result["accepted"])
                self.assertFalse(result["captured"])
                self.assertEqual(client.runtime()["learning"]["reviewed"], 2)
                client.solve("probe", verify=lambda q, a: False, practice=True, strategies=search)
                self.assertEqual(client.runtime()["learning"]["reviewed"], 2)
                with self.assertRaisesRegex(ValueError, "session"):
                    client.solve("missing session", verify=lambda q, a: True, pipeline=object())

    @unittest.skipUnless(os.environ.get("XIHE_TEST_INFERENCE"), "requires openai and persist features")
    def test_agent_recovery_with_an_inference_only_provider(self):
        import json
        import threading
        from contextlib import closing
        from http.server import BaseHTTPRequestHandler, HTTPServer
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from xihe_autonomy import StudyLoop, Topic
        import xihe_recovery

        requests = []

        class Provider(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                prompt = data["messages"][0]["content"]
                requests.append((self.path, data["model"], prompt))
                answer = "42" if "Verify the result" in prompt else "wrong"
                body = json.dumps(dict(model=data["model"], choices=[
                    dict(message=dict(role="assistant", content=answer), finish_reason="stop")])).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        with TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Provider) as server, \
                patch.dict(os.environ, XIHE_LOCAL_TOKEN="offline-test"):
            thread = threading.Thread(target=server.serve_forever, args=(0.01,))
            thread.start()

            def session(model="fixed"):
                return Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"),
                            local=(server.server_port, model), session_db=Path(tmp)/"world.db")

            def campaign():
                topic = Topic("practice", ("https://one.example", "https://two.example"))
                return closing(StudyLoop(tmp, "qa", {"item": topic}, lambda name, s: s,
                                         lambda q, a: a == "42", budget=2))

            try:
                with campaign() as study, session() as client:
                    result = client.solve("private task", verify=study.verify)
                    self.assertFalse(result["accepted"])
                    xihe_recovery.save(client, study)
                    study.pause()
                with campaign() as study, session("other") as changed:
                    with self.assertRaisesRegex(ValueError, "stale"):
                        xihe_recovery.restore(changed, study)
                with campaign() as study, session() as client:
                    state = xihe_recovery.restore(client, study)
                    self.assertEqual(state["learning"]["reviewed"], 1)
                    self.assertTrue(study._paused())
                    result = client.solve("another task", verify=study.verify)
                    self.assertTrue(result["accepted"])
                    self.assertFalse(result["captured"])
                    self.assertEqual(client.runtime()["learning"]["reviewed"], 2)
                    self.assertNotIn("private task", str(list(study.db.iterdump())))
                    self.assertFalse((Path(tmp)/"pipeline.db").exists())
            finally:
                server.shutdown()
                thread.join()
        self.assertEqual([(path, model) for path, model, _ in requests],
                         [("/v1/chat/completions", "fixed")] * 2)
        self.assertNotIn("Verify the result", requests[0][2])
        self.assertIn("Verify the result", requests[1][2])

    def test_only_expired_reviews_are_skipped(self):
        from unittest.mock import Mock
        from xihe import StaleReviewTicket
        client = Xihe.__new__(Xihe)
        pipeline = Mock()
        pipeline.predict.return_value = "answer", "ticket"
        pipeline.review.side_effect = [StaleReviewTicket(), ValueError("write failed")]
        pipeline.capture.return_value = True
        result = client.solve("q", session="s", pipeline=pipeline, verify=lambda q, a: True)
        self.assertTrue(result["accepted"] and result["captured"])
        with self.assertRaisesRegex(ValueError, "write failed"):
            client.solve("q", session="s", pipeline=pipeline, verify=lambda q, a: True)
        pipeline.capture.assert_called_once_with("q", "answer", accepted=True, online=True)
        pipeline.schedule.assert_called_once()

    def test_closed_server_fails_clearly(self):
        from unittest.mock import Mock
        client = Xihe.__new__(Xihe)
        client._child = Mock()
        client._id = 0
        client._child.stdout.readline.return_value = ""
        with self.assertRaisesRegex(RuntimeError, "binary features"):
            client.tools()

    def test_review_to_training(self):
        from unittest.mock import Mock, patch
        pipeline = Mock()
        pipeline.predict.return_value = None, None
        with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"), demo=True) as c:
            with patch.object(c, "run", return_value=dict(task=1, status="running")):
                with self.assertRaisesRegex(RuntimeError, "incomplete"):
                    c.solve("test", session="s", pipeline=pipeline, verify=lambda q,a: True)
            pipeline.capture.assert_not_called()
            result = c.solve("test", session="s", pipeline=pipeline, verify=lambda q,a: a=="ok")
            self.assertTrue(result["accepted"])
            pipeline.capture.assert_called_with("test", "ok", accepted=True, online=True)
            pipeline.schedule.assert_called_once()
            agent_state = c.runtime()["learning"]
            pipeline.predict.return_value = "candidate", "opaque"
            pipeline.review.return_value = "rollback"
            result = c.solve("test", session="s", pipeline=pipeline, verify=lambda q,a: False)
            self.assertIsNone(result["task"])
            pipeline.review.assert_called_once_with("opaque", False)
            pipeline.capture.assert_called_with("test", "candidate", accepted=False, online=True)
            self.assertEqual(c.runtime()["learning"], agent_state)

    def test_unclean_result_cannot_earn_positive_feedback(self):
        from unittest.mock import Mock
        client = Xihe.__new__(Xihe)
        client.submit, client.feedback = Mock(return_value=1), Mock()
        client.run = Mock(return_value=dict(status="finished", task=1, answer="ok", clean=False))
        pipeline = Mock()
        pipeline.predict.return_value = None, None
        pipeline.capture.return_value = False
        outcome = client.solve("test", session="s", pipeline=pipeline, verify=lambda q,a: True)
        self.assertFalse(outcome["accepted"])
        client.feedback.assert_called_once_with(1, False)
        pipeline.capture.assert_called_once_with("test", "ok", accepted=False, online=True)

    def test_live_runtime(self):
        with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"), demo=True) as client:
            self.assertEqual(len(client.tools()), 5)
            self.assertEqual(client.runtime()["status"], "idle")
            task = client.submit("你好")
            with self.assertRaises(ValueError):
                client.submit("busy")
            self.assertEqual(client.run()["answer"], "ok")
            self.assertEqual(client.feedback(task, True)["learning"]["accepted"], 1)
            with self.assertRaises(ValueError):
                client.feedback(task, True)
            with self.assertRaises(ValueError):
                client.run(33)
            self.assertEqual(client.cancel(client.submit("stop"))["status"], "failed")
            self.assertIsNone(client.reset()["task"])
            client.submit("new")
            client.run()
            with self.assertRaises(ValueError):
                client.feedback(task, False)

    @unittest.skipUnless(os.environ.get("XIHE_TEST_CLUSTER"), "enable the cluster feature")
    def test_cluster(self):
        import tempfile
        import sqlite3
        binary = os.environ.get("XIHE_MCP", "target/debug/xihe-mcp")
        with tempfile.TemporaryDirectory() as folder:
            path = os.path.join(folder, "queue.db")
            db = sqlite3.connect(path)
            db.execute("CREATE TABLE xihe_jobs(id TEXT PRIMARY KEY, capability TEXT, prompt TEXT, attempts INTEGER, state TEXT, attempt INTEGER DEFAULT 0, worker TEXT, deadline INTEGER, output TEXT)")
            db.close()
            with Xihe(binary, cluster=(path, "qa")) as c:
                with self.assertRaises(ValueError):
                    c.dispatch("one", "test")
                with self.assertRaises(ValueError):
                    c.monitor()
            with Xihe(binary, cluster=(path, "qa"), allow_submit=True, allow_monitor=True) as c:
                self.assertEqual(c.monitor()["cursor"], 0)
                self.assertTrue(c.dispatch("one", "test")["inserted"])
                self.assertFalse(c.dispatch("one", "test")["inserted"])
                self.assertEqual(c.job("one")["state"], "queued")
                self.assertEqual(c.capacity()["pending"], 1)
                with self.assertRaises(ValueError):
                    c.call("xihe_cluster", action="status", id="one", capability="other")

                with self.assertRaises(ValueError):
                    c.cancel_job("one")
            with Xihe(binary, cluster=(path, "qa"), allow_cancel=True) as c:
                self.assertTrue(c.cancel_job("one")["cancelled"])
                with self.assertRaises(ValueError):
                    c.retry_job("one", "two")
            with Xihe(binary, cluster=(path, "qa"), allow_retry=True, allow_monitor=True) as c:
                with self.assertRaises(ValueError):
                    c.cancel_job("one")
                self.assertTrue(c.retry_job("one", "two")["inserted"])
                self.assertFalse(c.retry_job("one", "two")["inserted"])
                self.assertEqual(c.job("one")["state"], "failed")
                self.assertEqual(c.job("two")["state"], "queued")
                self.assertEqual([e["state"] for e in c.monitor()["events"]], ["queued", "failed", "queued"])
                self.assertEqual(next(c.events(after=1))["state"], "failed")
                self.assertTrue(c.monitor(after=999)["gap"])

    def test_local_runtime(self):
        with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp")) as client:
            self.assertEqual(len(client.tools()), 4)
            nodes = [dict(id="a",after=[]),dict(id="b",after=["a"])]
            self.assertEqual(client.verify_order(nodes, ["b","a"]),["a","b"])
            nodes.append(dict(id="c",after=["a"]))
            self.assertEqual(client.verify_order(nodes, ["a","c","b"]),["a","c","b"])
            self.assertIsNone(client.verify_order(nodes, ["c","a","b"]))
            result = client.simulate([dict(id="end", after=["start"]), dict(id="start")])
            self.assertEqual(result, dict(order=["start", "end"], completed=2, mock_calls=2))
            with self.assertRaises(ValueError):
                client.call("xihe_metrics", path="/tmp/invalid")
            with self.assertRaises(ValueError):
                client.simulate([dict(id=str(i)) for i in range(33)])
            steps = client.plan("write", [
                dict(worker="B", capability="write", cost=1, needs=["read"]),
                dict(worker="A", capability="read", cost=2),
                dict(worker="C", capability="write", cost=10)
            ])
            self.assertEqual([s["worker"] for s in steps], ["A", "B"])
            with self.assertRaises(ValueError):
                client.validate([dict(id="循环", after=["循环"])])
            self.assertTrue(client.validate([dict(id="读取")])["valid"])


if __name__ == "__main__":
    unittest.main()
