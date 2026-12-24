"""Repeat Xihe's local checks in stage order. Run from the repository root."""
import argparse
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import traceback
import unittest


def command(*args):
    proc = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True, timeout=900)
    if proc.returncode:
        raise RuntimeError(proc.stdout[-2000:])
    return proc.stdout.strip()


def build():
    """Use Cargo's actual executable paths, including non-default target directories."""
    binaries = {}
    for targets in (("test", "--all-features", "--no-run", "--test", "cluster", "--test", "learning",
                     "--test", "native_host", "--test", "native_desk", "--test", "mcp"),
                    ("build", "--features", "openai,postgres", "--bin", "xihe-mcp", "--example", "produce"),
                    ("build", "--features", "persist", "--release", "--example", "routing", "--example", "soak")):
        output = command("cargo", *targets, "--locked", "--offline", "-p", "xihe-ecs-agent",
                         "--message-format=json")
        for line in output.splitlines():
            if line.startswith("{"):
                event = json.loads(line)
                if event.get("executable"):
                    binaries[event["target"]["name"]] = event["executable"]
    return binaries


def run_tests(*tests):
    suite = unittest.TestSuite(unittest.defaultTestLoader.loadTestsFromTestCase(t)
                               if isinstance(t, type) else t for t in tests)
    log = io.StringIO()
    with redirect_stdout(log):
        result = unittest.TextTestRunner(stream=log).run(suite)
    if not result.wasSuccessful() or result.skipped or not result.testsRun:
        raise AssertionError(log.getvalue())
    return dict(passed=result.testsRun)


def cycle(index, binaries, log, first=70):
    from test_acceptance import Acceptance
    from test_transformer import Transformer

    def rust_test(name, case):
        output = command(binaries[name], case, "--exact", "--format", "pretty")
        if "test result: ok. 1 passed" not in output:
            raise AssertionError(output)
        return case

    def cold_student():
        seed = 99 + index
        stream = io.StringIO()
        with redirect_stdout(stream):
            Transformer().check_cold_student(seed)
        return dict(seed=seed, metrics=stream.getvalue().splitlines())

    def acceptance():
        return [run_tests(Acceptance), command(binaries["soak"], str(5000 + 250 * index), "1")]

    def planning():
        from check_planning import plans, verify_order
        from _mcp import McpProbe
        seed = 82018 + index
        with McpProbe(binaries["xihe-mcp"]) as client:
            for graph, truth in plans(seed, 20):
                if (verify_order(client, graph, truth) != truth
                        or verify_order(client, graph, truth[::-1]) != truth):
                    raise AssertionError("incorrect dependency order")
        return dict(seed=seed, graphs=20, proposals=40)

    active = 1 + 53 * (index - 1) % 10000
    stages = [
        cold_student,
        lambda: run_tests(Transformer("test_audited_holdout_and_transient_retry"),
                          Transformer("test_coalesce_and_retry")),
        lambda: run_tests(Transformer("test_small_decoder_distillation"),
                          Transformer("test_withdrawal_blocks_replay_and_stale_training")),
        lambda: rust_test("learning", "disk_cognition_reconciles_forgetting_before_the_next_question"),
        lambda: rust_test("native_host", "queue_requires_explicit_grant_and_replays_revocations"),
        lambda: rust_test("cluster", "encrypted_workers_are_scoped_and_renew_while_running"),
        lambda: rust_test("cluster", "remote_graph_survives_primary_change_without_resubmission"),
        lambda: command(binaries["routing"], "10000", str(active), "12"),
        acceptance,
    ]
    ok = True
    if first == 79:
        from test_distributed import Distributed
        stages = [
            lambda: rust_test("native_host", "discovery_deduplicates_public_questions_and_revocation_survives_restart"),
            lambda: run_tests(Transformer("test_failed_queue_survives_restart_and_repeated_evidence"),
                              Transformer("test_epoch_resume_matches_uninterrupted_weights")),
            lambda: run_tests(Transformer("test_approved_source_to_canary_without_self_promotion"),
                              Transformer("test_withdrawal_blocks_replay_and_stale_training")),
            planning,
            lambda: rust_test("native_host", "route_uses_verified_prefix_only_after_a_fresh_experiment"),
            lambda: rust_test("cluster", "encrypted_workers_are_scoped_and_renew_while_running"),
            lambda: run_tests(Distributed),
            lambda: rust_test("mcp", "runtime_restores_only_the_saved_sequence_in_a_fresh_process"),
            lambda: rust_test("native_desk", "approvals_resume_without_replaying_or_changing_scope"),
            acceptance,
        ]
    for stage, step in enumerate(stages, first):
        start = time.monotonic()
        try:
            record = dict(stage=stage, passed=True, result=step())
        except Exception:
            ok = False
            record = dict(stage=stage, passed=False, error=traceback.format_exc()[-2000:])
        record["seconds"] = round(time.monotonic() - start, 3)
        print(json.dumps(record), file=log, flush=True)
    return ok


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("output", type=Path, help="new private output directory")
    cli.add_argument("--rounds", type=int, default=20)
    cli.add_argument("--stages", choices=["70-78", "79-88"], default="70-78")
    args = cli.parse_args()
    if args.rounds < 1:
        cli.error("rounds must be positive")
    os.environ["HF_HUB_OFFLINE"] = "1"
    if args.stages == "79-88":
        os.environ.setdefault("GLOO_SOCKET_IFNAME", "lo0" if sys.platform == "darwin" else "lo")
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
    args.output.mkdir(mode=0o700)
    binaries = build()
    os.environ["XIHE_PRODUCE"] = binaries["produce"]
    failed = 0
    for index in range(1, args.rounds + 1):
        with (args.output / f"cycle-{index:02d}.jsonl").open("x", encoding="utf-8") as log:
            ok = cycle(index, binaries, log, int(args.stages.split("-")[0]))
        failed += int(not ok)
        print(f"cycle={index} passed={ok}", flush=True)
    return int(failed != 0)


if __name__ == "__main__":
    sys.exit(main())
