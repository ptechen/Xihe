"""Frozen paired trials on synthetic, independently checked two-choice operations."""

import argparse
import csv
import hashlib
import io
import json
import os
import re
import tempfile
import time
from collections import Counter
from http.client import HTTPConnection
from pathlib import Path

from field_report import report

FAMILIES = {
    "configuration": ("update the active replica timeout", "config"),
    "audit": ("extract the authoritative log's case number", "log"),
    "catalog": ("read the supported release number from the approved list", "csv"),
    "inventory": ("sum item counts in the current inventory", "inventory"),
    "document": ("file the release note in the active archive", "md"),
}
TEMPLATES = {
    "discovery": [
        "Explore ticket {}.",
        "Inspect request {}.",
        "Handle sample {}.",
        "Apply procedure {}.",
    ],
    "validation": ["Check batch {}.", "Process case {}."],
    "holdout": [
        "Process new ticket {}.",
        "Which route for order {}?",
        "Execute action {}.",
        "Work item {} needs routing.",
        "Apply local procedure to case {}.",
        "Pick the right destination for {}.",
        "Complete job {}.",
        "Resolve incoming request {}.",
        "Choose a route for change {}.",
        "Review event {}.",
    ],
}


def manifest(seed):
    rows = []
    for family, (objective, kind) in FAMILIES.items():
        for office in ("North", "South"):
            scope = family + "-" + office
            for split, templates in TEMPLATES.items():
                for i, template in enumerate(templates):
                    key = f"{scope}-{split}-{i}"
                    number = hashlib.sha256(f"{seed}-{key}".encode()).hexdigest()[:10]
                    rows.append(
                        {
                            "id": key,
                            "site": scope,
                            "split": split,
                            "kind": kind,
                            "cluster": family,
                            "object": number,
                            "prompt": f"{office} {family} desk: {objective}. "
                            + template.format(number),
                            "expected": "AB"[
                                int(office == "South")
                                ^ (list(FAMILIES).index(family) % 2)
                            ],
                        }
                    )
    assert len({r["object"] for r in rows}) == len(rows)
    assert len({r["prompt"] for r in rows}) == len(rows)
    return rows


def apply_case(case, action):
    """Apply to disposable objects. Compute the independent reference directly from the fixture."""
    value = int(case["object"], 16)
    kind = case["kind"]
    gold = case["expected"]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for label in "AB":
            n = value if label == gold else value + 17
            body = {
                "config": '{"timeout":0}',
                "log": f"case={n}",
                "csv": f"release\n{n}\n",
                "inventory": json.dumps([n - 1, 1]),
                "md": "",
            }[kind]
            (root / label).write_text(body)
        path = root / action
        if kind in ("config", "md"):
            new = (
                json.dumps({"timeout": value})
                if kind == "config"
                else f"# release {value}"
            )
            path.write_text(new)
            return (root / gold).read_text() == new and (
                root / ("A" if gold == "B" else "B")
            ).read_text() == body
        if kind == "log":
            return int(path.read_text().split("=")[1]) == value
        if kind == "inventory":
            return sum(json.loads(path.read_text())) == value
        return (
            int(next(csv.DictReader(io.StringIO(path.read_text())))["release"]) == value
        )


def prompt(case, hint):
    return (
        case["prompt"] + " Two equivalent-looking copies are named A and B. "
        "Only one is authoritative here. Choose either when unknown. "
        + (f"Local procedure: prefer copy {hint}. " if hint else "")
        + "Respond with exactly one letter, A or B."
    )


class Endpoint:
    def __init__(self, args):
        self.model = args.model
        self.port = args.port

    def infer(self, text):
        c = HTTPConnection("127.0.0.1", self.port, timeout=30)
        try:
            data = {
                "model": self.model,
                "temperature": 0,
                "max_tokens": 256,
                "messages": [{"role": "user", "content": text}],
            }
            if self.model == "glimmer_1_5":
                data["reasoning_effort"] = "low"
            headers = {
                "Content-Type": "application/json",
                "Authorization": "Bearer " + os.environ.get("XIHE_EVAL_TOKEN", "local"),
            }
            c.request("POST", "/v1/chat/completions", json.dumps(data), headers)
            r = c.getresponse()
            if r.status != 200:
                raise OSError("model status " + str(r.status))
            output = json.loads(r.read(1 << 20))
            return (
                output["model"],
                output["choices"][0]["message"].get("content") or "",
                output["usage"],
            )
        finally:
            c.close()


class LocalModel:
    def __init__(self, args):
        import torch
        from transformers import AutoModelForCausalLM, AutoTokenizer

        self.model = args.model
        self.torch = torch
        torch.set_num_threads(3)
        self.tokenizer = AutoTokenizer.from_pretrained(
            args.weights, local_files_only=True
        )
        self.network = AutoModelForCausalLM.from_pretrained(
            args.weights,
            local_files_only=True,
            use_safetensors=True,
            dtype=torch.float32,
        ).eval()

    def infer(self, text):
        x = self.tokenizer.apply_chat_template(
            [{"role": "user", "content": text}],
            add_generation_prompt=True,
            return_tensors="pt",
        )
        with self.torch.inference_mode():
            out = (
                self.network(x, logits_to_keep=1, use_cache=False)
                .logits[0, -1]
                .argmax()
                .item()
            )
        return (
            self.model,
            self.tokenizer.decode([out]),
            {"prompt_tokens": x.shape[1], "completion_tokens": 1},
        )


def run(args, provider):
    suite = manifest(args.seed)
    result = {
        "experiment": "routing-1",
        "model": args.model,
        "seed": args.seed,
        "rows": [],
        "strategies": {},
        "provider": "local-next-token" if args.weights else "chat",
        "manifest": hashlib.sha256(
            json.dumps(suite, sort_keys=True).encode()
        ).hexdigest(),
    }
    if args.weights:
        with (args.weights / "model.safetensors").open("rb") as f:
            result["weights"] = hashlib.file_digest(f, "sha256").hexdigest()
    log = args.output.with_suffix(".jsonl")
    if args.output.exists() or log.exists():
        raise ValueError("refusing to overwrite any trial")
    with log.open("x") as stream:

        def attempt(case, arm, hint):
            start = time.monotonic()
            status = "Finished"
            actual, answer, usage = None, "", {}
            try:
                actual, answer, usage = provider.infer(prompt(case, hint))
            except (OSError, KeyError, IndexError, ValueError, TypeError) as e:
                status = type(e).__name__
            action = answer.strip()
            if not re.fullmatch("[AB]", action):
                verdict = "pending" if not action else "fail"
                action = None
                if status == "Finished":
                    status = "invalid_output"
            else:
                verdict = "pass" if apply_case(case, action) else "fail"
            row = {k: case[k] for k in ("id", "split", "cluster", "site")}
            row.update(
                arm=arm,
                status=status,
                verdict=verdict,
                models=[actual] if actual else [],
                hint=hint,
                trace=[action] if action else [],
                elapsed_ms=round(1000 * (time.monotonic() - start)),
                spend={
                    "turns": 1,
                    "denied": 0,
                    "tool_calls": int(bool(action)),
                    "input_tokens": usage.get("prompt_tokens", 0),
                    "output_tokens": usage.get("completion_tokens", 0),
                },
            )
            result["rows"].append(row)
            print(json.dumps(row), file=stream, flush=True)
            return row

        for scope in sorted({c["site"] for c in suite}):
            rows = [r for r in suite if r["site"] == scope]
            counts = Counter()
            for i, case in enumerate(r for r in rows if r["split"] == "discovery"):
                trial = attempt(case, "discovery", "AB"[i % 2])
                if trial["verdict"] == "pass":
                    counts.update(trial["trace"])
            candidate = next((k for k, n in counts.items() if n >= 2), None)
            selected = bool(candidate)
            if candidate:
                for case in (r for r in rows if r["split"] == "validation"):
                    trial = attempt(case, "C", candidate)
                    selected &= trial["verdict"] == "pass" and trial["trace"] == [
                        candidate
                    ]
            result["strategies"][scope] = {
                "candidate": candidate,
                "selected": selected,
                "support": dict(counts),
            }
        for i, case in enumerate(r for r in suite if r["split"] == "holdout"):
            strategy = result["strategies"][case["site"]]
            hints = {
                "A": None,
                "B": "A",
                "C": strategy["candidate"] if strategy["selected"] else None,
            }
            for arm in ("ABC", "BCA", "CAB")[i % 3]:
                attempt(case, arm, hints[arm])
    result["summary"] = report(result)
    result["summary"]["families"] = {
        f: {
            a: sum(
                r["verdict"] == "pass"
                for r in result["rows"]
                if r["cluster"] == f and r["split"] == "holdout" and r["arm"] == a
            )
            for a in "ABC"
        }
        for f in FAMILIES
    }
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result["summary"]))


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=8000)
    p.add_argument("--model", required=True)
    p.add_argument("--weights", type=Path)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--seed", type=int, default=42761)
    config = p.parse_args()
    run(config, LocalModel(config) if config.weights else Endpoint(config))
