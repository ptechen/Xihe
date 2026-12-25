"""Offline causal LM fixtures. No checkpoint or tokenizer downloads."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import torch
from tokenizers import Tokenizer, models, pre_tokenizers
from transformers import LlamaConfig, LlamaForCausalLM, PreTrainedTokenizerFast
from xihe_pipeline import EvolutionPipeline
from xihe_samples import read_data
from xihe_transformer import Canary, StaleReviewTicket, generate, logits, sample, train


def fixture_tokenizer(distinct_ids=False):
    vocab = {v: i for i, v in enumerate(["<unk>", "<eos>", "sample", "color", "red", "blue", "R", "B"])}
    if distinct_ids:
        vocab.update({str(i): len(vocab) + i for i in range(250)})
    tk = Tokenizer(models.WordLevel(vocab, unk_token="<unk>"))
    tk.pre_tokenizer = pre_tokenizers.Whitespace()
    return PreTrainedTokenizerFast(tokenizer_object=tk, unk_token="<unk>", eos_token="<eos>")


def fixture(path, width, *, warmup=40, distinct_ids=False, warmup_system=None):
    tok = fixture_tokenizer(distinct_ids)
    tok.save_pretrained(path)
    model = LlamaForCausalLM(LlamaConfig(vocab_size=len(tok), hidden_size=width,
        intermediate_size=2*width, num_hidden_layers=1, num_attention_heads=2,
        num_key_value_heads=2, max_position_embeddings=64, eos_token_id=1, bos_token_id=None))
    # Teach the response format without reading the held-out data. The desktop
    # also sends a system message, which changes the no-template prompt format.
    examples = []
    for color, answer in (("red", "R"), ("blue", "B")):
        question = f"sample id color {color}"
        examples.append((question, answer))
        if warmup_system:
            messages = [dict(role="system", content=warmup_system),
                        dict(role="user", content=question)]
            examples.append((messages, answer))
    rows = [sample(tok, pair, "cpu", model.config.max_position_embeddings) for pair in examples]
    labels = torch.cat([y for _, _, y in rows])
    opt = torch.optim.AdamW(model.parameters(), lr=0.01)
    for _ in range(warmup):
        opt.zero_grad()
        scores = torch.cat([logits(model, x, start) for x, start, _ in rows])
        torch.nn.functional.cross_entropy(scores, labels).backward()
        opt.step()
    model.save_pretrained(path, safe_serialization=True)


class Transformer(unittest.TestCase):
    def test_fused_projection_probe_and_fit(self):
        from transformers import GPTNeoXConfig, GPTNeoXForCausalLM
        from xihe_transformer import adapter_shape, attach, fit, probe_adapter
        tok = fixture_tokenizer()
        model = GPTNeoXForCausalLM(GPTNeoXConfig(vocab_size=len(tok), hidden_size=16,
            num_hidden_layers=1, num_attention_heads=2, intermediate_size=32,
            max_position_embeddings=64, rotary_pct=0.5, eos_token_id=1, bos_token_id=None)).eval()
        self.assertEqual(adapter_shape(model), (["fused"], 16))
        adapters = attach(model, 4, target="fused")
        self.assertEqual(list(adapters), ["gpt_neox.layers.0.attention.query_key_value"])
        before = {name: p.detach().clone() for name, p in model.named_parameters()}
        probe_adapter(model, adapters, tok, 64)
        for name, p in model.named_parameters():
            self.assertIsNone(p.grad)
            self.assertTrue(torch.equal(p, before[name]), name)
        fit(model, adapters, tok, [("color red", "R")], 1, 0.0003, 64)
        changed = [name for name, p in model.named_parameters() if not torch.equal(p, before[name])]
        self.assertTrue(changed)
        self.assertTrue(all(name.endswith((".left.weight", ".right.weight")) for name in changed))

    def test_generation_requires_nonblank_content_before_eos(self):
        from unittest.mock import Mock
        model = Mock()
        model.config.max_position_embeddings = 64
        model.parameters.side_effect = lambda: iter([torch.empty(0)])
        tokenizer = Mock(chat_template=None, eos_token_id=1)
        tokenizer.encode.return_value = [2]
        for tokens, decoded, expected in [
            ([1], "", None),
            ([0, 1], "", None),
            ([3, 1], " \n\t", None),
            ([4, 1], " answer \n", "answer"),
        ]:
            with self.subTest(tokens=tokens):
                model.generate.return_value = torch.tensor([[2, *tokens]])
                tokenizer.decode.return_value = decoded
                self.assertEqual(generate(model, tokenizer, "question", 4), expected)
                tokenizer.decode.assert_called_with(tokens[:-1], skip_special_tokens=True)

    def test_previous_model_failure_still_counts_as_routed(self):
        from contextlib import closing
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as tmp, closing(
                EvolutionPipeline(tmp, "", "", lambda q,a: (q,a))) as pipeline:
            pipeline.current = Mock(state="canary", percent=1)
            pipeline.previous = Mock()
            pipeline.previous.predict.return_value = None, None
            session = next(str(i) for i in range(100) if pipeline._serving(str(i)) is pipeline.previous)
            self.assertEqual(pipeline.predict_routed(session, "local only"), (None, None, True))
            pipeline.previous.predict.assert_called_once_with(session, "local only", reviewable=False)
            pipeline.previous = None
            self.assertEqual(pipeline.predict_routed(session, "baseline"), (None, None, False))

    def test_audited_holdout_and_transient_retry(self):
        import hashlib
        from unittest.mock import Mock
        prompts = ["example " + str(i) for i in range(50)]
        tests = [q for q in prompts if hashlib.sha256(q.encode()).digest()[0] < 51]
        train_q = next(q for q in prompts if q not in tests)
        with tempfile.TemporaryDirectory() as tmp:
            source = lambda: [(tests[0], "good"), (tests[1], "bad"), (train_q, "good")]
            run = EvolutionPipeline(tmp, "", "", lambda q,a: (q,a), minimum=1,
                                    validation_source=source, audit=lambda q,a:a=="good", retries=1)
            self.assertFalse(run.capture(tests[0], "good", accepted=True, online=True))
            self.assertFalse(run.capture(train_q, "bad", accepted=True, online=True))
            self.assertEqual(run.advance(), "waiting")
            self.assertEqual(run.db.execute("SELECT q,test FROM samples").fetchall(), [(tests[0],1)])
            run.advance = Mock(side_effect=[OSError("transient"),"waiting"])
            self.assertEqual(run.schedule().result(timeout=5), "waiting")
            self.assertEqual(run.advance.call_count, 2)
            run.close()

    def test_withdrawal_blocks_replay_and_stale_training(self):
        from unittest.mock import patch
        import hashlib
        with tempfile.TemporaryDirectory() as tmp:
            def pipeline():
                return EvolutionPipeline(tmp, "", "", lambda q,a: (q,a), batch=1, minimum=1)
            run = pipeline()
            prompts = ["text " + str(i) for i in range(100)]
            def held(q):
                return hashlib.sha256(q.encode()).digest()[0] < 51
            train_q = next(q for q in prompts if not held(q))
            test_q = next(q for q in prompts if held(q))
            for q in (test_q, train_q):
                self.assertTrue(run.capture(q, "a", accepted=True))
            def fit(*args, **opts):
                self.assertTrue(run.withdraw(train_q.upper()))
                return dict(student=dict(base=0, passed=1, regressions=0), holdout=1)
            with patch("xihe_pipeline.train", fit), patch.object(run, "_open"):
                self.assertEqual(run.advance(), "stale")
            self.assertEqual(run.versions()[0][-1], "stale")
            run.close()
            run = pipeline()
            self.assertEqual(run.route["state"], "base")
            self.assertFalse(run.capture(train_q, "a", accepted=True))
            self.assertTrue(run.withdraw(test_q))
            self.assertEqual(run.advance(), "waiting")
            self.assertEqual(run.db.execute("SELECT count(*) FROM samples").fetchone()[0], 0)
            run.close()

    def test_failed_queue_survives_restart_and_repeated_evidence(self):
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as root:
            def open_pipeline():
                return EvolutionPipeline(root, "", "", lambda q, a: (q, a))

            pipeline = open_pipeline()
            self.assertTrue(pipeline.capture("sample 2 color red", "R", accepted=True, source="topic"))
            pipeline.advance = Mock(side_effect=OSError("transient"))
            with self.assertRaises(OSError):
                pipeline.recover().result(timeout=5)
            self.assertEqual(pipeline.training_status(), dict(state="failed", failures=1))
            with self.assertRaises(OSError):
                pipeline.close()

            pipeline = open_pipeline()
            self.assertFalse(pipeline.capture("sample 2 color red", "R", accepted=True, source="topic"))
            self.assertEqual(pipeline.recover().result(timeout=5), "waiting")
            self.assertIsNone(pipeline.recover())
            self.assertTrue(pipeline.revoke_source("topic"))
            pipeline.close()

            pipeline = open_pipeline()
            self.assertEqual(pipeline.db.execute("SELECT count(*) FROM samples").fetchone()[0], 0)
            self.assertFalse(pipeline.capture("new sample", "R", accepted=True, source="topic"))
            pipeline.close()

    def test_epoch_resume_matches_uninterrupted_weights(self):
        from unittest.mock import patch
        from xihe_transformer import attach, fit, load_local, weights, _save_epoch
        torch.set_num_threads(1)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            fixture(path, 16, warmup=0)
            def run(resume):
                torch.manual_seed(91)
                model, tok = load_local(path, "cpu")
                modules = attach(model, 2)
                fit(model, modules, tok, [("color red","R"),("color blue","B")],
                    3, 0.01, 64, resume=resume)
                return weights(modules)
            reference = run(None)
            def abort(*args):
                _save_epoch(*args)
                raise OSError("power loss")
            state = (path / "state.safetensors","snapshot")
            with patch("xihe_transformer._save_epoch", abort), self.assertRaises(OSError):
                run(state)
            with patch("xihe_transformer._save_epoch", wraps=_save_epoch) as save:
                resumed = run(state)
                self.assertEqual(save.call_count,2)
            for name in reference:
                self.assertTrue(torch.equal(reference[name], resumed[name]))

    def test_coalesce_and_retry(self):
        import threading
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as tmp:
            run = EvolutionPipeline(tmp, "", "", lambda q, a: (q, a))
            gate, started = threading.Event(), threading.Event()
            def slow():
                started.set()
                self.assertTrue(gate.wait(5))
                return "waiting"
            run.advance = Mock(side_effect=slow)
            future = run.schedule()
            self.assertTrue(started.wait(5))
            for _ in range(100):
                self.assertIs(future, run.schedule())
            gate.set()
            self.assertEqual(future.result(timeout=10), "waiting")
            self.assertEqual(run.advance.call_count, 2)
            run.advance = Mock(side_effect=[RuntimeError("fit failed"), "waiting"])
            with self.assertRaisesRegex(RuntimeError, "fit failed"):
                run.schedule().result(timeout=5)
            self.assertEqual(run.schedule().result(timeout=5), "waiting")
            run.close()

    def test_approved_source_to_canary_without_self_promotion(self):
        from unittest.mock import patch
        from sqlite3 import OperationalError

        torch.manual_seed(10)
        torch.set_num_threads(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = root / "data"
            subprocess.run([os.environ.get("XIHE_PRODUCE", "target/debug/examples/produce"),
                            str(data)], check=True)
            teacher, student = root / "teacher", root / "student"
            fixture(teacher, 32)
            fixture(student, 16)
            question, answer = read_data(data / "train.jsonl")[0]
            held = read_data(data / "holdout.jsonl", True)
            approved = dict(held + [(question, answer)])
            def verify(q, a):
                return q in approved and approved[q] == a
            pipeline = EvolutionPipeline(root / "pipeline", teacher, student, lambda q,a: (q,a),
                                         validation_source=lambda: held, audit=verify, batch=1,
                                         minimum=2, percent=99, max_tokens=4, rank=2)
            try:
                self.assertTrue(pipeline.capture(question, answer, accepted=True, source="color"))
                self.assertEqual(pipeline.schedule().result(timeout=45), "canary")
                self.assertEqual(pipeline.versions()[0][2], 1)
                for _ in range(3):
                    self.assertEqual(pipeline.probe("trial", question), (answer, True))
                self.assertFalse(pipeline.current.pending)
                # Practice must not evict a customer's outstanding review even at capacity.
                tickets = {str(i): True for i in range(4096)}
                pipeline.current.pending.update(tickets)
                self.assertEqual(pipeline.probe("trial", question), (answer, True))
                self.assertEqual(pipeline.current.pending, tickets)
                self.assertEqual(pipeline.route["reviewed"], 0)
                self.assertEqual(pipeline.route["state"], "canary")
                ticket = pipeline.predict("trial", question)[1]
                with patch.object(pipeline, "_save", side_effect=OperationalError("busy")):
                    with self.assertRaises(OperationalError):
                        pipeline.review(ticket, True)
                self.assertEqual(pipeline.current.reviewed, 0)
                self.assertEqual(pipeline.review(ticket, True), "canary")
                ticket = pipeline.predict("trial", question)[1]
                with patch.object(pipeline, "_save", side_effect=OperationalError("busy")):
                    with self.assertRaises(OperationalError):
                        pipeline.review(ticket, True)
                self.assertEqual(pipeline.current.state, "canary")

                prediction, stale = pipeline.predict("trial", question)
                self.assertEqual(prediction, answer)
                self.assertEqual(pipeline.review(ticket, True), "active")
                with self.assertRaises(StaleReviewTicket):
                    pipeline.review(stale, True)
                self.assertEqual(pipeline.current.reviewed, 0)
                self.assertFalse(pipeline.current.pending)
                self.assertTrue(pipeline.revoke_source("color"))
                self.assertFalse(pipeline.capture(question, answer, accepted=True))
                self.assertEqual(pipeline.versions()[0][-1], "withdrawn")
                self.assertEqual(pipeline.predict("trial", question), (None, None))
            finally:
                pipeline.close()

    def test_cold_student(self):
        self.check_cold_student(10)

    def check_cold_student(self, seed):
        torch.manual_seed(seed)
        torch.set_num_threads(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = root / "data"
            subprocess.run([os.environ.get("XIHE_PRODUCE", "target/debug/examples/produce"),
                            str(data)], check=True)
            teacher, student = root / "teacher", root / "student"
            fixture(teacher, 32, distinct_ids=True)
            fixture(student, 16, warmup=0, distinct_ids=True)
            report = train(data, root / "new", teacher, student, rank=4, max_tokens=4, lr=0.01, epochs=3, adapt_head=True)
            score = report["student"]
            print("cold student", score["base"], score["passed"], report["holdout"])
            self.assertTrue(score["adapt_head"])
            self.assertFalse(report["teacher"]["adapt_head"])
            self.assertGreater(score["passed"], score["base"])
            policy = Canary(root / "new", percent=99)
            # Fresh IDs with both labels for every ID. No reliance on ID parity.
            hits = 0
            for i in range(161, 201):
                for color, expected in (("red", "R"), ("blue", "B")):
                    output, _ = policy.predict("trial", f"sample {i} color {color}", reviewable=False)
                    hits += output == expected
            print("fresh color checks", hits, 80)
            self.assertGreaterEqual(hits, 72)
            with self.assertRaisesRegex(ValueError, "incompatible parent output"):
                train(data, root / "bad", teacher, student, parent=root / "new", rank=4)
            self.assertEqual(score["regressions"], 0)

    def test_small_decoder_distillation(self):
        torch.manual_seed(10)
        torch.set_num_threads(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data, version = root / "data", root / "adapter"
            subprocess.run([os.environ.get("XIHE_PRODUCE", "target/debug/examples/produce"),
                            str(data)], check=True)
            teacher, student = root / "teacher", root / "student"
            fixture(teacher, 32)
            fixture(student, 16)
            report = train(data, version, teacher, student, max_tokens=4, rank=2)
            import json
            self.assertEqual(report["student"]["regressions"], 0)
            with tempfile.TemporaryDirectory() as bad:
                copy = dict(report, student=dict(report["student"], regressions=1))
                (Path(bad) / "report.json").write_text(json.dumps(copy))
                with self.assertRaisesRegex(ValueError, "quality gate"):
                    Canary(bad)
            print(report)
            self.assertGreater(report["teacher"]["parameters"], report["student"]["parameters"])
            self.assertEqual(report["student"]["passed"], report["holdout"])
            with self.assertRaises(ValueError):
                Canary(version, minimum=report["holdout"] + 1)
            with self.assertRaises(FileExistsError):
                train(data, version, teacher, student)
            policy = Canary(version, percent=99, minimum=2)
            previous = Canary(version, percent=99, minimum=2)
            _, stale = previous.predict("trial", "sample 161 color red")
            _, pending_canary = policy.predict("trial", "sample 161 color red")
            for i in range(2):
                answer, ticket = policy.predict("trial", "sample 161 color red")
                self.assertEqual(answer, "R")
                with self.assertRaises(ValueError):
                    policy.review(stale, False)
                policy.review(ticket, True)
                with self.assertRaises(ValueError):
                    policy.review(ticket, True)
            self.assertEqual(policy.state, "active")
            with self.assertRaises(ValueError):
                policy.review(pending_canary, True)
            # Reviews may arrive after a successful window for the same active version.
            tickets = [policy.predict(str(i), "sample 162 color blue")[1] for i in range(5)]
            self.assertEqual(policy.review(tickets[0], True), "active")
            self.assertEqual(policy.review(tickets[1], True), "active")
            self.assertEqual(policy.review(tickets[2], False), "active")
            self.assertEqual(policy.review(tickets[3], False), "rollback")
            with self.assertRaises(ValueError):
                policy.review(tickets[4], True)
            self.assertEqual(policy.state, "rollback")
            self.assertIsNone(policy.predict("trial", "sample 161 color red")[1])

            def pipeline():
                return EvolutionPipeline(root / "pipeline", teacher, student, lambda q,a: (q,a),
                                         batch=2, minimum=2, percent=99, max_tokens=4, rank=2)

            run = pipeline()
            self.assertFalse(run.capture("private", "answer", accepted=False))
            self.assertEqual(run.advance(), "waiting")
            for q, a in read_data(data / "train.jsonl") + read_data(data / "holdout.jsonl", True):
                self.assertTrue(run.capture(q, a, accepted=True))
                self.assertFalse(run.capture(q, a, accepted=True))
            self.assertEqual(run.schedule().result(timeout=45), "canary")
            self.assertEqual(run.review(run.predict("trial", "sample 161 color red")[1], True), "canary")
            stale = run.predict("trial", "sample 161 color red")[1]
            run.close()
            run = pipeline()
            with self.assertRaises(ValueError):
                run.review(stale, True)
            self.assertEqual(run.review(run.predict("trial", "sample 161 color red")[1], True), "active")
            self.assertEqual(run.advance(), "waiting")
            import threading
            from unittest.mock import patch
            import hashlib
            added = 0
            for i in range(200, 230):
                q = f"sample {i} color red"
                if hashlib.sha256(q.encode()).digest()[0] < 51:
                    self.assertFalse(run.capture(q, "R", accepted=True, online=True))
                elif added < 1:
                    self.assertTrue(run.capture(q, "R", accepted=True, online=True))
                    added += 1
                else:
                    break
            gate, started = threading.Event(), threading.Event()
            def blocked(*args, **kwargs):
                started.set()
                if not gate.wait(15):
                    raise RuntimeError("inference blocked")
                return train(*args, **kwargs)
            with patch("xihe_pipeline.train", blocked):
                answer, ticket = run.predict("trial", q)
                self.assertEqual(answer, "R")
                run.review(ticket, True)
                self.assertTrue(run.capture(q, answer, accepted=True, online=True))
                run.schedule()
                self.assertTrue(started.wait(5))
                try:
                    self.assertEqual(run.predict("trial", q)[0], "R")
                finally:
                    gate.set()
                self.assertEqual(run.future.result(timeout=45), "canary")
            first, second = run.versions()
            self.assertEqual(second[1], first[0])
            self.assertEqual(second[2], first[2]+2)
            run.rollback()
            self.assertEqual(run.versions()[-1][-1], "rollback")
            self.assertEqual(run.route["current"], first[0])
            for i in range(2):
                result = run.review(run.predict("trial", "sample 161 color red")[1], False)
            self.assertEqual(result, "rollback")
            run.close()
            run = pipeline()
            self.assertIsNone(run.predict("trial", "sample 161 color red")[1])
            run.close()


if __name__ == "__main__":
    unittest.main()
