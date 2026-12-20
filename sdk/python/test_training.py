"""Exercise the offline trainer using the Rust synthetic corpus producer."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import numpy as np
from xihe_train import train, load, read_data, predict


class Training(unittest.TestCase):
    def test_training(self):
        with tempfile.TemporaryDirectory() as tmp:
            data, out = Path(tmp) / "data", Path(tmp) / "v1"
            subprocess.run([os.environ.get("XIHE_PRODUCE", "target/debug/examples/produce"),
                            str(data)], check=True)
            report = train(data, out)
            print(report)
            self.assertEqual(report["train"] + report["holdout"], 160)
            self.assertEqual(report["student"]["passed"], report["holdout"])
            self.assertEqual(report["adapted"]["passed"], report["holdout"])
            self.assertLess(report["student"]["parameters"], report["adapted"]["parameters"])
            base, adapter = load(out / "base.npz"), load(out / "adapted.npz")
            for k in base:
                np.testing.assert_array_equal(base[k], adapter[k])
            self.assertTrue(np.any(adapter["right"]))
            self.assertEqual(predict(load(out / "student.npz"), "sample 181 color blue"), "B")
            with self.assertRaises(FileExistsError):
                train(data, out, out / "base.npz")
            q, a = read_data(data / "holdout.jsonl", True)[0]
            import json
            with (data / "train.jsonl").open("a", encoding="utf-8") as f:
                print(json.dumps(dict(messages=[dict(role="user", content=q),
                                                dict(role="assistant", content=a)])), file=f)
            with self.assertRaisesRegex(ValueError, "partition"):
                train(data, Path(tmp) / "v2")


if __name__ == "__main__":
    unittest.main()
