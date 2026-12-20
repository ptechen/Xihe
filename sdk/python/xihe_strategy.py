"""Bounded prompt experiments with fresh validation, durable outcomes and no tool grants."""
import hashlib
import json
from pathlib import Path
import sqlite3
import threading


def fingerprint(text):
    return hashlib.sha256(" ".join(text.casefold().split()).encode()).digest()


class StrategySearch:
    """Each directory belongs to one task domain and a fixed set of host-approved hints."""

    def __init__(self, root, hints, *, minimum=20, floor=0.9, budget=10,
                 validation_source=None, infer=None):
        if (not hints or len(hints) > 64 or not 0 < floor <= 1 or minimum < 1 or budget < 1
                or not all(isinstance(s,str) and s.strip() for s in hints) or len(set(hints)) != len(hints)):
            raise ValueError("invalid search policy")
        if ((validation_source is not None or infer is not None)
                and not (callable(validation_source) and callable(infer))):
            raise ValueError("automatic experiments require an independent source and evaluator")
        self.source, self.infer = validation_source, infer
        self.hints = tuple(hints)
        self.minimum, self.floor, self.budget = minimum, floor, budget
        self.lock = threading.RLock()
        Path(root).mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = sqlite3.connect(Path(root)/"strategies.db", check_same_thread=False)
        self.db.executescript("""
            CREATE TABLE IF NOT EXISTS prompts(digest BLOB PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS trials(id INTEGER PRIMARY KEY, arm TEXT, total INTEGER,
                gains INTEGER, losses INTEGER, outcome TEXT);
            CREATE TABLE IF NOT EXISTS route(id INTEGER PRIMARY KEY, policy TEXT, arm TEXT, prior TEXT,
                misses INTEGER, reviewed INTEGER, accepted INTEGER);
        """)
        policy = hashlib.sha256(json.dumps(self.hints).encode()).hexdigest()
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO route VALUES(1,?,'[]','[]',0,0,0)", (policy,))
        if self.db.execute("SELECT policy FROM route").fetchone()[0] != policy:
            self.db.close()
            raise ValueError("changed hints require a new domain")

    def _prompt(self, arm, question):
        return "".join(self.hints[i] + "\n" for i in json.loads(arm)) + question

    def apply(self, question):
        with self.lock:
            arm = self.db.execute("SELECT arm FROM route").fetchone()[0]
            return self._prompt(arm, question), arm

    def observe(self, question, arm, accepted):
        """Use independently reviewed outcomes from the exact policy served."""
        if type(accepted) is not bool:
            raise ValueError("expected boolean review")
        with self.lock, self.db:
            current, prior, n, good = self.db.execute("SELECT arm,prior,reviewed,accepted FROM route").fetchone()
            if current != arm:
                return
            self.db.execute("INSERT OR IGNORE INTO prompts VALUES(?)", (fingerprint(question),))
            n, good = n + 1, good + int(accepted)
            if n >= self.minimum:
                if current != "[]" and good < self.floor * n:
                    self.db.execute("UPDATE trials SET outcome='rollback' WHERE arm=? AND outcome='promoted'", (current,))
                    current, prior = prior, "[]"
                n = good = 0
            self.db.execute("UPDATE route SET arm=?,prior=?,reviewed=?,accepted=?,misses=misses+?",
                            (current, prior, n, good, int(not accepted)))

        if not accepted and self.source is not None:
            return self.optimize(self.source, self.infer)

    def experiment(self, cases, infer):
        """Call infer(prompt) on a separate reset client. Never send labels to infer."""
        with self.lock:
            arm, misses = self.db.execute("SELECT arm,misses FROM route").fetchone()
            used = {row[0] for row in self.db.execute("SELECT arm FROM trials")}
            if not misses or len(used) >= self.budget:
                return "idle"
            existing = json.loads(arm)
            options = [existing + [i] for i in range(len(self.hints)) if i not in existing]
            options += [[i] for i in range(len(self.hints))]
            candidate = next((s for s in map(json.dumps, options) if s != arm and s not in used), None)
            if candidate is None:
                return "exhausted"
            cases = list(cases)
            if len(cases) < self.minimum or not all(q.strip() and a.strip() for q,a in cases):
                raise ValueError("insufficient independent cases")
            try:
                with self.db:
                    self.db.executemany("INSERT INTO prompts VALUES(?)", ((fingerprint(q),) for q,_ in cases))
                    self.db.execute("INSERT INTO trials(arm,total,outcome) VALUES(?,?,'interrupted')",
                                    (candidate,len(cases)))
            except sqlite3.IntegrityError as error:
                raise ValueError("reused or duplicate test prompt") from error
            gains = losses = hits = 0
            for i, (question, expected) in enumerate(cases):
                pair = [arm, candidate]
                if i % 2:
                    pair.reverse()
                results = {s:infer(self._prompt(s, question)) for s in pair}
                if any(not isinstance(v, str) or not v.strip() for v in results.values()):
                    raise ValueError("incomplete experiment")
                base, new = (results[s].strip() == expected for s in (arm,candidate))
                gains += int(new and not base)
                losses += int(base and not new)
                hits += int(new)
            promote = bool(gains and not losses and hits >= self.floor * len(cases))
            result = "promoted" if promote else "rejected"
            with self.db:
                self.db.execute("UPDATE trials SET gains=?, losses=?, outcome=? WHERE arm=?",
                                (gains, losses, result, candidate))
                if promote:
                    self.db.execute("UPDATE route SET prior=arm,arm=?,misses=0,reviewed=0,accepted=0",
                                    (candidate,))
            return result

    def optimize(self, validation_source, infer):
        """After a failure, test new variants on new batches until promotion or exhaustion."""
        from itertools import islice
        decisions = []
        for _ in range(self.budget):
            result = self.experiment(islice(validation_source(), self.minimum), infer)
            decisions.append(result)
            if result != "rejected":
                break
        return decisions

    def close(self):
        self.db.close()
