"""Offline fixtures for the optional deployment and real-model gates."""
import unittest
from unittest.mock import patch

import check_deployment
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

    def test_incomplete_attempt_is_not_success_or_feedback(self):
        with patch.object(model_suite, "Xihe") as client:
            api = client.return_value.__enter__.return_value
            api.run.return_value = dict(status="failed")
            results = model_suite.evaluate("mock", 1, "test", planning=True)
            self.assertEqual(results["planning"]["guided_failed"], len(model_suite.PLANNING_CHECK))
            api.feedback.assert_not_called()
            self.assertFalse(model_suite.meets_policy(results, 0, False))
            self.assertFalse(model_suite.meets_policy(results, 0, True))

    def test_paired_quality_rejects_regression_despite_equal_total(self):
        with patch.object(model_suite, "CASES", {"test": [("a", "1"), ("b", "2")]}), \
                patch.object(model_suite, "Xihe") as client:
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
