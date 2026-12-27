"""Check desktop history response sizes and report median local round-trip times."""

import argparse
import json
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from bench_runtime import REQUEST, exchange, wait_ready


def fixture():
    # Tasks keep their transcripts visible to legacy Load even past the first 50.
    turns = [
        {"question": f"问题{j}", "answer": "a" * 1024, "model": "m"} for j in range(20)
    ]
    return {
        "agents": [{"id": "main", "name": "羲和"}],
        "rooms": [
            {
                "id": str(i),
                "agent": "main",
                "title": f"标题{i}",
                "task": {"model": "m", "scheduled": False, "started": i + 1},
                "turns": turns,
            }
            for i in range(100)
        ],
    }


def measure(path, room):
    request = REQUEST
    if room is not None:
        request = json.dumps({"op": "view", "room": room, "request": {"op": "load"}}).encode()
    elapsed = []
    for _ in range(11):
        start = time.perf_counter()
        size, snapshot = exchange(path, request)
        elapsed.append((time.perf_counter() - start) * 1000)
        rooms = snapshot["data"]["rooms"]
        if len(rooms) != 100 or any(
            len(r.get("turns", [])) != (20 if room is None or r["id"] == room else 0)
            for r in rooms
        ):
            raise ValueError(f"Missing rooms or incorrect transcript selection for {room!r}")
    return {"bytes": size, "median_ms": round(statistics.median(elapsed), 2)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--dist", type=Path, help="Directory from trunk build --release")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="/tmp") as root:
        path = str(Path(root) / ".ipc" / "rpc")
        (Path(root) / "library.json").write_text(json.dumps(fixture()))
        with subprocess.Popen([args.binary.resolve(), "--xihe-runtime", root, "--attached"]) as child:
            try:
                wait_ready(child, path, time.perf_counter())
                results = {
                    "legacy": measure(path, None),
                    "overview": measure(path, ""),
                    "selected": measure(path, "65"),
                }
            finally:
                child.terminate()
    if args.dist:
        (wasm,) = args.dist.glob("*.wasm")
        results["wasm_bytes"] = wasm.stat().st_size
    print(json.dumps(results))
    if max(results[k]["bytes"] for k in ("overview", "selected")) > results["legacy"]["bytes"] / 10:
        raise ValueError("Projected response exceeds 10% of legacy Load")
    if results.get("wasm_bytes", 0) > 8 * 1024**2:
        raise ValueError("Release Wasm exceeds 8 MiB")


if __name__ == "__main__":
    main()
