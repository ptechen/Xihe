"""Exercise the packaged training bridge on disposable CPU-only local weights."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import torch

app = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(app.parent / "sdk/python"))
from test_transformer import fixture


def run(root):
    torch.set_num_threads(1)
    torch.manual_seed(10)
    fixture(root / "demo", 16, warmup_system="You are a helpful assistant.")
    with (root / "approved.jsonl").open("w") as f:
        for n in range(180):
            color, answer = ("red", "R") if n % 2 else ("blue", "B")
            print(json.dumps(dict(question=f"sample {n} color {color}", answer=answer)), file=f)
    env = dict(os.environ, XIHE_EVOLUTION_PYTHON=sys.executable,
               XIHE_EVOLUTION_FIXTURES=str(root))
    subprocess.run(["cargo", "test", "--locked", "--manifest-path", "../Cargo.toml", "-p", "xihe-studio", "--lib",
                    "desktop_model_evolution", "--", "--ignored", "--nocapture"],
                   cwd=app, env=env, check=True)
    if "--ui" in sys.argv:
        subprocess.run(["node", "scripts/ui.cjs"], cwd=app, env=env, check=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(tmp))
