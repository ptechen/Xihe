"""Three-process takeover drill. Uses disposable keys and a private Unix socket."""
import os
import json
import signal
import socket
import subprocess
import tempfile
import time
from pathlib import Path

from _mcp import McpProbe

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
    for name in ("server", "worker", "control"):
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
        config = root / "control.json"
        config.write_text(json.dumps(dict(address=a, standby=[b], server="localhost",
                                          ca="server.der", certificate="control.der",
                                          key="control-key.der")), encoding="utf-8")
        def client():
            return McpProbe("target/debug/xihe-mcp", "--remote-cluster", config, "xihe-probe",
                            "--allow-submit", "--allow-manage", "--allow-monitor")

        with client() as c:
            if c.call("xihe_cluster", action="monitor", after=0)["cursor"] != 0:
                raise RuntimeError("unexpected prior events")
            if (c.call("xihe_cluster", action="capacity")["pending"] != 16
                    or not c.call("xihe_cluster", action="submit", id="cancel", prompt="probe")["inserted"]):
                raise RuntimeError("remote dispatch failed")
            if not c.call("xihe_cluster", action="cancel", id="cancel")["cancelled"]:
                raise RuntimeError("remote cancellation failed")
        standby = start("coordinator", root, "second", b, "run")
        worker = start("worker", root, "localhost", a, b)
        wait_for(lambda: query("select count(*) from xihe_jobs where state='running'") == "2",
                 children)
        primary.terminate()
        primary.wait(timeout=10)
        wait_for(lambda: query("select node from xihe_primary") == "second", [standby, worker])
        def listening():
            with socket.socket() as stream:
                return stream.connect_ex(("127.0.0.1", int(b.split(":")[1]))) == 0

        wait_for(listening, [standby, worker])
        with client() as c:
            events = c.call("xihe_cluster", action="monitor", after=0)
            if events["cursor"] < 4 or events["gap"] or not events["workers"]:
                raise RuntimeError("lost cluster events across failover")
            if (c.call("xihe_cluster", action="status", id="cancel")["state"] != "failed"
                    or not c.call("xihe_cluster", action="retry", id="cancel", new_id="retry")["inserted"]):
                raise RuntimeError("control state lost after takeover")
            if not c.call("xihe_cluster", action="cancel", id="retry")["cancelled"]:
                raise RuntimeError("standby cancellation failed")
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
