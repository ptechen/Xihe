# /// script
# requires-python = ">=3.10"
# dependencies = ["base58>=2.1,<3", "cryptography>=44", "pyjwt>=2.10,<3", "httpx[http2]>=0.28,<1", "firebase-admin>=7,<8"]
# ///
"""Optional single-user wake gateway. Put behind a TLS reverse proxy with rate limits."""
import base64
import json
import os
import re
import sqlite3
import sys
import time
import uuid
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import base58
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

# Identity multihash containing the libp2p protobuf for an Ed25519 public key.
PREFIX = bytes.fromhex("002408011220")
BODY = "设备有新动态 · Device activity"


def public_key(peer):
    raw = base58.b58decode(peer)
    if len(raw) != 38 or not raw.startswith(PREFIX):
        raise ValueError("Expected an inline Ed25519 peer ID")
    return Ed25519PublicKey.from_public_bytes(raw[len(PREFIX):])


class Gateway:
    def __init__(self, path, allowed):
        if not allowed:
            raise ValueError("Set XIHE_PUSH_PEERS to comma-separated peer IDs")
        self.keys = {p: public_key(p) for p in allowed}
        self.db = sqlite3.connect(path)
        self.db.executescript("""
          PRAGMA secure_delete=ON;
          CREATE TABLE IF NOT EXISTS clients(
            peer TEXT PRIMARY KEY, platform TEXT, token TEXT UNIQUE, peers TEXT, last INTEGER);
          CREATE TABLE IF NOT EXISTS seen(id TEXT PRIMARY KEY, expires INTEGER);
        """)

    def accept(self, envelope):
        payload = envelope["payload"].encode("utf-8")
        msg = json.loads(payload)
        source = msg["source"]
        self.keys[source].verify(base64.b64decode(envelope["signature"], validate=True), payload)
        now = int(time.time())
        if (msg["protocol"] != "xihe.push/1" or type(msg["at"]) is not int
                or abs(msg["at"] - now) > 90):
            raise ValueError()
        nonce = str(uuid.UUID(msg["nonce"]))
        action = msg["action"]
        with self.db as db:
            db.execute("DELETE FROM seen WHERE expires < ?", (now,))
            db.execute("INSERT INTO seen VALUES(?, ?)", (source + nonce, now + 180))
            if action["type"] == "forget":
                db.execute("DELETE FROM clients WHERE peer=?", (source,))
            elif action["type"] == "register":
                platform, token, peers = action["platform"], action["token"], action["peers"]
                pattern = {"ios": r"[a-fA-F0-9]{32,256}", "android": r"[\w:.-]{16,4096}"}[platform]
                if (not re.fullmatch(pattern, token, re.ASCII) or not isinstance(peers, list)
                        or len(peers) > 16 or not all(isinstance(p, str) for p in peers)):
                    raise ValueError()
                db.execute("""INSERT INTO clients VALUES(?,?,?,?,0)
                        ON CONFLICT(peer) DO UPDATE SET platform=excluded.platform,
                        token=excluded.token, peers=excluded.peers""",
                           (source, platform, token, json.dumps(sorted(self.keys.keys() & set(peers)))))
            elif action["type"] == "wake":
                target = action["target"]
                client = db.execute("SELECT platform,token,peers,last FROM clients WHERE peer=?",
                                    (target,)).fetchone()
                if (source == target or target not in self.keys or not client
                        or source not in json.loads(client[2])):
                    raise ValueError()
                if now - client[3] >= 60:
                    db.execute("UPDATE clients SET last=? WHERE peer=?", (now, target))
                    return client[:2]
            else:
                raise ValueError()
        return None


def deliver(platform, token):
    if platform == "android":
        import firebase_admin
        from firebase_admin import messaging
        try:
            firebase_admin.get_app()
        except ValueError:
            firebase_admin.initialize_app(options={"httpTimeout": 8})
        messaging.send(messaging.Message(
            notification=messaging.Notification(title="Xihe", body=BODY),
            android=messaging.AndroidConfig(ttl=3600, collapse_key="xihe"),
            token=token))
        return
    import httpx
    import jwt
    env = os.environ
    host = "api.sandbox.push.apple.com" if env.get("APNS_SANDBOX") == "1" else "api.push.apple.com"
    auth = jwt.encode({"iss": env["APNS_TEAM_ID"], "iat": int(time.time())},
                      Path(env["APNS_KEY_PATH"]).read_bytes(), algorithm="ES256",
                      headers={"kid": env["APNS_KEY_ID"]})
    headers = {"authorization": "bearer " + auth, "apns-push-type": "alert",
               "apns-topic": env.get("APNS_TOPIC", "com.app.xihe-app"), "apns-collapse-id": "xihe"}
    with httpx.Client(http2=True, timeout=8) as client:
        client.post(f"https://{host}/3/device/{token}", headers=headers, json={
            "aps": {"alert": {"title": "Xihe", "body": BODY}, "sound": "default"}
        }).raise_for_status()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass  # No access logs or token-bearing provider errors.

    def do_POST(self):
        self.connection.settimeout(5)
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if self.path != "/push" or not 0 < length <= 16384:
                raise ValueError()
            client = self.server.gateway.accept(json.loads(self.rfile.read(length)))
        except (ValueError, IndexError, KeyError, TypeError, AttributeError,
                InvalidSignature, sqlite3.IntegrityError, RecursionError):
            self.send_error(403)
            return
        if client:
            try:
                deliver(*client)
            except Exception:
                self.send_error(502)
                return
        self.send_response(204)
        self.end_headers()


def self_test():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    keys = {}
    for _ in range(3):
        key = Ed25519PrivateKey.generate()
        peer = base58.b58encode(PREFIX + key.public_key().public_bytes_raw()).decode()
        keys[peer] = key
    phone, laptop, other = keys
    gateway = Gateway(":memory:", keys)

    def signed(source, action, age=0):
        payload = json.dumps(dict(protocol="xihe.push/1", source=source, at=int(time.time())-age,
                                  nonce=str(uuid.uuid4()), action=action))
        signature = base64.b64encode(keys[source].sign(payload.encode())).decode()
        return dict(payload=payload, signature=signature)

    def denied(data):
        try:
            gateway.accept(data)
        except (InvalidSignature, sqlite3.IntegrityError, ValueError):
            return
        raise AssertionError("unexpected acceptance")

    token = "f" * 64
    registration = signed(phone, dict(type="register", platform="ios", token=token, peers=[laptop]))
    denied(dict(registration, payload=registration["payload"] + " "))
    gateway.accept(registration)
    denied(registration)
    wake = dict(type="wake", target=phone)
    denied(signed(other, wake))
    denied(signed(laptop, wake, age=300))
    assert gateway.accept(signed(laptop, wake)) == ("ios", token)
    assert gateway.accept(signed(laptop, wake)) is None
    gateway.accept(signed(phone, dict(type="forget")))
    denied(signed(laptop, wake))
    print("push gateway self-test passed (offline)")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        os.umask(0o077)
        peers = {s.strip() for s in os.getenv("XIHE_PUSH_PEERS", "").split(",") if s.strip()}
        gateway = Gateway(os.getenv("XIHE_PUSH_DB", "push.sqlite"), peers)
        with HTTPServer(("127.0.0.1", int(os.getenv("XIHE_PUSH_PORT", "8787"))), Handler) as server:
            server.gateway = gateway
            server.serve_forever()
