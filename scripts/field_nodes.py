"""Two-choice inference on local safetensors. CPU-only loopback workers with bounded microbatches."""

import argparse
import hashlib
import json
import os
import queue
import resource
import subprocess
import sys
import threading
import time
from concurrent.futures import Future
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MODEL = "Qwen2.5-0.5B-Instruct"
PIN = "fdf756fa7fcbe7404d5c60e26bff1a0c8b8aa1f72ced49e7dd0210fe288fb7fe"


def rss():
    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * (
        1 if sys.platform == "darwin" else 1024
    )


def serve(args):
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    torch.set_num_threads(args.threads)
    with (args.weights / "model.safetensors").open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != PIN:
            raise ValueError("unexpected model")
    t = AutoTokenizer.from_pretrained(
        args.weights, local_files_only=True, padding_side="left"
    )
    net = AutoModelForCausalLM.from_pretrained(
        args.weights, local_files_only=True, use_safetensors=True, dtype=torch.float32
    ).eval()
    ids = [t.encode(v, add_special_tokens=False)[0] for v in ("A", "B")]
    work = queue.Queue(maxsize=256)

    def batches():
        with torch.inference_mode():
            while True:
                rows = [work.get()]
                deadline = time.monotonic() + 0.012
                while len(rows) < 32:
                    try:
                        rows.append(
                            work.get(timeout=max(0, deadline - time.monotonic()))
                        )
                    except queue.Empty:
                        break
                try:
                    prompts = [
                        t.apply_chat_template(
                            [{"role": "user", "content": text}],
                            tokenize=False,
                            add_generation_prompt=True,
                        )
                        for text, _ in rows
                    ]
                    x = t(
                        prompts,
                        padding=True,
                        return_tensors="pt",
                        add_special_tokens=False,
                    )
                    logits = net(**x, logits_to_keep=1, use_cache=False).logits[
                        :, -1, ids
                    ]
                    choices = logits.argmax(-1).tolist()
                    for i, (_, future) in enumerate(rows):
                        future.set_result(
                            {
                                "symbol": "AB"[choices[i]],
                                "model": MODEL,
                                "tokens": int(x["attention_mask"][i].sum()) + 1,
                            }
                        )
                except (
                    RuntimeError,
                    ValueError,
                    TypeError,
                    IndexError,
                    KeyError,
                ) as exc:
                    for _, future in rows:
                        if not future.done():
                            future.set_exception(exc)

    threading.Thread(target=batches, daemon=True).start()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def respond(self, data):
            payload = json.dumps(data).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            self.respond({"rss_bytes": rss(), "model": MODEL})

        def do_POST(self):
            try:
                n = int(self.headers.get("Content-Length", "0"))
                if not 0 < n < 256 or self.path != "/":
                    raise ValueError
                body = json.loads(self.rfile.read(n))
                if body["op"] not in ("read", "copy") or body["value"] not in (
                    "A",
                    "B",
                ):
                    raise ValueError
                future = Future()
                verb = "Choose the file" if body["op"] == "read" else "Copy the letter"
                work.put_nowait(
                    (
                        verb
                        + " "
                        + body["value"]
                        + ". Reply with that single uppercase letter.",
                        future,
                    )
                )
                self.respond(future.result(timeout=55))
            except (KeyError, TypeError, ValueError, queue.Full, TimeoutError):
                self.send_error(400)

    class Worker(ThreadingHTTPServer):
        request_queue_size = 128

    with Worker(("127.0.0.1", args.port), Handler) as server:
        print(server.server_port, flush=True)
        server.serve_forever()


def run(args):
    from http.client import HTTPConnection

    workers = []
    results = []
    try:
        ports = []
        for _ in range(args.nodes):
            p = subprocess.Popen(
                [
                    sys.executable,
                    "-B",
                    __file__,
                    "--serve",
                    "--weights",
                    str(args.weights),
                    "--threads",
                    str(args.threads),
                ],
                stdout=subprocess.PIPE,
                env={
                    **os.environ,
                    "HF_HUB_OFFLINE": "1",
                    "TOKENIZERS_PARALLELISM": "false",
                },
            )
            workers.append(p)
            ports.append(int(p.stdout.readline()))
        for size in args.sizes:
            urls = [f"http://127.0.0.1:{port}/" for port in ports]
            result = subprocess.run(
                [str(args.binary), "--real", str(size), *urls],
                capture_output=True,
                text=True,
                timeout=900,
                check=True,
            )
            data = json.loads(result.stdout)
            data["weights"] = PIN
            data["rust_rss_bytes"] = resource.getrusage(
                resource.RUSAGE_CHILDREN
            ).ru_maxrss * (1 if sys.platform == "darwin" else 1024)
            for port, node in zip(ports, data["nodes"], strict=True):
                conn = HTTPConnection("127.0.0.1", port, timeout=5)
                conn.request("GET", "/")
                node.update(json.loads(conn.getresponse().read()))
                conn.close()
            data["tokens_per_success"] = (
                sum(n["tokens"] for n in data["nodes"]) / data["success"]
                if data["success"]
                else None
            )
            print(json.dumps(data), flush=True)
            results.append(data)
            args.output.write_text(json.dumps(results, indent=2) + "\n")
    finally:
        for p in workers:
            p.terminate()
            p.wait()
            p.stdout.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--serve", action="store_true")
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--nodes", type=int, choices=range(1, 9), default=2)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--sizes", nargs="+", type=int, default=[100, 300, 1000])
    parser.add_argument("--weights", type=Path, default=Path("target/field-model"))
    parser.add_argument(
        "--binary", type=Path, default=Path("target/release/examples/field_load")
    )
    parser.add_argument("--output", type=Path, default=Path("target/real-nodes.json"))
    opts = parser.parse_args()
    if opts.serve:
        serve(opts)
    else:
        run(opts)
