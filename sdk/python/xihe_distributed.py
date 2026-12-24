"""CPU gradient synchronization within a host-provisioned, private Gloo group."""
import hashlib
import json
import os
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

import torch
import torch.distributed as dist


def _artifact_files(directory):
    """Use fixed filenames and preserve the original distillation digest order."""
    def checked(name):
        path = Path(directory) / name
        if path.is_symlink() or not path.is_file():
            raise ValueError("invalid artifact file")
        return path

    report = checked("report.json")
    metadata = json.loads(report.read_text(encoding="utf-8"))
    if not isinstance(metadata, dict):
        raise ValueError("invalid artifact report")
    tags = metadata.keys() & {"target", "teacher", "student"}
    if tags == {"target"}:
        return report, checked("target.safetensors")
    if tags == {"teacher", "student"}:
        return report, checked("teacher.safetensors"), checked("student.safetensors")
    raise ValueError("invalid artifact layout")


def artifact_id(directory):
    digest = hashlib.sha256()
    for path in _artifact_files(directory):
        part = hashlib.sha256()
        with path.open("rb") as source:
            for block in iter(lambda: source.read(1024 * 1024), b""):
                part.update(block)
        digest.update(part.digest())
    return digest.hexdigest()


def import_artifact(directory, cache, approved_id):
    """Copy from a host-mounted store. Validate the copy against a separately approved ID."""
    cache = Path(cache)
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    with TemporaryDirectory(dir=cache) as tmp:
        for source in _artifact_files(directory):
            shutil.copyfile(source, Path(tmp) / source.name)
        actual = artifact_id(tmp)
        if actual != approved_id:
            raise ValueError("unapproved artifact")
        location = cache / actual
        if location.exists():
            if location.is_symlink() or artifact_id(location) != actual:
                raise ValueError("conflicting cached artifact")
        else:
            os.rename(tmp, location)
        return location


class Shards:
    def __init__(self):
        self.size, self.rank = dist.get_world_size(), dist.get_rank()
        if self.size < 2 or dist.get_backend() != "gloo":
            raise ValueError("expected a multi-worker Gloo group")

    def agree(self, config, tensors):
        """Check configuration, corpus and model equality without sending sample text."""
        digest = hashlib.sha256(json.dumps(config, sort_keys=True).encode())
        for name, tensor in sorted(tensors.items()):
            digest.update(json.dumps([name, list(tensor.shape), str(tensor.dtype)]).encode())
            digest.update(tensor.detach().cpu().contiguous().reshape(-1).view(torch.uint8).numpy())
        local = torch.tensor(list(digest.digest()), dtype=torch.uint8)
        peers = [torch.empty_like(local) for _ in range(self.size)]
        dist.all_gather(peers, local)
        if any(not torch.equal(local, other) for other in peers):
            raise ValueError("training workers disagree")

    def batches(self, count):
        order = torch.randperm(count)
        dist.broadcast(order, src=0)
        for offset in range(0, count, self.size):
            width = min(count - offset, self.size)
            index = int(order[offset + self.rank]) if self.rank < width else None
            yield index, width

    def reduce(self, params, width):
        for param in params.values():
            if param.grad is None:
                param.grad = torch.zeros_like(param)
            dist.all_reduce(param.grad)
            param.grad.div_(width)
