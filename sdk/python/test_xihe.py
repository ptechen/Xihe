"""Run after cargo build -p xihe --bin xihe-mcp."""
import os
import unittest
from xihe import Xihe


class TestXihe(unittest.TestCase):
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

    def test_local_runtime(self):
        with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp")) as client:
            self.assertEqual(len(client.tools()), 4)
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
