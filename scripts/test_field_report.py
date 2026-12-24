import json
import unittest
from pathlib import Path

from field_report import report


class ReportTest(unittest.TestCase):
    def test_recorded_trials(self):
        for trial, matches in [("replica-v1", 0), ("drill-v1", 8)]:
            path = (
                Path(__file__).resolve().parents[1]
                / "docs"
                / "evidence"
                / (trial + ".json")
            )
            data = json.loads(path.read_text())
            output = report(data)
            self.assertEqual(output["policy"]["matching_traces"], matches)
            self.assertFalse(output["C_vs_A"]["positive_evidence"])
            self.assertEqual(
                output["preparation"]["tokens"], data["summary"]["setup_tokens"]
            )
            for arm, scores in output["arms"].items():
                self.assertEqual(
                    scores["tokens"], data["summary"]["arms"][arm]["tokens"]
                )
            del data["rows"][-3:]
            with self.assertRaises(ValueError):
                report(data)

    def test_replay_multimodel_trials(self):
        import hashlib

        from field_matrix import apply_case, manifest

        for model in ("glimmer", "qwen"):
            path = (
                Path(__file__).resolve().parents[1]
                / "docs"
                / "evidence"
                / f"routing-{model}.json"
            )
            data = json.loads(path.read_text())
            suite = manifest(data["seed"])
            self.assertEqual(
                hashlib.sha256(json.dumps(suite, sort_keys=True).encode()).hexdigest(),
                data["manifest"],
            )
            index = {c["id"]: c for c in suite}
            for r in data["rows"]:
                if r["trace"]:
                    self.assertEqual(
                        apply_case(index[r["id"]], r["trace"][0]),
                        r["verdict"] == "pass",
                    )
            stats = report(data)
            self.assertEqual(stats["cases"], 100)
            self.assertFalse(stats["C_vs_A"]["positive_evidence"])
            self.assertEqual(stats["policy"], data["summary"]["policy"])
            del data["rows"][-3:]
            with self.assertRaises(ValueError):
                report(data)

    def test_clusters_drift_and_missing_arms(self):
        rows = [
            {
                "id": i,
                "arm": arm,
                "split": "holdout",
                "models": ["test"],
                "status": "Finished",
                "verdict": "fail" if arm == "A" else "pass",
                "elapsed_ms": i,
                "spend": {"turns": 1, "denied": 0},
            }
            for i in range(20)
            for arm in "ABC"
        ]
        data = {"rows": rows}
        self.assertFalse(report(data)["C_vs_A"]["positive_evidence"])
        for row in rows:
            row["cluster"] = str(row["id"])
        self.assertTrue(report(data)["C_vs_A"]["positive_evidence"])
        rows[0]["models"] = ["other"]
        self.assertFalse(report(data)["C_vs_A"]["positive_evidence"])
        rows.pop()
        with self.assertRaises(ValueError):
            report(data)


if __name__ == "__main__":
    unittest.main()
