"""Run after cargo build -p xihe-ecs-agent --bin xihe-mcp."""
import os
import unittest
from xihe import Xihe


class TestXihe(unittest.TestCase):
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
            pipeline.predict.return_value = "candidate", "opaque"
            result = c.solve("test", session="s", pipeline=pipeline, verify=lambda q,a: False)
            self.assertIsNone(result["task"])
            pipeline.review.assert_called_once_with("opaque", False)
            pipeline.capture.assert_called_with("test", "candidate", accepted=False, online=True)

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
