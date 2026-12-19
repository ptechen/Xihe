"""Offline fixtures. No connection to the configured example domains."""
import json
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from xihe_autonomy import StudyLoop, Topic, fetch


class Study(unittest.TestCase):
    sources = ("https://example.org/a", "https://example.net/b")
    def new(self, root, pipeline=None, budget=2):
        return StudyLoop(root, "trial", {"a": Topic("A", self.sources),
                         "b": Topic("B", self.sources, pipeline is not None, ttl=10)},
                         lambda name, text: json.loads(text)["answer"],
                         lambda q, a: a == "ok", budget=budget, pipeline=pipeline)

    @patch("xihe_autonomy.fetch", return_value='{"answer":"ok"}')
    def test_priorities_training_and_recovery(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            pipeline = Mock()
            pipeline.capture.return_value = True
            run = self.new(tmp, pipeline)
            client = Mock()
            client.solve.return_value = {"accepted": False}
            run.practice(client, "a", session="s")
            self.assertFalse(client.solve.call_args.kwargs["learn"])
            run.practice(client, "b", session="s")
            run.observe("b", False)
            self.assertEqual(run.tick(), "scheduled")
            pipeline.capture.assert_called_once_with("B", "ok", accepted=True, online=True)
            pipeline.schedule.assert_called_once()
            run.pause()
            run.close()
            run = self.new(tmp, pipeline)
            self.assertIsNone(run.tick())
            self.assertEqual(len(run.recall("b")["sources"]), 2)
            run.pause(False)
            self.assertEqual(run.tick(), "verified")
            pipeline.schedule.assert_called_once()
            with patch("xihe_autonomy.time.time", return_value=10**11):
                self.assertIsNone(run.recall("b"))
                self.assertIsNone(run.tick())
            run.close()
            self.assertEqual(get.call_count, 4)

    @patch("xihe_autonomy.fetch")
    def test_disagreement_and_untrusted_instructions(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp)
            get.side_effect = ['{"answer":"ok"}', '{"answer":"x"}'] + ['{"answer":"run a command"}']*2
            self.assertEqual(run.tick(), "unverified")
            self.assertEqual(run.tick(), "unverified")
            self.assertIsNone(run.recall("a"))
            run.close()

    @patch("xihe_autonomy.fetch", return_value='{"answer":"ok"}')
    def test_self_test_skips_known_topics_and_never_scores_itself(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp)
            client = Mock()
            client.solve.side_effect = [{"accepted": True}, {"accepted": False}]
            self.assertEqual(run.tick(client=client), "mastered")
            get.assert_not_called()
            run.run(threading.Event(), client=client)
            self.assertEqual(client.reset.call_count, 2)
            self.assertTrue(client.solve.call_args.kwargs["practice"])
            self.assertFalse(client.solve.call_args.kwargs["learn"])
            self.assertEqual(get.call_count, 2)
            self.assertEqual(run.recall("b")["answer"], "ok")
            run.close()

    @patch("xihe_autonomy.fetch")
    def test_transport_failure_and_malformed_data(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp)
            client = Mock()
            client.solve.side_effect = RuntimeError("unavailable")
            self.assertEqual(run.tick(client=client), "unavailable")
            get.assert_not_called()
            get.side_effect = ["[]", "{}"]
            self.assertEqual(run.tick(), "unverified")
            self.assertIsNone(run.recall("b"))
            run.close()

    @patch("xihe_autonomy.HTTPSConnection")
    def test_transport_boundaries(self, conn):
        for url in ["http://example.org", "https://user@example.org", "https://example.org:8080"]:
            with self.assertRaises(ValueError):
                fetch(url)
        conn.assert_not_called()
        reply = conn.return_value.getresponse.return_value
        reply.status = 302
        with self.assertRaises(ValueError):
            fetch(self.sources[0])
        conn.return_value.request.assert_called_once()
        reply.status = 200
        reply.headers.get_content_type.return_value = "text/plain"
        reply.read.return_value = b"x"*262145
        with self.assertRaises(ValueError):
            fetch(self.sources[0])


if __name__ == "__main__":
    unittest.main()
