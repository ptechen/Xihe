"""Two CPU processes, a temporary rendezvous, an uneven final batch and a private cache."""
from pathlib import Path
import json
import os
import subprocess
import tempfile
import unittest

import torch
import torch.distributed as dist
from test_transformer import fixture
from xihe_distributed import Shards, artifact_id, import_artifact
from xihe_transformer import train, Canary


def worker(rank, root):
    torch.set_num_threads(1)
    dist.init_process_group("gloo", init_method=(root/"sync").as_uri(), rank=rank, world_size=2)
    try:
        result = train(root/"data",root/"release",root/"teacher",root/"student",
                       rank=2, max_tokens=4, distributed=True)
        if result.get("workers", 0) != 2 and not result.get("synchronized"):
            raise AssertionError("missing synchronization")
        try:
            Shards().agree([rank], {})
        except ValueError:
            return
        raise AssertionError("accepted conflicting snapshots")
    finally:
        dist.destroy_process_group()


class Distributed(unittest.TestCase):
    def test_training(self):
        torch.set_num_threads(1)
        torch.manual_seed(10)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = root/"data"
            subprocess.run([os.environ.get("XIHE_PRODUCE","target/debug/examples/produce"),data],check=True)
            samples = data/"train.jsonl"
            samples.write_text("".join(samples.read_text().splitlines(True)[:15]))
            fixture(root/"teacher",32)
            fixture(root/"student",16)
            torch.multiprocessing.spawn(worker, args=(root,), nprocs=2, join=True)
            source = root/"release"
            approved = artifact_id(source)
            path = import_artifact(source, root/"cache", approved)
            self.assertEqual(json.loads((path/"report.json").read_text())["train"],15)
            self.assertEqual(Canary(path,percent=99).predict("trial","sample 201 color red")[0],"R")
            (source/"student.safetensors").write_bytes(b"damaged")
            with self.assertRaises(ValueError):
                import_artifact(source, root/"cache", approved)
            self.assertEqual(artifact_id(path),approved)


if __name__ == "__main__":
    unittest.main()
