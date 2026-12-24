"""Recompute paired metrics from isolated task trials without storing task payloads."""

import argparse
import json
import math
from collections import Counter, defaultdict
from pathlib import Path


def report(trial):
    pairs = defaultdict(dict)
    clusters = {}
    apps = defaultdict(list)
    models = set()
    complete = True
    preparation = []
    sites = {}
    trial_id = trial.get("experiment")
    known_trial = trial_id in ("replica-v1", "drill-v1")
    for row in trial["rows"]:
        if row["verdict"] not in ("pass", "fail", "pending"):
            raise ValueError("invalid verdict")
        if row["verdict"] == "pass" and (
            row["status"] != "Finished" or row["spend"]["denied"]
        ):
            raise ValueError("unclean success")
        models.update(row["models"])
        complete &= bool(row["models"]) and len(row["models"]) == row["spend"]["turns"]
        if row["split"] not in ("discovery", "validation", "holdout"):
            raise ValueError("unknown split")
        if row["split"] != "holdout":
            preparation.append(row)
            if known_trial and row["split"] == "discovery":
                site = row["id"].rsplit("-", 1)[0]
                sites.setdefault(site, len(sites))
            continue
        key, arm = row["id"], row["arm"]
        # The v1 suite has a single held-out question template.
        cluster = row.get("cluster", trial_id or "unknown")
        if (
            not cluster
            or clusters.setdefault(key, cluster) != cluster
            or arm in pairs[key]
        ):
            raise ValueError("inconsistent cluster or duplicate pair")
        pairs[key][arm] = int(row["verdict"] == "pass")
        apps[arm].append(row)
    n = len(pairs)
    if not n or any(set(p) != set("ABC") for p in pairs.values()):
        raise ValueError("missing assigned arm")
    complete &= len(models) == 1 and all(m.strip() for m in models)

    policy = None
    if known_trial:
        expected = {f"{site}-{i:02}" for site in sites for i in range(7, 11)}
        if (
            set(pairs) != expected
            or len(sites) != 2
            or len(trial["strategies"]) != len(sites)
        ):
            raise ValueError("missing assigned case or site")
        offered, matched = 0, 0
        for row in apps["C"]:
            site = row["id"].rsplit("-", 1)[0]
            strategy = trial["strategies"][sites[site]]
            if strategy["selected"]:
                if not strategy["candidate"]:
                    raise ValueError("empty strategy")
                offered += 1
                matched += int(row["trace"] == strategy["candidate"])
        policy = {
            "offered": offered,
            "matching_traces": matched,
            "fallback": n - offered,
        }

    if trial_id == "routing-1":
        strategies = trial["strategies"]
        expected = {f"{site}-holdout-{i}" for site in strategies for i in range(10)}
        if (
            len(strategies) != 10
            or set(pairs) != expected
            or len(set(clusters.values())) != 5
        ):
            raise ValueError("missing assigned matrix case")
        offered = matched = 0
        for arm, rows in apps.items():
            for row in rows:
                site = row["site"]
                if not row["id"].startswith(site + "-holdout-"):
                    raise ValueError("site drift")
                active = strategies[site]
                learned = active["candidate"] if active["selected"] else None
                if row["hint"] != {"A": None, "B": "A", "C": learned}[arm]:
                    raise ValueError("strategy drift")
                if arm == "C" and learned:
                    offered += 1
                    matched += int(row["trace"] == [learned])
        policy = {
            "offered": offered,
            "matching_traces": matched,
            "fallback": n - offered,
        }

    def compare(other):
        differences = [v["C"] - v[other] for v in pairs.values()]
        delta = sum(differences) / n
        # Bounded independent cluster means in [-1,1]. Small samples stay inconclusive.
        weights = [size / n for size in Counter(clusters.values()).values()]
        radius = math.sqrt(2 * math.log(40) * sum(w * w for w in weights))
        lo, hi = max(-1, delta - radius), min(1, delta + radius)
        return {
            "gains": differences.count(1),
            "regressions": differences.count(-1),
            "net_pp": round(delta * 100, 3),
            "conservative_95_pp": [lo * 100, hi * 100],
            "positive_evidence": complete and lo > 0,
        }

    def metrics(rows):
        timings = sorted(row["elapsed_ms"] for row in rows)
        tokens = sum(
            r["spend"].get("input_tokens", 0) + r["spend"].get("output_tokens", 0)
            for r in rows
        )
        successes = sum(r["verdict"] == "pass" for r in rows)
        return {
            "tokens": tokens,
            "turns": sum(r["spend"]["turns"] for r in rows),
            "tokens_per_success": (tokens / successes if successes else None),
            "tool_calls": sum(r["spend"].get("tool_calls", 0) for r in rows),
            "outcomes": dict(Counter(r["verdict"] for r in rows)),
            "statuses": dict(Counter(r["status"] for r in rows)),
            "p95_ms": timings[math.ceil(0.95 * len(timings)) - 1],
            "denied": sum(r["spend"]["denied"] for r in rows),
        }

    return {
        "policy": policy,
        "preparation": metrics(preparation) if preparation else None,
        "cases": n,
        "clusters": len(set(clusters.values())),
        "model_attribution": complete,
        "arms": {a: metrics(r) for a, r in apps.items()},
        "C_vs_A": compare("A"),
        "C_vs_B": compare("B"),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("trial", type=Path)
    print(
        json.dumps(report(json.loads(parser.parse_args().trial.read_text())), indent=2)
    )
