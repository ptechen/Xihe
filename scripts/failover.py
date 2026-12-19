"""Three-process takeover drill. Uses disposable keys and a private Unix socket."""
import os
import signal
import socket
import subprocess
import tempfile
import time
from pathlib import Path

BINARY = Path("target/debug/examples/failover").resolve()


def issue(root, name):
    key, cert = root / (name + "-key.der"), root / (name + ".der")
    subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-outform", "DER",
                    "-out", key], check=True)
    subprocess.run(["openssl", "req", "-new", "-x509", "-keyform", "DER", "-key", key,
                    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                    "-addext", "basicConstraints=critical,CA:FALSE",
                    "-days", "1", "-outform", "DER", "-out", cert], check=True)


def endpoint():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return "127.0.0.1:" + str(listener.getsockname()[1])


def wait_for(condition, children, timeout=30):
    deadline = time.monotonic() + timeout
    while not condition():
        if time.monotonic() > deadline or any(p.poll() is not None for p in children):
            raise RuntimeError("takeover probe stopped before reaching expected state")
        time.sleep(0.1)


def probe(root):
    data = root / "pg"
    env = dict(os.environ, XIHE_PROBE_DATABASE_URL=(
        f"postgres://xihe@localhost:55431/postgres?host={root}&sslmode=disable"))
    for name in ("server", "worker"):
        issue(root, name)
    subprocess.run(["initdb", "-D", data, "-U", "xihe", "--auth-local=trust",
                    "--auth-host=reject"], stdout=subprocess.DEVNULL, check=True)
    ctl = ["pg_ctl", "-D", data, "-w", "-t", "30"]
    children = []

    def start(*args):
        process = subprocess.Popen([BINARY, *args], env=env)
        children.append(process)
        return process

    def query(text):
        return subprocess.check_output(["psql", "-XAt", "-h", root, "-p", "55431", "-U",
                                        "xihe", "-d", "postgres", "-c", text], text=True).strip()

    try:
        subprocess.run([*ctl, "-l", root / "pg.log", "-o",
                        f"-k {root} -p 55431 -c listen_addresses=''", "start"], check=True)
        a, b = endpoint(), endpoint()
        while b == a:
            b = endpoint()
        primary = start("coordinator", root, "first", a, "run")
        wait_for(lambda: query("select to_regclass('xihe_jobs')") == "xihe_jobs"
                 and query("select count(*) from xihe_jobs") == "16", children)
        standby = start("coordinator", root, "second", b, "run")
        worker = start("worker", root, "localhost", a, b)
        wait_for(lambda: query("select count(*) from xihe_jobs where state='running'") == "2",
                 children)
        primary.terminate()
        primary.wait(timeout=10)
        if standby.wait(timeout=90) != 0:
            raise RuntimeError("standby failed")
        if query("select node from xihe_primary") != "second":
            raise RuntimeError("takeover did not occur")
        if query("select count(*) from xihe_jobs where state='done' and output=prompt") != "16":
            raise RuntimeError("incomplete results")
        worker.send_signal(signal.SIGINT)
        if worker.wait(timeout=15) != 0:
            raise RuntimeError("worker failed")
    finally:
        for child in children:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=10)
        if (data / "postmaster.pid").exists():
            subprocess.run([*ctl, "-m", "fast", "stop"], check=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="xihe-probe-", dir="/tmp") as folder:
        probe(Path(folder))
