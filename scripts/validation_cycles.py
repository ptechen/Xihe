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
    for targets in (("test", "--all-features", "--no-run", "--test", "cluster", "--test", "learning"),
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
    from test_autonomy import Study
    from test_transformer import Transformer
    from test_xihe import TestXihe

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
        from check_planning import plans
        from xihe import Xihe
        seed = 82018 + index
        with Xihe(binaries["xihe-mcp"]) as client:
            for graph, truth in plans(seed, 20):
                if (client.verify_order(graph, truth) != truth
                        or client.verify_order(graph, truth[::-1]) != truth):
                    raise AssertionError("incorrect dependency order")
        return dict(seed=seed, graphs=20, proposals=40)

    active = 1 + 53 * (index - 1) % 10000
    stages = [
        cold_student,
        lambda: run_tests(Transformer("test_audited_holdout_and_transient_retry"),
                          Transformer("test_coalesce_and_retry"),
                          TestXihe("test_unclean_result_cannot_earn_positive_feedback")),
        lambda: run_tests(Transformer("test_small_decoder_distillation"),
                          Transformer("test_withdrawal_blocks_replay_and_stale_training")),
        lambda: rust_test("learning", "disk_cognition_reconciles_forgetting_before_the_next_question"),
        lambda: run_tests(Study, Transformer("test_autonomous_study_to_canary_without_self_promotion")),
        lambda: rust_test("cluster", "encrypted_workers_are_scoped_and_renew_while_running"),
        lambda: rust_test("cluster", "remote_graph_survives_primary_change_without_resubmission"),
        lambda: command(binaries["routing"], "10000", str(active), "12"),
        acceptance,
    ]
    ok = True
    if first == 79:
        from test_console import Console
        from test_distributed import Distributed
        stages = [
            lambda: run_tests(Study("test_failed_task_discovers_bounded_sanitized_questions_across_restart")),
            lambda: run_tests(Transformer("test_failed_queue_survives_restart_and_repeated_evidence"),
                              Transformer("test_epoch_resume_matches_uninterrupted_weights")),
            lambda: run_tests(Transformer("test_autonomous_study_to_canary_without_self_promotion"),
                              Transformer("test_withdrawal_blocks_replay_and_stale_training")),
            planning,
            lambda: run_tests(Study("test_failed_review_automatically_runs_a_fresh_experiment"),
                              Study("test_independent_strategy_search_rollback_and_recovery")),
            lambda: rust_test("cluster", "encrypted_workers_are_scoped_and_renew_while_running"),
            lambda: run_tests(Distributed),
            lambda: run_tests(Transformer("test_coordinated_recovery")),
            lambda: run_tests(Console),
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
        os.environ["XIHE_TEST_RECOVERY"] = "1"
        os.environ.setdefault("GLOO_SOCKET_IFNAME", "lo0" if sys.platform == "darwin" else "lo")
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
    args.output.mkdir(mode=0o700)
    binaries = build()
    os.environ.update(XIHE_MCP=binaries["xihe-mcp"], XIHE_PRODUCE=binaries["produce"])
    failed = 0
    for index in range(1, args.rounds + 1):
        with (args.output / f"cycle-{index:02d}.jsonl").open("x", encoding="utf-8") as log:
            ok = cycle(index, binaries, log, int(args.stages.split("-")[0]))
        failed += int(not ok)
        print(f"cycle={index} passed={ok}", flush=True)
    return int(failed != 0)


if __name__ == "__main__":
    sys.exit(main())
