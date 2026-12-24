"""Fetch the exact public safetensors, tokenizer, metadata and license used for local trials."""

import hashlib
import subprocess
import tempfile
from pathlib import Path

CHECKSUMS = {
    "LICENSE": "832dd9e00a68dd83b3c3fb9f5588dad7dcf337a0db50f7d9483f310cd292e92e",
    "config.json": "18e18afcaccafade98daf13a54092927904649e1dd4eba8299ab717d5d94ff45",
    "generation_config.json": "e558847a8b4402616f1273797b015104dc266fe4b520056fca88823ba8f8ebe6",
    "model.safetensors": "fdf756fa7fcbe7404d5c60e26bff1a0c8b8aa1f72ced49e7dd0210fe288fb7fe",
    "tokenizer.json": "c0382117ea329cdf097041132f6d735924b697924d6f6fc3945713e96ce87539",
    "tokenizer_config.json": "5b5d4f65d0acd3b2d56a35b56d374a36cbc1c8fa5cf3b3febbbfabf22f359583",
}
REPO = "https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct/resolve/master/"


def verify(path, expected):
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != expected:
            raise ValueError(f"unexpected file contents: {path.name}")


if __name__ == "__main__":
    root = Path("target/field-model")
    root.mkdir(parents=True, exist_ok=True)
    for name, expected in CHECKSUMS.items():
        dest = root / name
        if dest.exists():
            verify(dest, expected)
            continue
        with tempfile.TemporaryDirectory(dir=root) as tmp:
            path = Path(tmp) / name
            subprocess.run(
                [
                    "curl",
                    "--retry",
                    "3",
                    "--connect-timeout",
                    "10",
                    "--max-time",
                    "600",
                    "--proto",
                    "=https",
                    "-fsSL",
                    REPO + name,
                    "-o",
                    str(path),
                ],
                check=True,
            )
            verify(path, expected)
            path.rename(dest)
