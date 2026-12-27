"""Measure a local desktop runtime with a new workspace and a fixed Load workload."""

import argparse
import json
import os
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FRAME = struct.Struct(">I")
REQUEST = b'{"op":"load"}'


def exchange(path, request):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(path)
        client.sendall(FRAME.pack(len(request)) + request)
        with client.makefile("rb") as response:
            (size,) = FRAME.unpack(response.read(FRAME.size))
            if size > 256 * 1024 * 1024:
                raise ValueError("Oversized response")
            return size, json.loads(response.read(size))["Ok"]


def load(path):
    _, snapshot = exchange(path, REQUEST)
    if not snapshot["data"]["agents"]:
        raise ValueError("Missing workspace agents")


def wait_ready(child, path, start):
    while True:
        try:
            load(path)
            return
        except (FileNotFoundError, ConnectionRefusedError):
            if child.poll() is not None or time.perf_counter() - start > 15:
                raise RuntimeError("Runtime did not become ready")
            time.sleep(0.002)


def sample(binary, count):
    # Keep the Unix socket path short on macOS. The attached service exits after
    # six idle ticks. Reap this process separately to measure its own peak RSS.
    with tempfile.TemporaryDirectory(dir="/tmp") as root:
        path = str(Path(root) / ".ipc" / "rpc")
        start = time.perf_counter()
        with subprocess.Popen([binary, "--xihe-runtime", root, "--attached"]) as child:
            try:
                wait_ready(child, path, start)
                ready = time.perf_counter()
                for _ in range(count):
                    load(path)
                end = time.perf_counter()
                while True:
                    pid, status, usage = os.wait4(child.pid, os.WNOHANG)
                    if pid:
                        child.returncode = os.waitstatus_to_exitcode(status)
                        if child.returncode:
                            raise RuntimeError(
                                f"Runtime exited with {child.returncode}"
                            )
                        break
                    if time.perf_counter() - end > 15:
                        raise RuntimeError("Runtime failed to shut down")
                    time.sleep(0.05)
            finally:
                if child.returncode is None:
                    child.kill()
    return {
        "first_load_ms": (ready - start) * 1000,
        "mean_load_ms": (end - ready) * 1000 / count,
        "peak_rss_mib": usage.ru_maxrss
        / (1024**2 if sys.platform == "darwin" else 1024),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs="+", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--requests", type=int, default=200)
    args = parser.parse_args()
    if sys.platform not in ("linux", "darwin") or min(args.runs, args.requests) < 1:
        parser.error("Requires macOS or Linux and positive iteration counts")
    results = [[] for _ in args.binaries]
    for i in range(args.runs):
        order = range(len(results))
        for index in reversed(order) if i % 2 else order:
            results[index].append(sample(args.binaries[index].resolve(), args.requests))
    for binary, rows in zip(args.binaries, results):
        medians = {key: statistics.median(r[key] for r in rows) for key in rows[0]}
        print(
            json.dumps(
                {
                    "binary": str(binary),
                    "requests": args.requests,
                    "median": medians,
                    "runs": rows,
                }
            )
        )


if __name__ == "__main__":
    main()
