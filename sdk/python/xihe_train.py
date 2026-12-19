"""Offline byte-level causal models for small, reviewed Xihe datasets. Requires NumPy."""
import argparse
import hashlib
import json
from pathlib import Path

import numpy as np

# The 256 bytes, end of answer, left padding and question separator.
END, PAD, SEP = 256, 257, 258
CONTEXT = 24
RANK = 6


def read_data(path, holdout=False):
    """Reject mixed partitions, ambiguous labels and duplicate prompts."""
    rows, seen = [], set()
    with Path(path).open(encoding="utf-8") as stream:
        for line in stream:
            entry = json.loads(line)
            if holdout:
                question, answer = entry["question"], entry["expected"]
            else:
                user, reply = entry["messages"]
                if user["role"] != "user" or reply["role"] != "assistant":
                    raise ValueError("expected user and assistant messages")
                question, answer = user["content"], reply["content"]
            if not isinstance(question, str) or not isinstance(answer, str):
                raise ValueError("expected text")
            key = " ".join(question.split()).lower()
            if not key or not answer.strip() or key in seen:
                raise ValueError("empty or repeated sample")
            if (hashlib.sha256(key.encode()).digest()[0] < 51) != holdout:
                raise ValueError("unexpected partition")
            seen.add(key)
            rows.append((question, answer))
    if not rows:
        raise ValueError("empty partition")
    return rows


def context(question):
    return [PAD] * CONTEXT + list(question.encode()[-CONTEXT:]) + [SEP]


def examples(rows):
    x, y = [], []
    for question, answer in rows:
        prefix = context(question)
        for token in [*answer.encode(), END]:
            x.append(prefix[-CONTEXT:])
            y.append(token)
            prefix.append(token)
    return np.asarray(x), np.asarray(y)


def init(rng, width):
    def matrix(n, m):
        return rng.normal(0, n ** -0.5, (n, m)).astype(np.float32)
    return dict(emb=matrix(259, 8) * 2, hidden=matrix(CONTEXT * 8, width),
                out=matrix(width, END + 1))


def mm(a, b):
    # Small fixed matrices. Keep results independent of the installed BLAS backend.
    return np.einsum("ij,jk->ik", a, b, optimize=False)


def forward(model, x):
    flat = model["emb"][x].reshape(len(x), -1)
    h = np.tanh(mm(flat, model["hidden"]))
    projection = model["out"]
    if "left" in model:
        projection = projection + mm(model["left"], model["right"])
    logits = mm(h, projection)
    return flat, h, logits


def softmax(z):
    exp = np.exp(z - z.max(axis=1, keepdims=True))
    return exp / exp.sum(axis=1, keepdims=True)


def fit(model, x, y, rng, epochs, teacher=None, adapter=False):
    """Adam optimization. For adapters the entire base remains frozen."""
    if adapter:
        model["left"] = rng.normal(0, 0.1, (len(model["out"]), RANK)).astype(np.float32)
        model["right"] = np.zeros((RANK, END + 1), dtype=np.float32)
    steps = 0
    moments = {}
    for _ in range(epochs):
        order = rng.permutation(len(x))
        for start in range(0, len(x), 64):
            idx = order[start:start + 64]
            inputs = x[idx]
            flat, h, logits = forward(model, inputs)
            dz = softmax(logits)
            dz[np.arange(len(idx)), y[idx]] -= 1
            if teacher is not None:
                # Hard-label cross entropy and KL divergence at temperature 2.
                target = softmax(forward(teacher, inputs)[2] / 2)
                dz = 0.5 * dz + (softmax(logits / 2) - target)
            dz /= len(idx)
            out_grad = mm(h.T, dz)
            if adapter:
                grads = dict(left=mm(out_grad, model["right"].T),
                             right=mm(model["left"].T, out_grad))
            else:
                dh = (mm(dz, model["out"].T)) * (1 - h * h)
                de = np.zeros_like(model["emb"])
                np.add.at(de, inputs, (mm(dh, model["hidden"].T)).reshape(*inputs.shape, -1))
                grads = dict(emb=de, hidden=mm(flat.T, dh), out=out_grad)
            steps += 1
            for name, grad in grads.items():
                m, v = moments.get(name, (0, 0))
                m, v = 0.9 * m + 0.1 * grad, 0.999 * v + 0.001 * grad * grad
                moments[name] = m, v
                model[name] -= 0.015 * (m / (1 - 0.9 ** steps)) / (
                    np.sqrt(v / (1 - 0.999 ** steps)) + 1e-8)
    if not all(np.isfinite(weights).all() for weights in model.values()):
        raise ValueError("nonfinite model")


def predict(model, question, limit=256):
    prefix = context(question)
    output = bytearray()
    for _ in range(limit + 1):
        token = int(forward(model, np.array([prefix[-CONTEXT:]]))[2].argmax())
        if token == END:
            return output.decode(errors="replace")
        output.append(token)
        prefix.append(token)
    return None


def load(path):
    with np.load(path, allow_pickle=False) as data:
        return {k: data[k] for k in data.files}


def train(data, version, base=None, seed=42):
    if version.exists():
        raise FileExistsError(version)
    rows = read_data(data / "train.jsonl")
    x, y = examples(rows)
    rng = np.random.default_rng(seed)
    frozen = load(base) if base else init(rng, 64)
    if set(frozen) != {"emb", "hidden", "out"}:
        raise ValueError("expected a frozen Xihe base model")
    if base is None:
        fit(frozen, x, y, rng, 2)
    teacher = frozen.copy()
    fit(teacher, x, y, rng, 20, adapter=True)
    if not np.any(teacher["right"]):
        raise ValueError("adapter did not update")
    student = init(rng, 16)
    fit(student, x, y, rng, 16, teacher=teacher)
    # No evaluation labels are loaded until optimization has ended.
    test = read_data(data / "holdout.jsonl", holdout=True)
    report = dict(train=len(rows), holdout=len(test), seed=seed)
    models = dict(base=frozen, adapted=teacher, student=student)
    for name, model in models.items():
        passed = sum(predict(model, q) == a for q, a in test)
        report[name] = dict(passed=passed, parameters=sum(p.size for p in model.values()))
    version.mkdir(mode=0o700)
    for name, model in models.items():
        np.savez(version / (name + ".npz"), **model)
    (version / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="command", required=True)
    build = actions.add_parser("train")
    build.add_argument("data", type=Path)
    build.add_argument("version", type=Path)
    build.add_argument("--base", type=Path)
    run = actions.add_parser("predict")
    run.add_argument("model", type=Path)
    run.add_argument("question")
    args = parser.parse_args()
    if args.command == "train":
        print(json.dumps(train(args.data, args.version, args.base)))
    else:
        print(json.dumps(predict(load(args.model), args.question), ensure_ascii=False))
