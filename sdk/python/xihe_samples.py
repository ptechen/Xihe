"""Shared partition checks for the offline and desktop trainers."""
import hashlib
import json
from pathlib import Path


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
