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
            client.solve.return_value = {"accepted": False, "answer": "wrong"}
            run.practice(client, "a", session="s")
            self.assertFalse(client.solve.call_args.kwargs["learn"])
            run.practice(client, "b", session="s")
            run.observe("b", False)
            self.assertEqual(run.tick(), "scheduled")
            pipeline.capture.assert_called_once_with("B", "ok", accepted=True, online=True, source=run._source("b"))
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
            client.solve.side_effect = [{"accepted": True, "answer": "ok"}, {"accepted": False, "answer": "wrong"}]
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
    def test_incomplete_local_probe_never_fetches_or_scores(self, get):
        from xihe import Xihe
        with tempfile.TemporaryDirectory() as tmp:
            pipeline = Mock()
            pipeline.probe.return_value = None, True
            run = self.new(tmp, pipeline)
            client = Xihe.__new__(Xihe)
            client.reset = Mock()
            self.assertEqual(run.tick(client=client), "unavailable")
            get.assert_not_called()
            self.assertEqual(run.db.execute("SELECT SUM(misses) FROM agenda").fetchone()[0], 0)
            run.close()

    @patch("xihe_autonomy.fetch")
    def test_transport_failure_and_malformed_data(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp)
            client = Mock()
            client.solve.side_effect = RuntimeError("unavailable")
            self.assertEqual(run.tick(client=client), "unavailable")
            get.assert_not_called()
            self.assertEqual(run.db.execute("SELECT SUM(misses) FROM agenda").fetchone()[0], 0)
            get.side_effect = ["[]", "{}"]
            self.assertEqual(run.tick(), "unverified")
            self.assertIsNone(run.recall("b"))
            run.close()

    @patch("xihe_autonomy.fetch")
    def test_cancelled_practice_does_not_change_study_priority(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp)
            self.addCleanup(run.close)
            client = Mock()

            def pause(*args, **kwargs):
                run.pause()
                run.pause(False)
                return {"accepted": False, "answer": "wrong"}

            client.solve.side_effect = pause
            self.assertEqual(run.tick(client=client), "paused")
            self.assertEqual(run.db.execute("SELECT SUM(misses) FROM agenda").fetchone()[0], 0)
            get.assert_not_called()

    @patch("xihe_autonomy.fetch")
    def test_inflight_cancellation_and_durable_revocation(self, get):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.new(tmp, budget=6)
            def pause(url):
                run.pause()
                run.pause(False)
                return '{"answer":"ok"}'
            get.side_effect = pause
            self.assertEqual(run.tick(), "paused")
            self.assertEqual(get.call_count, 1)
            get.side_effect = None
            get.return_value = '{"answer":"ok"}'
            self.assertEqual(run.tick(), "verified")
            self.assertIsNotNone(run.recall("b"))
            run.revoke("b")
            run.close()
            run = self.new(tmp, budget=6)
            self.assertIsNone(run.recall("b"))
            self.assertIsNone(run.practice(Mock(), "b", session="trial"))
            with patch("xihe_autonomy.time.time", return_value=10**11):
                def revoke(url):
                    run.revoke("a")
                    return '{"answer":"ok"}'
                get.side_effect = revoke
                self.assertEqual(run.tick(), "paused")
                self.assertIsNone(run.tick())
            run.run(threading.Event())
            self.assertEqual(get.call_count, 4)
            run.close()

    def test_failed_task_discovers_bounded_sanitized_questions_across_restart(self):
        from xihe import Xihe
        with tempfile.TemporaryDirectory() as tmp:
            def start():
                return StudyLoop(tmp, "demo", {"base": Topic("Basics", self.sources)},
                                 lambda name, raw: raw, lambda q,a: True, budget=4,
                                 discover=lambda q: ("base", q.split("|")[0]), max_discovered=1)
            study = start()
            client = Xihe.__new__(Xihe)
            client.submit = Mock(return_value=1)
            client.feedback = Mock()
            client.run = Mock(return_value=dict(task=1,status="finished",answer="x",clean=True))
            client.solve("Units|private", session="s", pipeline=None, verify=lambda q,a: False, study=study)
            name = study.learn_from_failure(" units |again")
            self.assertEqual(study.topics[name].question,"Units")
            self.assertIsNone(study.learn_from_failure("Capacity"))
            self.assertNotIn("private",str(list(study.db.iterdump())))
            study.close()
            study = start()
            with patch("xihe_autonomy.fetch", return_value="ok"):
                self.assertEqual(study.tick(), "verified")
            self.assertEqual(study.recall(name)["answer"], "ok")
            study.close()

    def test_failed_review_automatically_runs_a_fresh_experiment(self):
        from xihe_strategy import StrategySearch
        with tempfile.TemporaryDirectory() as tmp:
            search = StrategySearch(tmp, ["verify"], minimum=1,
                                    validation_source=lambda:[("held", "answer")],
                                    infer=lambda q:"answer" if q.startswith("verify") else "bad")
            self.assertEqual(search.observe("live","[]",False),["promoted"])
            self.assertEqual(search.apply("next")[0],"verify\nnext")
            search.close()

    def test_live_prompt_is_reserved_before_feedback_and_survives_promotion(self):
        from contextlib import closing
        from xihe_strategy import StrategySearch
        with tempfile.TemporaryDirectory() as root:
            def open_search():
                return closing(StrategySearch(root, ["check", "other"], minimum=1))

            with open_search() as search:
                _, old = search.apply("still pending")
                search.observe("other request", old, False)
                infer = Mock(return_value="incorrect")
                with self.assertRaisesRegex(ValueError, "reused"):
                    search.experiment([(" STILL  pending ", "ok")], infer)
                infer.assert_not_called()
                self.assertEqual(search.experiment([("fresh", "ok")],
                                 lambda p: "ok" if p.startswith("check\n") else "bad"), "promoted")
                search.observe("still pending", old, False)
                search.observe("late direct review", old, False)
                self.assertEqual(search.apply("next")[0], "check\nnext")
            with open_search() as search:
                search.observe("new failure", "[]", False)
                # Only the active policy can trigger a new experiment.
                self.assertEqual(search.experiment([("fresh again", "ok")], infer), "idle")
                _, current = search.apply("trigger")
                search.observe("trigger", current, False)
                for question in ("still pending", "late direct review"):
                    with self.assertRaisesRegex(ValueError, "reused"):
                        search.experiment([(question, "ok")], infer)
                infer.assert_not_called()

    def test_independent_strategy_search_rollback_and_recovery(self):
        from xihe_strategy import StrategySearch
        with tempfile.TemporaryDirectory() as tmp:
            def reopen():
                return StrategySearch(tmp, ["bad","check"], minimum=2, budget=3)
            search = reopen()
            search.observe("live", "[]", False)
            with self.assertRaises(ValueError):
                search.experiment([("LIVE","x"),("other","x")], lambda q:"x")
            cases = iter([("a","1"), ("b","2"), ("c","1"), ("d","2")])
            def infer(prompt):
                if prompt.startswith("bad"):
                    return "2" if prompt.endswith("b") else "x"
                return "1" if prompt.endswith(("a","c")) else ("2" if prompt.startswith("check") else "x")
            self.assertEqual(search.optimize(lambda:cases, infer), ["rejected","promoted"])
            search.close()
            search = reopen()
            prompt, arm = search.apply("new")
            self.assertEqual(prompt, "check\nnew")
            for i in range(2):
                search.observe(str(i), arm, False)
            self.assertEqual(search.apply("new")[0], "new")
            self.assertEqual(search.db.execute("SELECT outcome FROM trials ORDER BY id").fetchall(),
                             [("rejected",), ("rollback",)])
            search.close()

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
