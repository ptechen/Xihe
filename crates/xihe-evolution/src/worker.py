"""One offline EvolutionPipeline per explicitly enabled desktop model."""
import fcntl
import json
import os
from pathlib import Path
import re
import sys

# -I ignores the working directory, user packages and PYTHONPATH. Only the
# application-owned training modules next to this script are added to sys.path.
sys.path.insert(0, str(Path(__file__).parent))
os.umask(0o077)
wire = sys.stdout
sys.stdout = sys.stderr


def reply(**fields):
    print(json.dumps(fields, ensure_ascii=False), file=wire, flush=True)


class Problem(Exception):
    pass


def clean(text):
    if not isinstance(text, str) or not text.strip() or len(text) > 32768:
        raise Problem("每个问题和答案都需要有效文本，最长 32768 个字符")
    if re.search(r"-----BEGIN [^-]*PRIVATE KEY-----", text, re.I):
        raise Problem("样本包含私钥，请移除后再提交")
    for pattern in (
        r"(?i)\b(?:bearer\s+|(?:api[_-]?key|password|token|secret|密码|密钥)[\"']?\s*[:=：]\s*[\"']?)[^\s,;\"']+",
        r"\b(?:sk-|gh[opusr]_|github_pat_)[A-Za-z0-9_-]{8,}",
        r"(?<![\w.+-])[\w.+-]+@[\w.-]+\.\w+",
        r"(?<!\d)(?:\+?86[- ]?)?1[3-9]\d{9}(?!\d)",
    ):
        text = re.sub(pattern, "[已脱敏]", text)
    return text.strip()


def approve(q, a):
    return clean(q), clean(a)


def imported_pairs(pipeline, lines):
    # Validate the whole batch before adding anything. The host has separately
    # approved these independent references, never live completions as holdouts.
    rows = {}
    for n, line in enumerate(lines.splitlines(), 1):
        if not line.strip():
            continue
        try:
            item = json.loads(line)
            q, a = approve(item["question"], item["answer"])
        except (ValueError, KeyError, TypeError):
            raise Problem(f"第 {n} 行需要 question 和 answer 两个文本字段")
        key = " ".join(q.split()).lower()
        old = pipeline.db.execute("SELECT a FROM samples WHERE key=?", (key,)).fetchone()
        if (old and old[0] != a) or (key in rows and rows[key][1] != a):
            raise Problem(f"第 {n} 行与已有答案冲突，未导入")
        rows[key] = (q, a)
    if not rows:
        raise Problem("请提供已独立审核的问答")
    return rows.values()


def check_glimmer_weights(path, model):
    """Read only safetensors headers. Missing or quantized exports cannot be enabled."""
    from safetensors import safe_open

    root = Path(path)
    expected = model.state_dict()
    if (root / "model.safetensors").is_file():
        files = ["model.safetensors"]
    else:
        index = json.loads((root / "model.safetensors.index.json").read_text())
        files = sorted(set(index["weight_map"].values()))
    for name in files:
        if Path(name).name != name or not name.endswith(".safetensors"):
            raise Problem("Glimmer 权重索引包含无效分片名")
        with safe_open(str(root / name), framework="pt") as shard:
            for key in shard.keys():
                tensor = shard.get_slice(key)
                layer = expected.pop(key, None)
                if layer is None or list(layer.shape) != tensor.get_shape():
                    raise Problem("Glimmer 权重形状与模型配置不匹配")
                if key.endswith(("q_proj.weight", "v_proj.weight")) and tensor.get_dtype() != "BF16":
                    raise Problem("需要 Glimmer BF16 权重，请勿使用量化导出文件")
    if expected:
        raise Problem("Glimmer 权重不完整，请检查所有分片")


class Desktop:
    def __init__(self, config):
        from xihe_pipeline import EvolutionPipeline
        from xihe_transformer import adapter_shape, local_spec, text_config
        import torch

        self.root = Path(config["root"])
        self.lock = (self.root / "owner.lock").open("a")
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Problem("此模型正在其他工作台中使用")
        device = "mps" if config["mps"] else "cpu"
        if device == "mps" and not torch.backends.mps.is_available():
            raise Problem("当前 Python 环境无法使用 MPS，请改用 CPU")
        torch.set_num_threads(min(4, os.cpu_count() or 1))
        if set(config) != {"root", "target", "glimmer", "mps"}:
            raise Problem("当前模型的训练配置无效")
        target = config["target"]
        if config.get("glimmer"):
            import transformers
            if not hasattr(transformers, "MuseGlimmerForConditionalGeneration"):
                raise Problem("Glimmer 1.5 需要支持 MuseGlimmer 的训练环境，请安装 transformers 5.18.0")

        cls, cfg, _ = local_spec(target)
        # Use the same model class as the trainer, without allocating the weights.
        with torch.device("meta"):
            model = cls.from_config(cfg, trust_remote_code=False)
        if cfg.model_type == "muse_glimmer":
            check_glimmer_weights(target, model)
        targets, max_rank = adapter_shape(model)
        if not targets:
            raise Problem("此模型缺少支持 LoRA 的注意力投影层")
        text = text_config(cfg)
        limit = text.max_position_embeddings
        self.structure = dict(family=cfg.model_type, glimmer=cfg.model_type == "muse_glimmer",
                              mps=config["mps"], layers=text.num_hidden_layers, width=text.hidden_size,
                              context=limit, targets=targets, max_rank=max_rank)
        self.pending_program = None
        self.program_label = ""
        del model
        self.pipeline = EvolutionPipeline.for_target(self.root, target, approve,
                                                     device=device, max_tokens=min(256, limit // 2))
        self.tickets = {}

    def status(self):
        p = self.pipeline
        with p.lock:
            counts = dict(p.db.execute("SELECT test, COUNT(*) FROM samples GROUP BY test"))
            route, versions = p.route, p.versions()
            current = route["current"] if route["state"] != "rollback" else None
            info = dict(train=counts.get(0, 0), holdout=counts.get(1, 0),
                        fresh=counts.get(0, 0) - route["processed"], running=p.running,
                        route=route["state"], current=current, versions=len(versions),
                        reviewed=route["reviewed"], accepted=route["accepted"])
            if versions:
                name, _, _, result = versions[-1]
                report = json.loads((self.root / name / "report.json").read_text())
                target = report["target"]
                info.update(latest=result, passed=target["passed"], evaluated=report["holdout"],
                            regressions=target["regressions"])
                info["program"] = self.describe(report.get("program"))
            if p.running:
                info["program"] = self.program_label
            if not p.running and p.training_status()["state"] in ("running", "queued"):
                info["message"] = "上次训练已中断，可手动重新启动。"
            if p.training_status()["state"] == "failed":
                info["message"] = "训练失败。请检查模型大小、注意力层、样本长度和可用内存后重试。"
            return info

    @staticmethod
    def describe(program):
        if not program:
            return "固定参数"
        rates = " → ".join(f"{n / 1_000_000:g}" for n in program["rates_ppm"])
        return f'Agent · {program["target"].upper()} · 秩 {program["rank"]} · {rates}'

    def training_context(self):
        p = self.pipeline
        info = self.status()
        if p.running or info["route"] == "canary":
            raise Problem("请等待当前训练或灰度验证结束")
        if info["fresh"] < p.batch or info["holdout"] < p.policy["minimum"]:
            raise Problem("至少需要 100 条新增训练样本与 20 条独立评测样本")
        parent = None
        if info["route"] == "active" and info["current"]:
            report = json.loads((self.root / info["current"] / "report.json").read_text())
            parent = dict(rank=report["rank"], target=report["target"].get("projection", "qv"))
        spec = dict(self.structure, fresh=info["fresh"], holdout=info["holdout"], parent=parent)
        snapshot = [p.route["generation"], info["current"], info["route"], info["train"], info["holdout"]]
        return spec, snapshot

    def command(self, req):
        p = self.pipeline
        op = req["op"]
        result = {}
        if op == "predict":
            with p.lock:
                answer, ticket, used = p.predict_routed(req["session"], req["messages"])
                release = p.route["current"] if ticket else p.route["previous"]
            if used:
                if not answer:
                    if ticket:
                        p.review(ticket, False)
                    raise Problem("进化模型没有生成完整回答，可缩短对话或关闭模型进化")
                if ticket:
                    if len(self.tickets) >= 4096:
                        self.tickets.pop(next(iter(self.tickets)))
                    self.tickets[req["turn"]] = ticket
                result.update(answer=answer, release=release)
        elif op == "review":
            ticket = self.tickets.pop(req["turn"], None)
            if ticket and p.current and ticket in p.current.pending:
                p.review(ticket, req["accepted"])
        elif op == "capture":
            if not p.capture(req["question"], req["answer"], accepted=True, online=True):
                raise Problem("样本已存在或属于独立评测分组，未添加")
        elif op == "import":
            with p.lock:
                count = sum(p.capture(q, a, accepted=True)
                            for q, a in imported_pairs(p, req["jsonl"]))
            if not count:
                raise Problem("没有可新增的样本")
            result["notice"] = f"已导入 {count} 条独立问答"
        elif op in ("training_context", "train"):
            with p.lock:
                spec, snapshot = self.training_context()
                if op == "training_context":
                    self.pending_program = snapshot
                    result.update(spec=spec, snapshot=snapshot)
                else:
                    program = req.get("program")
                    if program is not None and (req.get("snapshot") != snapshot or self.pending_program != snapshot):
                        raise Problem("生成指令期间样本或适配器发生变化，请重新开始训练")
                    self.pending_program = None
                    parent = spec["parent"] or {}
                    p.options.update(program=program, rank=parent.get("rank", min(8, spec["max_rank"])),
                                     projection=parent.get("target", spec["targets"][0]))
                    self.program_label = self.describe(program)
                    p.schedule()
        elif op == "rollback":
            if p.running or not self.status()["current"]:
                raise Problem("训练期间或没有发布版本时无法回滚")
            p.rollback()
            self.tickets.clear()
        elif op != "status":
            raise Problem("未知模型操作")
        result["status"] = self.status()
        if "notice" in result:
            result["status"]["message"] = result.pop("notice")
        return result


def main():
    try:
        worker = Desktop(json.loads(sys.stdin.readline()))
    except ImportError:
        reply(error="请配置包含 torch、transformers、numpy 和 safetensors 的 Python 环境")
        return
    except Problem as exc:
        reply(error=str(exc))
        return
    except Exception:
        reply(error="无法加载模型配置或本地版本，请检查模型目录、分词器和依赖")
        return
    reply()
    for line in sys.stdin:
        try:
            reply(**worker.command(json.loads(line)))
        except Problem as exc:
            reply(error=str(exc))
        except Exception:
            reply(error="本地模型操作失败，请检查样本冲突、上下文长度、模型兼容性和内存")


if __name__ == "__main__":
    main()
