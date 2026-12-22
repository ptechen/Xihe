"""Evaluate synthetic tasks through isolated local MCP sessions, without logging answers."""
import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import random
import statistics
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
from xihe import Xihe


CASES = {
    "arithmetic": [("Return just the integer value of 43 minus 19.", "24"),
                   ("Return just the product of 7 and 13.", "91")],
    "extraction": [('Return only the ID in {"rate":3,"id":"M52","name":"Ada"}.', "M52"),
                   ("只输出以下订单的城市名。订单号 123，城市 杭州，数量 2。", "杭州")],
    "planning": [("A must follow B. B must follow C. Return the three letters in order without spaces.", "CBA"),
                 ("Step Y needs Z, and X needs Y. Give only the first step's letter.", "Z")],
    "classification": [("Answer only even or odd for 287.", "odd"),
                       ("只输出正面或负面。用户评价是“很好用，十分满意”。", "正面")],
}


# Kept apart from the cases used while designing the candidate.
PLANNING_CHECK = [
    ("D depends on F. F depends on H. Return the three letters in order without spaces.", "HFD"),
    ("K must follow M. J must follow K. Give only the first step's letter.", "M"),
    ("Q is before P. R runs after P. Give just the last letter.", "R"),
    ("V requires U and W requires V. Which one runs second? Return only its letter.", "V"),
    ("T follows R. S follows T. Output only the ordered sequence with no separators.", "RTS"),
    ("B depends on G. G depends on E. What must run first? Output just its letter.", "E"),
]
PREREQUISITES = ("Resolve prerequisites first. If one activity follows or needs another, "
                 "the prerequisite must occur earlier. Check every edge silently. "
                 "Return only the requested letters with no punctuation.\n")


def chain_cases():
    """Fresh dependency chains with a single solution, independent of model output."""
    rng = random.Random(70478)
    cases = []
    for i in range(20):
        order = rng.sample("ABCDEFGHIJKLMNOPQRSTUVW", 4)
        edges = [f"{b} requires {a}" if rng.randrange(2) else f"{a} precedes {b}"
                 for a, b in zip(order, order[1:])]
        rng.shuffle(edges)
        target = i % 5
        request = ("Return the four letters in execution order without separators."
                   if target == 4 else "Return only the letter of the "
                   + ("first", "second", "third", "last")[target] + " step.")
        cases.append((". ".join(edges) + ". " + request,
                      "".join(order) if target == 4 else order[target]))
    return cases


def read_cases(path):
    """Read a host-reviewed JSONL set without copying prompts or answers into the report."""
    groups, seen = {}, set()
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            row = json.loads(line)
            group, question, expected = row["domain"], row["question"], row["expected"]
            if not all(isinstance(s, str) and s.strip() for s in (group, question, expected)):
                raise ValueError("empty evaluation field")
            key = " ".join(question.split()).casefold()
            if key in seen:
                raise ValueError("duplicate evaluation question")
            seen.add(key)
            groups.setdefault(group, []).append((question, expected))
    if not groups:
        raise ValueError("empty evaluation set")
    return groups


def attempt(client, group, question, expected):
    client.reset()
    started = time.monotonic()
    task = client.submit(question)
    status = client.run()
    elapsed = time.monotonic() - started
    if status["status"] == "failed":
        return False, elapsed, True
    if status["status"] != "finished":
        raise RuntimeError("incomplete task in " + group)
    correct = bool(status.get("clean")) and (status["answer"] or "").strip() == expected
    client.feedback(task, correct)
    return correct, elapsed, False


def valid_token_budgets(baseline, candidate):
    return all(n is None or (type(n) is int and 1 <= n <= 0xFFFF_FFFF) for n in (baseline, candidate))


def evaluate(binary, port, model, repeats=1, compare=False, baseline_tokens=None, candidate_tokens=None, planning=False, *, chains=False, cases_by_domain=None):
    if not valid_token_budgets(baseline_tokens, candidate_tokens):
        raise ValueError("token budgets must be positive 32-bit integers")
    compare_budgets = candidate_tokens is not None
    # Fixed host guidance, independent of the expected answer and domain.
    guidance = ("Solve the user request without calling tools. Check any prerequisites "
                "before deciding the order. Output only the requested raw value, "
                "preserving spelling, case and language. No quotes or explanation.\n")
    with ExitStack() as stack:
        def session(tokens):
            return stack.enter_context(Xihe(binary, local=(port, model), max_output_tokens=tokens))
        client = session(baseline_tokens)
        candidate_client = session(candidate_tokens) if compare_budgets else client
        compare = compare or compare_budgets or planning or chains
        groups = {"planning": PLANNING_CHECK} if planning else cases_by_domain or CASES
        if planning:
            guidance = PREREQUISITES
        if chains:
            groups = {"chains": chain_cases()}
            guidance = (PREREQUISITES + "For example: X requires Y. Z precedes Y. "
                        "Execution order ZYX. The second step is Y. "
                        "For the next task return only its requested answer.\n")
        result = {}
        for group, cases in groups.items():
            hits = gains = losses = failed = candidate_failures = 0
            timings, guided = [], []
            for i, (question, expected) in enumerate(cases * repeats):
                variants = [(client, question)]
                if compare:
                    variants.append((candidate_client, question if compare_budgets else guidance + question))
                # Counterbalance the order, including across repeated cases.
                repeat, index = divmod(i, len(cases))
                reverse = (index + repeat) % 2 == 1
                if reverse:
                    variants.reverse()
                runs = [attempt(c, group, q, expected) for c, q in variants]
                if reverse:
                    runs.reverse()
                correct, elapsed, error = runs[0]
                failed += int(error)
                hits += int(correct)
                timings.append(elapsed)
                if compare:
                    candidate, elapsed, error = runs[1]
                    candidate_failures += int(error)
                    guided.append(elapsed)
                    gains += int(candidate and not correct)
                    losses += int(correct and not candidate)
            outcome = dict(questions=len(cases), total=len(timings), passed=hits, failed=failed,
                           median_ms=round(1000 * statistics.median(timings)))
            if compare:
                outcome.update(guided_passed=hits + gains - losses, gains=gains, guided_failed=candidate_failures,
                               regressions=losses, guided_median_ms=round(1000 * statistics.median(guided)))
            result[group] = outcome
        return result


def meets_policy(domains, floor, compare):
    field = "guided_passed" if compare else "passed"
    qualified = bool(domains) and all(d["total"] > 0 and d[field] >= floor * d["total"] for d in domains.values())
    qualified &= not any(d.get("guided_failed" if compare else "failed", 0) for d in domains.values())
    if compare:
        qualified &= (not any(d["regressions"] for d in domains.values())
                      and any(d["gains"] for d in domains.values()))
    return qualified


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--binary", default="target/debug/xihe-mcp")
    cli.add_argument("--local", nargs=2, action="append", required=True, metavar=("PORT", "MODEL"))
    cli.add_argument("--repeat", type=int, default=1, help="independent sessions per case")
    cli.add_argument("--require-models", type=int, default=1, help="minimum distinct model IDs")
    cli.add_argument("--domain-floor", type=float, default=0, help="required fraction per domain")
    cli.add_argument("--compare", action="store_true",
                     help="require guided gains with no individual regressions")
    cli.add_argument("--baseline-tokens", type=int, help="baseline output budget per request")
    cli.add_argument("--candidate-tokens", type=int, help="compare the same prompts with another output budget")
    sets = cli.add_mutually_exclusive_group()
    sets.add_argument("--cases", type=Path, help="independent JSONL with domain, question and expected")
    sets.add_argument("--chain-check", action="store_true", help="20 four-step dependency questions")
    sets.add_argument("--planning-check", action="store_true", help="paired test on separate dependency questions")
    args = cli.parse_args()
    if not valid_token_budgets(args.baseline_tokens, args.candidate_tokens):
        cli.error("token budgets must be positive 32-bit integers")
    cases = read_cases(args.cases) if args.cases else None
    if args.planning_check or args.chain_check:
        args.compare = True
    if args.candidate_tokens is not None:
        if args.compare or args.baseline_tokens == args.candidate_tokens:
            cli.error("use a different budget without --compare")
        args.compare = True
    if args.repeat < 1 or args.require_models < 1 or not 0 <= args.domain_floor <= 1:
        cli.error("invalid validation budget")
    if len({name.strip() for _, name in args.local if name.strip()}) < args.require_models:
        cli.error("insufficient distinct models")
    passed = True
    for port, model in args.local:
        domains = evaluate(args.binary, int(port), model, args.repeat, args.compare, args.baseline_tokens, args.candidate_tokens, args.planning_check,
                           chains=args.chain_check, cases_by_domain=cases)
        valid = meets_policy(domains, args.domain_floor, args.compare)
        print(json.dumps(dict(model=model, domains=domains, baseline_tokens=args.baseline_tokens, candidate_tokens=args.candidate_tokens, floor=args.domain_floor, qualified=valid)))
        passed &= valid
    sys.exit(0 if passed else 1)
