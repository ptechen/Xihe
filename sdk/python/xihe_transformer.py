"""Offline causal-LM LoRA, teacher distillation and controlled rollout for Xihe."""
import hashlib
import json
import math
import secrets
import os
from pathlib import Path
from tempfile import TemporaryDirectory

import torch
from torch import nn
from torch.nn import functional as F
from safetensors import safe_open
from safetensors.torch import save_file, load_file
from transformers import AutoModelForCausalLM, AutoTokenizer

from xihe import StaleReviewTicket
from xihe_train import read_data


class LoRA(nn.Module):
    """Keep the original projection frozen, learn two low-rank matrices."""

    def __init__(self, projection, rank):
        super().__init__()
        self.base = projection.requires_grad_(False)
        self.left = nn.Linear(projection.in_features, rank, bias=False)
        self.right = nn.Linear(rank, projection.out_features, bias=False)
        nn.init.zeros_(self.right.weight)
        self.enabled = True

    def forward(self, x):
        out = self.base(x)
        if self.enabled:
            out = out + self.right(self.left(x.float())).to(out.dtype)
        return out


def attach(model, rank, *, adapt_head=False):
    if not 1 <= rank <= 256:
        raise ValueError("invalid rank")
    if type(adapt_head) is not bool:
        raise ValueError("invalid output adapter setting")
    if adapt_head and (not isinstance(getattr(model, "lm_head", None), nn.Linear)
                       or model.get_output_embeddings() is not model.lm_head):
        raise ValueError("expected a linear lm_head")
    model.requires_grad_(False)
    modules = {}
    for name, layer in list(model.named_modules()):
        if name.rsplit(".", 1)[-1] not in {"q_proj", "v_proj"}:
            continue
        if not isinstance(layer, nn.Linear):
            raise ValueError("unsupported projection")
        adapter = LoRA(layer, rank).to(layer.weight.device)
        model.set_submodule(name, adapter)
        modules[name] = adapter
    if not modules:
        raise ValueError("model has no supported attention projections")
    if adapt_head:
        model.lm_head = LoRA(model.lm_head, rank).to(model.lm_head.weight.device)
        modules["lm_head"] = model.lm_head
    return modules


def weights(modules):
    return {name + "." + side: getattr(module, side).weight
            for name, module in modules.items() for side in ("left", "right")}


def load_local(path, device):
    path = Path(path).resolve(strict=True)
    options = dict(local_files_only=True, trust_remote_code=False)
    tokenizer = AutoTokenizer.from_pretrained(path, **options)
    if tokenizer.eos_token_id is None:
        raise ValueError("model needs an end token")
    model = AutoModelForCausalLM.from_pretrained(path, use_safetensors=True,
                                                 dtype="auto", **options)
    return model.to(device).eval(), tokenizer


def prompt_ids(tokenizer, question):
    if tokenizer.chat_template:
        return tokenizer.apply_chat_template([dict(role="user", content=question)],
                                             tokenize=True, add_generation_prompt=True)
    return tokenizer.encode(question + "\n", add_special_tokens=True)


def _tokenizer_config(tokenizer):
    # Chat templates and the roles of special tokens live outside tokenizer.json.
    return (tokenizer.backend_tokenizer.to_str(), tokenizer.chat_template,
            tokenizer.special_tokens_map, tokenizer.eos_token_id)


def _model_config(model):
    config = model.config.to_dict()
    # Workers may mount the same model directory at different local paths.
    config.pop("_name_or_path", None)
    return config


def sample(tokenizer, row, device, context):
    question, answer = row
    prefix = prompt_ids(tokenizer, question)
    answer_ids = tokenizer.encode(answer, add_special_tokens=False) + [tokenizer.eos_token_id]
    if not prefix or len(prefix) + len(answer_ids) > context:
        raise ValueError("empty prompt or context exceeded")
    ids = torch.tensor([prefix + answer_ids], device=device)
    start = len(prefix) - 1
    return ids[:, :-1], start, ids[0, start+1:]


def logits(model, x, start):
    return model(input_ids=x, use_cache=False).logits[0, start:].float()


def _save_epoch(path, identity, epoch, params, optimizer):
    tensors = {"rng": torch.get_rng_state()}
    for key, param in params.items():
        tensors[key] = param.detach().cpu()
        for field in ("exp_avg", "exp_avg_sq", "step"):
            tensors[key+"."+field] = optimizer.state[param][field].cpu()
    with TemporaryDirectory(dir=path.parent) as tmp:
        file = Path(tmp) / "state"
        save_file(tensors, str(file), metadata=dict(identity=identity, epoch=str(epoch)))
        os.replace(file, path)


def _restore_epoch(path, identity, params, optimizer):
    if not path.exists():
        return 0
    with safe_open(str(path), framework="pt") as file:
        meta = file.metadata()
        if meta["identity"] != identity:
            return 0
        with torch.no_grad():
            for key, param in params.items():
                param.copy_(file.get_tensor(key))
                for field in ("exp_avg", "exp_avg_sq", "step"):
                    value = file.get_tensor(key+"."+field)
                    optimizer.state[param][field] = value if field == "step" else value.to(param.device)
        torch.set_rng_state(file.get_tensor("rng"))
        return int(meta["epoch"])


def fit(model, adapters, tokenizer, rows, epochs, lr, context, teacher=None, *, resume=None, shards=None):
    params = weights(adapters)
    optimizer = torch.optim.AdamW(params.values(), lr=lr)
    device = next(model.parameters()).device
    start_epoch = _restore_epoch(*resume, params, optimizer) if resume else 0
    for epoch in range(start_epoch, epochs):
        batches = (shards.batches(len(rows)) if shards else
                   ((index, 1) for index in torch.randperm(len(rows)).tolist()))
        for index, width in batches:
            optimizer.zero_grad(set_to_none=True)
            if index is not None:
                x, start, label = sample(tokenizer, rows[index], device, context)
                pred = logits(model, x, start)
                loss = F.cross_entropy(pred, label)
                if teacher is not None:
                    with torch.no_grad():
                        target = logits(teacher, x, start)
                    soft = F.kl_div(F.log_softmax(pred / 2, dim=-1),
                                    F.softmax(target / 2, dim=-1), reduction="batchmean")
                    loss = loss * 0.5 + soft * 2
                if not torch.isfinite(loss):
                    raise ValueError("non-finite training loss")
                loss.backward()
            if shards:
                shards.reduce(params, width)
            nn.utils.clip_grad_norm_(list(weights(adapters).values()), 1.0,
                                     error_if_nonfinite=True)
            optimizer.step()
        if resume:
            _save_epoch(*resume, epoch + 1, params, optimizer)
    if not any(torch.count_nonzero(a.right.weight).item() for a in adapters.values()):
        raise ValueError("adapter did not update")


@torch.no_grad()
def generate(model, tokenizer, question, max_tokens=64):
    ids = prompt_ids(tokenizer, question)
    if not ids or len(ids) + max_tokens > model.config.max_position_embeddings:
        raise ValueError("context exceeded")
    x = torch.tensor([ids], device=next(model.parameters()).device)
    output = model.generate(input_ids=x, attention_mask=torch.ones_like(x),
                            do_sample=False, max_new_tokens=max_tokens,
                            pad_token_id=tokenizer.eos_token_id, eos_token_id=tokenizer.eos_token_id)
    result = output[0, len(ids):].tolist()
    if not result or result[-1] != tokenizer.eos_token_id:
        return None
    return tokenizer.decode(result[:-1], skip_special_tokens=True).strip() or None


def restore_weights(modules, version, tag):
    tensors = load_file(str(Path(version) / (tag + ".safetensors")))
    params = weights(modules)
    if params.keys() != tensors.keys():
        raise ValueError("adapter mismatch")
    with torch.no_grad():
        for k, p in params.items():
            if p.shape != tensors[k].shape or not torch.isfinite(tensors[k]).all():
                raise ValueError("invalid weights")
            p.copy_(tensors[k])


def train(data, version, teacher_path, student_path, *, rank=8, epochs=1,
          lr=0.001, device="cpu", max_tokens=64, seed=7, parent=None, adapt_head=False,
          checkpoint=None, distributed=False):
    """Train two adapters, then open the separate evaluation partition."""
    version = Path(version)
    if version.exists():
        raise FileExistsError(version)
    if epochs < 1 or not math.isfinite(lr) or lr <= 0 or max_tokens < 1:
        raise ValueError("invalid training parameters")
    torch.manual_seed(seed)
    rows = read_data(Path(data) / "train.jsonl")
    teacher, tok = load_local(teacher_path, device)
    student, other = load_local(student_path, device)
    tokenizer_config = _tokenizer_config(tok)
    if (tok.get_vocab() != other.get_vocab() or tokenizer_config != _tokenizer_config(other)
            or teacher.config.vocab_size != student.config.vocab_size):
        raise ValueError("distillation requires identical tokenizers and vocabulary")
    if student.num_parameters() >= teacher.num_parameters():
        raise ValueError("student must be smaller")
    context = min(teacher.config.max_position_embeddings, student.config.max_position_embeddings)
    teacher_modules = attach(teacher, rank)
    student_modules = attach(student, rank, adapt_head=adapt_head)
    previous = {}
    if parent is not None:
        prior = json.loads((Path(parent) / "report.json").read_text(encoding="utf-8"))
        if prior["student"].get("adapt_head", False) != adapt_head:
            raise ValueError("incompatible parent output adapter")
        for tag, modules, path in (("teacher", teacher_modules, teacher_path),
                                   ("student", student_modules, student_path)):
            if prior["rank"] != rank or prior[tag]["model"] != str(Path(path).resolve()):
                raise ValueError("incompatible parent adapter")
            restore_weights(modules, parent, tag)
            previous[tag] = {k: v.detach().clone() for k, v in weights(modules).items()}
    shards = None
    if distributed:
        from xihe_distributed import Shards
        if str(device) != "cpu" or checkpoint is not None:
            raise ValueError("distributed fits use CPU and a common immutable parent")
        shards = Shards()
        shards.agree([rows, seed, rank, epochs, lr, context, max_tokens,
                      tokenizer_config, _model_config(teacher)], teacher.state_dict())
        shards.agree([adapt_head, _model_config(student)], student.state_dict())

    def progress(tag):
        if checkpoint is None:
            return None
        path = Path(checkpoint)
        path.mkdir(mode=0o700, exist_ok=True)
        config = [tag, str(Path(teacher_path).resolve()), str(Path(student_path).resolve()),
                  str(Path(parent).resolve()) if parent else None, rank, epochs, lr, seed,
                  adapt_head, str(device)]
        digest = hashlib.sha256(json.dumps(config).encode())
        for item in rows:
            digest.update(json.dumps(item).encode())
        return path / (tag + ".safetensors"), digest.hexdigest()

    fit(teacher, teacher_modules, tok, rows, epochs, lr, context, resume=progress("teacher"), shards=shards)
    fit(student, student_modules, tok, rows, epochs, lr, context, teacher, resume=progress("student"), shards=shards)
    if shards:
        for modules in (teacher_modules, student_modules):
            shards.agree([], weights(modules))
        if shards.rank:
            return dict(worker=shards.rank, synchronized=True)
    test = read_data(Path(data) / "holdout.jsonl", holdout=True)
    report = dict(parent=Path(parent).name if parent else None, train=len(rows), holdout=len(test), rank=rank, seed=seed,
                  epochs=epochs, learning_rate=lr, max_tokens=max_tokens, workers=shards.size if shards else 1)

    def score(model, budget=max_tokens):
        return [generate(model, tok, q, budget) == a for q, a in test]

    with TemporaryDirectory(dir=version.parent) as temp:
        for tag, model, modules, path in (("teacher", teacher, teacher_modules, teacher_path),
                                          ("student", student, student_modules, student_path)):
            for a in modules.values():
                a.enabled = False
            base = score(model)
            for a in modules.values():
                a.enabled = True
            passed = score(model)
            tensors = {k: v.detach().to("cpu", copy=True).contiguous() for k, v in weights(modules).items()}
            if not all(torch.isfinite(v).all() for v in tensors.values()):
                raise ValueError("invalid adapter")
            # Compare the same held-out questions, including correct answers lost
            # despite gains elsewhere. The models are discarded after evaluation.
            incumbent = base
            if tag in previous:
                with torch.no_grad():
                    for key, param in weights(modules).items():
                        param.copy_(previous[tag][key])
                incumbent = score(model, prior["max_tokens"])
            lost = sum((b or i) and not c for b, i, c in zip(base, incumbent, passed))
            save_file(tensors, str(Path(temp) / (tag + ".safetensors")))
            report[tag] = dict(model=str(Path(path).resolve()), base=sum(base), passed=sum(passed),
                               adapt_head="lm_head" in modules, regressions=lost, incumbent=sum(incumbent),
                               parameters=sum(v.numel() for v in tensors.values()))
        (Path(temp) / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        os.rename(temp, version)
    return report


class Canary:
    """Host-side per-session canary for a reviewed, immutable model directory."""

    def __init__(self, version, tag="student", *, percent=5, minimum=20,
                 floor=0.9, device="cpu"):
        if tag not in ("student", "teacher") or not 0 < percent < 100 or minimum < 1 or not 0 < floor <= 1:
            raise ValueError("invalid rollout policy")
        report = json.loads((Path(version) / "report.json").read_text(encoding="utf-8"))
        info = report[tag]
        if (report["holdout"] < minimum or info["passed"] < info["base"] or info.get("regressions", 0)
                or info["passed"] / report["holdout"] < floor):
            raise ValueError("held-out quality gate failed")
        self.model, self.tokenizer = load_local(info["model"], device)
        self.adapters = attach(self.model, report["rank"], adapt_head=info.get("adapt_head", False))
        restore_weights(self.adapters, version, tag)
        self.percent, self.minimum, self.floor = percent, minimum, floor
        self.max_tokens = report["max_tokens"]
        self.pending = {}
        self.accepted = self.reviewed = 0
        self.state = "canary"
        import threading
        self.lock = threading.Lock()

    def predict(self, session, question, *, reviewable=True):
        """Return answer and a single-use opaque review ticket for candidate traffic."""
        with self.lock:
            bucket = int.from_bytes(hashlib.sha256(session.encode()).digest()[:8], "big") % 100
            enabled = self.state == "active" or (self.state == "canary" and bucket < self.percent)
            for a in self.adapters.values():
                a.enabled = enabled
            result = generate(self.model, self.tokenizer, question, self.max_tokens)
            if not enabled or not reviewable:
                return result, None
            ticket = secrets.token_hex(24)
            if len(self.pending) >= 4096:
                self.pending.pop(next(iter(self.pending)))
            self.pending[ticket] = result is not None
            return result, ticket

    def review(self, ticket, accepted):
        with self.lock:
            if type(ticket) is not str or type(accepted) is not bool:
                raise ValueError("invalid review")
            if ticket not in self.pending:
                raise StaleReviewTicket("stale review")
            completed = self.pending.pop(ticket)
            self.accepted += int(accepted and completed)
            self.reviewed += 1
            if self.reviewed >= self.minimum:
                next_state = "active" if self.accepted / self.reviewed >= self.floor else "rollback"
                if next_state != self.state:
                    self.state = next_state
                    self.pending.clear()
                self.accepted = self.reviewed = 0
            return self.state

    def rollback(self):
        with self.lock:
            self.state = "rollback"
            self.pending.clear()


if __name__ == "__main__":
    import argparse
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("data", "version", "teacher", "student"):
        cli.add_argument(name, type=Path)
    cli.add_argument("--device", default="cpu")
    cli.add_argument("--rank", type=int, default=8)
    cli.add_argument("--epochs", type=int, default=1)
    cli.add_argument("--adapt-head", action="store_true", help="also adapt the student's linear lm_head")
    cli.add_argument("--distributed", action="store_true", help="host-provisioned private torchrun group")
    opts = cli.parse_args()
    if opts.distributed:
        import torch.distributed as dist
        dist.init_process_group("gloo")
    try:
        result = train(opts.data, opts.version, opts.teacher, opts.student, rank=opts.rank,
                       device=opts.device, epochs=opts.epochs, adapt_head=opts.adapt_head,
                       distributed=opts.distributed)
        if opts.distributed and not dist.get_rank():
            from xihe_distributed import artifact_id
            result["artifact_id"] = artifact_id(opts.version)
        print(json.dumps(result))
    finally:
        if opts.distributed:
            dist.destroy_process_group()
