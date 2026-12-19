"""Offline Llama fixtures. No checkpoint or tokenizer downloads."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import torch
from tokenizers import Tokenizer, models, pre_tokenizers
from transformers import LlamaConfig, LlamaForCausalLM, PreTrainedTokenizerFast
from xihe_pipeline import EvolutionPipeline
from xihe_train import read_data
from xihe_transformer import Canary, train


def fixture(path, width, *, warmup=40, distinct_ids=False):
    vocab = {v: i for i, v in enumerate(["<unk>", "<eos>", "sample", "color", "red", "blue", "R", "B"])}
    if distinct_ids:
        vocab.update({str(i): len(vocab) + i for i in range(250)})
    tk = Tokenizer(models.WordLevel(vocab, unk_token="<unk>"))
    tk.pre_tokenizer = pre_tokenizers.Whitespace()
    tok = PreTrainedTokenizerFast(tokenizer_object=tk, unk_token="<unk>", eos_token="<eos>")
    tok.save_pretrained(path)
    model = LlamaForCausalLM(LlamaConfig(vocab_size=len(vocab), hidden_size=width,
        intermediate_size=2*width, num_hidden_layers=1, num_attention_heads=2,
        num_key_value_heads=2, max_position_embeddings=64, eos_token_id=1, bos_token_id=None))
    # Give both frozen fixtures a known response format without opening any held-out data.
    opt = torch.optim.AdamW(model.parameters(), lr=0.01)
    x = torch.tensor([[2, 0, 3, 4, 6, 1], [2, 0, 3, 5, 7, 1]])
    for _ in range(warmup):
        opt.zero_grad()
        scores = model(input_ids=x[:, :-1]).logits[:, -2:]
        torch.nn.functional.cross_entropy(scores.flatten(0, 1), x[:, -2:].flatten()).backward()
        opt.step()
    model.save_pretrained(path, safe_serialization=True)


class Transformer(unittest.TestCase):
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

    def test_autonomous_study_to_canary_without_self_promotion(self):
        import json
        from unittest.mock import patch
        from xihe import Xihe
        from xihe_autonomy import StudyLoop, Topic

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
            topics = {"color": Topic(question, ("https://one.example/a", "https://two.example/b"),
                                     train=True)}
            study = StudyLoop(root, "trial", topics, lambda name, raw: json.loads(raw)["answer"],
                              verify, budget=1, pipeline=pipeline)
            try:
                with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"), demo=True) as client:
                    with patch("xihe_autonomy.fetch", return_value=json.dumps(dict(answer=answer))) as get:
                        self.assertEqual(study.tick(client=client, session="trial"), "scheduled")
                        self.assertEqual(get.call_count, 2)
                    self.assertEqual(pipeline.future.result(timeout=45), "canary")
                    self.assertEqual(pipeline.versions()[0][2], 1)
                    self.assertEqual(study.recall("color")["answer"], answer)
                    for _ in range(3):
                        self.assertTrue(study.practice(client, "color", session="trial")["accepted"])
                    self.assertFalse(pipeline.current.pending)
                    # Practice must not evict a customer's outstanding review even at capacity.
                    tickets = {str(i): True for i in range(4096)}
                    pipeline.current.pending.update(tickets)
                    self.assertEqual(pipeline.probe("trial", question), (answer, True))
                    self.assertEqual(pipeline.current.pending, tickets)
                    self.assertEqual(pipeline.route["reviewed"], 0)
                    self.assertEqual(pipeline.route["state"], "canary")
                    pipeline.rollback()
                    self.assertEqual(pipeline.predict("trial", question), (None, None))
            finally:
                study.close()
                pipeline.close()

    def test_cold_student(self):
        torch.manual_seed(10)
        torch.set_num_threads(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = root / "data"
            subprocess.run([os.environ.get("XIHE_PRODUCE", "target/debug/examples/produce"),
                            str(data)], check=True)
            teacher, student = root / "teacher", root / "student"
            fixture(teacher, 32, distinct_ids=True)
            fixture(student, 16, warmup=0, distinct_ids=True)
            report = train(data, root / "new", teacher, student, rank=4, max_tokens=4, lr=0.01, epochs=3)
            score = report["student"]
            print("cold student", score["base"], score["passed"], report["holdout"])
            self.assertGreater(score["passed"], score["base"])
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
            for i in range(2):
                answer, ticket = policy.predict("trial", "sample 161 color red")
                self.assertEqual(answer, "R")
                with self.assertRaises(ValueError):
                    policy.review(stale, False)
                policy.review(ticket, True)
                with self.assertRaises(ValueError):
                    policy.review(ticket, True)
            self.assertEqual(policy.state, "active")
            for i in range(2):
                _, ticket = policy.predict("other", "sample 162 color blue")
                policy.review(ticket, False)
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
            from xihe import Xihe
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
                with Xihe(os.environ.get("XIHE_MCP", "target/debug/xihe-mcp"), demo=True) as client:
                    decision = client.solve(q, session="trial", pipeline=run, verify=lambda q,a: a=="R")
                self.assertTrue(decision["captured"])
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
