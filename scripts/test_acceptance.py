"""Offline fixtures for the optional deployment and real-model gates."""
import unittest
from unittest.mock import patch

import check_deployment
import check_planning
import endurance
import model_suite


class Acceptance(unittest.TestCase):
    def test_pods_need_independent_nodes_and_live_identities(self):
        def pod(name, node):
            return dict(metadata=dict(name=name, labels={"identity": name}),
                        spec=dict(nodeName=node),
                        status=dict(phase="Running", conditions=[dict(type="Ready", status="True")]))
        pods = [pod("a", "n1"), pod("b", "n2")]
        usage = "a 23m 100Mi\nb 34m 100Mi"
        workers = [dict(name="a"), dict(name="b")]
        def verify():
            return check_deployment.inspect(pods, usage, workers, "identity", 2)

        self.assertEqual(verify()["nodes"], 2)
        def sample():
            for item in pods:
                item["metadata"].setdefault("uid", item["metadata"]["name"] + "0")
            return pods, usage, workers

        with patch.object(check_deployment.time, "sleep") as wait:
            with self.assertRaisesRegex(ValueError, "no Ready"):
                check_deployment.observe(sample, "identity", 2, 2, 1, True)
            def rotate(_):
                pods[0]["metadata"]["uid"] = "a1"
            wait.side_effect = rotate
            result = check_deployment.observe(sample, "identity", 2, 2, 1, True)
            self.assertEqual(result["replacements"], 1)
            self.assertEqual(result["min_nodes_seen"], 2)
        for second in (pod("b", "n1"), pod("a", "n2"), pod("stale", "n2")):
            pods[1] = second
            with self.assertRaises(ValueError):
                verify()
        pods[1] = pod("b", "n2")
        pods[1]["metadata"]["deletionTimestamp"] = "now"
        with self.assertRaises(ValueError):
            verify()
        pods[1] = pod("b", "n2")
        usage = "a 5m 5Mi"
        with self.assertRaises(ValueError):
            verify()

    def test_scaling_requires_both_directions_in_order(self):
        def observe(counts):
            levels = iter(counts)
            def sample():
                names = [str(i) for i in range(next(levels))]
                pods = [dict(metadata=dict(name=n, uid=n, labels={"id": n}),
                             spec=dict(nodeName=n), status=dict(phase="Running",
                             conditions=[dict(type="Ready", status="True")])) for n in names]
                return pods, "\n".join(n+" 15m 40Mi" for n in names), [dict(name=n) for n in names]
            with patch.object(check_deployment.time, "sleep"):
                return check_deployment.observe(sample,"id",2,len(counts),1,False,scale_by=2)
        result = observe([2,3,4,2])
        self.assertTrue(result["scale_cycle"])
        self.assertEqual(result["peak_workers"],4)
        for counts in ([2,2,4], [2,3,2], [4,2,4], [2,4,3]):
            with self.assertRaises(ValueError):
                observe(counts)

    def test_token_budgets_are_checked_before_launch_and_keep_prompts_identical(self):
        with patch.object(model_suite, "McpProbe") as client:
            for baseline, candidate in ((64, 0), (0, 64), (-1, None), (64, -1), (True, 128), (64, 2**32)):
                with self.subTest(baseline=baseline, candidate=candidate), self.assertRaises(ValueError):
                    model_suite.evaluate("mock", 1, "test", baseline_tokens=baseline,
                                         candidate_tokens=candidate)
            client.assert_not_called()
            api = client.return_value.__enter__.return_value
            api.run.return_value = dict(status="finished", clean=True, answer="1")
            model_suite.evaluate("mock", 1, "test", baseline_tokens=64, candidate_tokens=128,
                                 cases_by_domain={"test": [("plain", "1")]})
            self.assertEqual([c.kwargs["max_output_tokens"] for c in client.call_args_list], [64, 128])
            self.assertEqual([c.args[0] for c in api.submit.call_args_list], ["plain", "plain"])

    def test_independent_cases_and_alternating_pair_order(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        import json
        rows = [dict(domain="test",question=q,expected="1") for q in ("A","B","C")]
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "cases"
            path.write_text("\n".join(map(json.dumps,rows)))
            cases = model_suite.read_cases(path)
            path.write_text("\n".join(map(json.dumps,rows + [dict(rows[0], question=" a ")])))
            with self.assertRaisesRegex(ValueError,"duplicate"):
                model_suite.read_cases(path)
        self.assertFalse(model_suite.meets_policy({},0,False))
        self.assertEqual(len(set(model_suite.chain_cases())), 20)
        with patch.object(model_suite,"McpProbe") as client:
            api = client.return_value.__enter__.return_value
            api.run.return_value = dict(status="finished",clean=True,answer="1")
            model_suite.evaluate("mock",1,"test",repeats=2,compare=True,cases_by_domain=cases)
            order = [len(call.args[0]) == 1 for call in api.submit.call_args_list]
            self.assertEqual(order, [True,False,False,True]*3)

    def test_endurance_rejects_missing_work_and_regressing_counters(self):
        summary = dict(tasks="1000", restores="4", rollbacks="9")
        counters = dict(model_calls=2000, tool_calls=1000, model_failures=0,
                        system_failures=0, tool_failures=0)
        def check(data, counts, previous=750):
            endurance.verify(dict(tasks=1000, counters=counts), data, tasks=250, previous=previous,
                             seconds=1, elapsed=2)
        check(summary, counters)
        for field in summary:
            with self.assertRaises(RuntimeError):
                check(dict(summary, **{field: "0"}), counters)
        for field in counters:
            with self.assertRaises(RuntimeError):
                check(summary, dict(counters, **{field: 1}))
        with self.assertRaises(RuntimeError):
            check(summary, counters, previous=1250)

    def test_planner_preserves_valid_orders_and_only_repairs_unique_chains(self):
        from unittest.mock import Mock
        client = Mock()
        nodes = [dict(id="a"), dict(id="b", after=["a"])]
        client.call.return_value = {"order": ["a", "b"]}
        self.assertEqual(check_planning.verify_order(client, nodes, ["b", "a"]), ["a", "b"])
        nodes.append(dict(id="c", after=["a"]))
        client.call.return_value = {"order": ["a", "b", "c"]}
        self.assertEqual(check_planning.verify_order(client, nodes, ["a", "c", "b"]), ["a", "c", "b"])
        self.assertIsNone(check_planning.verify_order(client, nodes, ["c", "a", "b"]))

    def test_planner_scores_proposal_before_correction_and_retries_once(self):
        from unittest.mock import Mock
        client = Mock()
        client.run.side_effect = [dict(status="failed"),
                                  dict(status="finished",clean=True,answer="X"),
                                  dict(status="failed"),dict(status="failed")]
        client.call.return_value = {"order": next(check_planning.plans(10, 1))[1]}
        result = check_planning.evaluate(client,10,2,retry=True)
        self.assertEqual((result["raw"],result["verified"],result["failed"]),(0,1,1))
        self.assertFalse(result["qualified"])
        client.feedback.assert_called_once_with(client.submit.return_value,False)
        self.assertEqual(client.reset.call_count,4)

    def test_incomplete_attempt_is_not_success_or_feedback(self):
        with patch.object(model_suite, "McpProbe") as client:
            api = client.return_value.__enter__.return_value
            api.run.return_value = dict(status="failed")
            results = model_suite.evaluate("mock", 1, "test", planning=True)
            self.assertEqual(results["planning"]["guided_failed"], len(model_suite.PLANNING_CHECK))
            api.feedback.assert_not_called()
            self.assertFalse(model_suite.meets_policy(results, 0, False))
            self.assertFalse(model_suite.meets_policy(results, 0, True))

    def test_paired_quality_rejects_regression_despite_equal_total(self):
        with patch.object(model_suite, "CASES", {"test": [("a", "1"), ("b", "2")]}), \
                patch.object(model_suite, "McpProbe") as client:
            api = client.return_value.__enter__.return_value
            api.run.side_effect = [dict(status="finished", clean=True, answer=a)
                                   for a in ("1", "x", "2", "y")]
            results = model_suite.evaluate("mock", 1, "test", compare=True)
            self.assertEqual(api.reset.call_count, 4)
            self.assertEqual(results["test"]["regressions"], 1)
            self.assertEqual(results["test"]["gains"], 1)
            self.assertFalse(model_suite.meets_policy(results, 0, True))
            self.assertTrue(model_suite.meets_policy(results, 0.5, False))
            self.assertFalse(model_suite.meets_policy(results, 1, False))
            results["test"].update(regressions=0, guided_passed=2)
            self.assertTrue(model_suite.meets_policy(results, 1, True))


if __name__ == "__main__":
    unittest.main()
