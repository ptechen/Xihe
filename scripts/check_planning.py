"""Measure raw and graph-verified local planning on held-out dependency chains."""
import argparse
import json
from pathlib import Path
import random
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
from xihe import Xihe


def plans(seed, count):
    rng = random.Random(seed)
    for i in range(count):
        steps = rng.sample("ABCDEFGHIJKLMNOPQRSTUVWXYZ", 4 + i % 3)
        nodes = [dict(id=step, after=steps[max(0, j - 1):j]) for j, step in enumerate(steps)]
        rng.shuffle(nodes)
        yield nodes, steps


def evaluate(client, seed, count, retry=False):
    raw = assisted = regressions = failed = retries = 0
    for nodes, truth in plans(seed, count):
        for attempt in range(1 + int(retry)):
            client.reset()
            retries += attempt
            task = client.submit("Return all task IDs in execution order. Each task runs after every "
                                 "ID in its after list. Use one string of letters without spaces.\n"
                                 + json.dumps(nodes, separators=(",", ":")))
            status = client.run()
            if status["status"] == "finished" and status.get("clean") is True:
                break
        else:
            failed += 1
            continue
        proposal = list((status["answer"] or "").strip())
        order = client.verify_order(nodes, proposal)
        raw += int(proposal == truth)
        assisted += int(order == truth)
        regressions += int(proposal == truth and order != truth)
        client.feedback(task, proposal == truth)
    return dict(total=count, retries=retries, raw=raw, verified=assisted, regressions=regressions, failed=failed,
                qualified=not failed and not regressions and assisted >= count * 0.9)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/debug/xihe-mcp")
    parser.add_argument("--local", required=True, nargs=2, metavar=("PORT","MODEL"))
    parser.add_argument("--seed", type=int, default=82017)
    parser.add_argument("--count", type=int, default=20)
    parser.add_argument("--retry", action="store_true", help="allow a single fresh attempt on incomplete generation")
    opts = parser.parse_args()
    if opts.count < 1:
        parser.error("expected positive count")
    port, model = opts.local
    with Xihe(opts.binary, local=(int(port), model), max_output_tokens=1024) as client:
        result = evaluate(client, opts.seed, opts.count, opts.retry)
    print(json.dumps(dict(result, model=model, seed=opts.seed)))
    sys.exit(int(not result["qualified"]))
