"""Check that live Xihe workers run in Ready pods on distinct Kubernetes nodes using host labels."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
from xihe import Xihe


def inspect(pods, usage, workers, label, minimum, *, identities=None):
    """Count only non-terminating Ready pods matched to a unique, recently seen identity."""
    measured = set()
    for line in usage.splitlines():
        if not line.strip():
            continue
        name, cpu, memory = line.split()
        if not (cpu.endswith("m") and cpu[:-1].isdigit()
                and memory.endswith("Mi") and memory[:-2].isdigit()):
            raise ValueError("expected millicores and MiB for every sampled pod")
        if name in measured:
            raise ValueError("duplicate metrics for pod")
        measured.add(name)
    live = {w["name"] for w in workers}
    matches, nodes = set(), set()
    for pod in pods:
        meta = pod["metadata"]
        worker = meta.get("labels", {}).get(label)
        node = pod["spec"].get("nodeName")
        status = pod.get("status", {})
        if (not node or worker not in live or meta.get("deletionTimestamp")
                or status.get("phase") != "Running"
                or not any(c["type"] == "Ready" and c["status"] == "True"
                           for c in status.get("conditions", []))):
            continue
        if worker in matches:
            raise ValueError("multiple ready pods claim the same worker")
        if meta["name"] not in measured:
            raise ValueError("missing metrics for a ready worker")
        if identities is not None:
            uid = meta.get("uid")
            if not uid or uid in identities.values():
                raise ValueError("missing or duplicate pod UID")
            identities[worker] = uid
        matches.add(worker)
        nodes.add(node)
    if len(nodes) < minimum:
        raise ValueError("insufficient distinct worker nodes with live metrics")
    return dict(workers=len(matches), nodes=len(nodes), minimum=minimum)


def observe(sample, label, minimum, samples, interval, replacement, *, scale_by=0):
    """Check every snapshot. A stable worker name must reappear with a fresh pod UID."""
    if (samples < 1 or interval < 1 or (replacement and samples < 2)
            or scale_by < 0 or (scale_by and samples < 3)):
        raise ValueError("invalid observation window")
    start = time.monotonic()
    seen, changed = {}, set()
    low_nodes = low_workers = None
    initial = peak = 0
    returned = False
    for i in range(samples):
        if i:
            time.sleep(interval)
        identities = {}
        result = inspect(*sample(), label, minimum, identities=identities)
        if i == 0:
            initial = result["workers"]
        peak = max(peak, result["workers"])
        if scale_by and peak >= initial + scale_by and result["workers"] <= initial:
            returned = True
        for worker, uid in identities.items():
            if seen.setdefault(worker, uid) != uid:
                changed.add(worker)
        low_nodes = min(low_nodes or result["nodes"], result["nodes"])
        low_workers = min(low_workers or result["workers"], result["workers"])
    if replacement and not changed:
        raise ValueError("no Ready worker pod replacement observed")
    if scale_by and not returned:
        raise ValueError("no complete scale-out and scale-in observed")
    return dict(result, samples=samples, replacements=len(changed),
                initial_workers=initial, peak_workers=peak, scale_cycle=returned,
                min_nodes_seen=low_nodes, min_workers_seen=low_workers,
                elapsed_s=round(time.monotonic() - start, 2))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", default="target/debug/xihe-mcp")
    cli.add_argument("--kubectl", type=Path, required=True)
    cli.add_argument("--context", required=True)
    cli.add_argument("--namespace", required=True)
    cli.add_argument("--selector", required=True)
    cli.add_argument("--worker-label", default="xihe.runtime/worker")
    cli.add_argument("--config", type=Path, required=True)
    cli.add_argument("--capability", required=True)
    cli.add_argument("--minimum-nodes", type=int, default=2)
    cli.add_argument("--samples", type=int, default=1)
    cli.add_argument("--interval", type=int, default=30, help="seconds between snapshots")
    cli.add_argument("--scale-by", type=int, default=0,
                     help="require a rise by this many Ready workers then a return to baseline")
    cli.add_argument("--require-replacement", action="store_true",
                     help="observe a replacement initiated by the operator, without mutating the cluster")
    args = cli.parse_args()
    if not args.kubectl.is_absolute() or args.minimum_nodes < 2 or not all(
            x.strip() for x in (args.context, args.namespace, args.selector, args.worker_label)):
        cli.error("provide an absolute kubectl, an explicit target and at least two nodes")

    def read(*cmd):
        return subprocess.run([args.kubectl, "--context=" + args.context,
                               "--namespace=" + args.namespace, *cmd, "--selector=" + args.selector],
                              capture_output=True, text=True, timeout=30, check=True).stdout

    with Xihe(args.binary, remote_cluster=(args.config, args.capability), allow_monitor=True) as c:
        def sample():
            pods = json.loads(read("get", "pods", "-o", "json"))["items"]
            usage = read("top", "pod", "--no-headers")
            view = c.monitor()
            if view["workers_more"]:
                raise ValueError("incomplete worker snapshot")
            return pods, usage, view["workers"]
        print(json.dumps(observe(sample, args.worker_label, args.minimum_nodes,
                                 args.samples, args.interval, args.require_replacement, scale_by=args.scale_by)))


if __name__ == "__main__":
    main()
