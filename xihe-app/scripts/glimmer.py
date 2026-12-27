"""Offline desktop smoke test with a disposable, two-layer MuseGlimmer."""
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

os.environ["HF_HUB_OFFLINE"] = "1"
import torch
from safetensors.torch import load_file
from tokenizers import Tokenizer, models, pre_tokenizers
from transformers import MuseGlimmerConfig, MuseGlimmerForConditionalGeneration, PreTrainedTokenizerFast

app = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(app.parent / "sdk/python"))
sys.path.insert(0, str(app.parent / "crates/xihe-studio/src/evolution"))
from worker import Desktop
from xihe_transformer import answer_end, load_local, prompt_ids, sample


def fixture(path):
    tokens = ["<unk>", "<eos>", "<|start|>", "<|message|>", "<|eot|>",
              "user", "assistant", "to", "=", "ok", "sample"]
    tk = Tokenizer(models.WordLevel({s: i for i, s in enumerate(tokens)}, unk_token="<unk>"))
    tk.pre_tokenizer = pre_tokenizers.Whitespace()
    tok = PreTrainedTokenizerFast(tokenizer_object=tk, unk_token="<unk>", eos_token="<eos>")
    tok.add_special_tokens({"additional_special_tokens": tokens[2:5]})
    tok.chat_template = ("{% for m in messages %}<|start|>{{ m.role }}<|message|>"
                         "{{ m.content }}<|eot|>{% endfor %}"
                         "{% if add_generation_prompt %}<|start|>assistant{% endif %}")
    tok.save_pretrained(path)
    config = MuseGlimmerConfig(
        text_config=dict(hidden_size=16, intermediate_size=32, num_attention_heads=2, head_dim=8,
                         num_key_value_heads=1, num_hidden_layers=2, max_position_embeddings=64,
                         vocab_size=len(tok), eos_token_id=1, bos_token_id=None),
        vision_config=dict(hidden_size=16, intermediate_size=32, num_attention_heads=2, num_hidden_layers=1),
        out_hidden_size=16, projector_hidden_size=16)
    MuseGlimmerForConditionalGeneration(config).save_pretrained(path)
    model, tok = load_local(path, "cpu")
    inputs, start, labels = sample(tok, ("sample 1", "ok"), "cpu", 64)
    assert prompt_ids(tok, "sample 1")[-5:] == [6, 7, 8, 5, 3]
    assert labels.tolist() == [9, answer_end(tok)] == [9, 4]
    optimizer = torch.optim.AdamW(model.parameters(), lr=0.01)
    for _ in range(40):
        optimizer.zero_grad()
        logits = model(input_ids=inputs, use_cache=False).logits[0, start:]
        torch.nn.functional.cross_entropy(logits, labels).backward()
        optimizer.step()
    model.bfloat16().save_pretrained(path)


def run(root):
    torch.manual_seed(42)
    torch.set_num_threads(1)
    path = root / "tiny"
    fixture(path)
    original = (path / "model.safetensors").read_bytes()
    config = dict(root=str(root), glimmer=True, target=str(path), mps=bool(os.getenv("XIHE_TEST_MPS")))
    worker = Desktop(config)
    data = "\n".join(json.dumps(dict(question=f"sample {n}", answer="ok")) for n in range(180))
    worker.command(dict(op="import", jsonl=data))
    worker.command(dict(op="train"))
    assert worker.pipeline.future.result(timeout=90) == "canary", worker.status()
    info = worker.status()
    assert info["regressions"] == 0 and info["passed"] == info["evaluated"]
    release = root / info["current"]
    weights = load_file(release / "target.safetensors")
    assert len(weights) == 8 and all(k.startswith("model.language_model.") for k in weights)
    assert any(t.count_nonzero() for k, t in weights.items() if k.endswith(".right"))
    assert not (release / "teacher.safetensors").exists()
    assert original == (path / "model.safetensors").read_bytes()
    worker.pipeline.close()
    worker.lock.close()
    worker = Desktop(config)
    query = dict(op="predict", session="16", turn="a", messages=[dict(role="user", content="sample 200")])
    assert worker.command(query)["answer"] == "ok"
    worker.command(dict(op="rollback"))
    assert "answer" not in worker.command(query)
    worker.pipeline.close()
    worker.lock.close()
    print("PASS MuseGlimmer BF16 text-only LoRA, independent evaluation, reload, prediction and rollback", info)


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        run(Path(tmp))
