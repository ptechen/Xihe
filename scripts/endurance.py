"""Run the offline soak with progress, recovery and memory checks on macOS or Linux."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time


def run(binary, out, seconds, tasks, stall, rss_limit):
    out.mkdir(mode=0o700)
    start = last_progress = time.monotonic()
    count = peak = samples = 0
    with (out / "samples.jsonl").open("x", encoding="utf-8") as log:
        with subprocess.Popen([binary, str(tasks), str(seconds)],
                              env=dict(os.environ, XIHE_METRICS_DIR=str(out.resolve())),
                              stdout=subprocess.PIPE, text=True) as child:
            try:
                while child.poll() is None:
                    try:
                        child.wait(timeout=min(10, stall / 4))
                        break
                    except subprocess.TimeoutExpired:
                        pass
                    status = out / "xihe.json"
                    snapshot = json.loads(status.read_text()) if status.exists() else {}
                    completed = snapshot.get("tasks", 0)
                    now = time.monotonic()
                    if completed < count:
                        raise RuntimeError("counter regression")
                    if completed > count:
                        last_progress = now
                    if now - last_progress > stall:
                        raise RuntimeError("no checkpoint progress")
                    count = completed
                    probe = subprocess.run(["ps", "-o", "rss=", "-p", str(child.pid)],
                                           text=True, capture_output=True)
                    if child.poll() is not None:
                        break
                    probe.check_returncode()
                    rss = int(probe.stdout)
                    peak = max(peak, rss)
                    samples += 1
                    print(json.dumps(dict(elapsed=round(now - start), tasks=count, rss_kib=rss,
                                          p95_ms=snapshot.get("p95_ms"))), file=log, flush=True)
                    if rss_limit and peak > rss_limit:
                        raise RuntimeError("resident memory budget exceeded")
            finally:
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait()
            if child.returncode:
                raise RuntimeError("soak failed")
            summary = dict(field.split("=", 1) for field in child.stdout.read().strip().split())
    final = json.loads((out / "xihe.json").read_text())
    count = final["tasks"]
    if (count < tasks or time.monotonic() - start < seconds or int(summary["tasks"]) != count
            or int(summary["restores"]) != count // 250):
        raise RuntimeError("incomplete soak or restore accounting")
    report = dict(summary, peak_rss_kib=peak or None, samples=samples, workload="offline-mock")
    (out / "report.json").write_text(json.dumps(report, indent=2))
    print(json.dumps(report))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("output", type=Path, help="new directory")
    cli.add_argument("--binary", type=Path, default=Path("target/release/examples/soak"))
    cli.add_argument("--seconds", type=int, default=86400)
    cli.add_argument("--tasks", type=int, default=100000)
    cli.add_argument("--stall", type=int, default=90)
    cli.add_argument("--max-rss-kib", type=int, default=0)
    args = cli.parse_args()
    if args.seconds < 1 or args.tasks < 250 or args.stall < 1 or args.max_rss_kib < 0:
        cli.error("invalid test budget")
    run(args.binary, args.output, args.seconds, args.tasks, args.stall, args.max_rss_kib)
