"""Bounded prompt experiments with fresh validation, durable outcomes and no tool grants."""
import hashlib
import json
from pathlib import Path
import sqlite3
import threading


def fingerprint(text):
    return hashlib.sha256(" ".join(text.casefold().split()).encode()).digest()


class PromptAuthor:
    """Use a dedicated resettable Xihe session to propose one instruction per attempt."""

    def __init__(self, client, goal):
        if not isinstance(goal, str) or not goal.strip() or len(goal) > 2048:
            raise ValueError("expected a bounded host goal")
        self.client, self.goal = client, goal

    def __call__(self, summary):
        self.client.reset()
        prompt = ("Write one new, short, single-line instruction for the following task domain. "
                  "Improve on the current instructions. Return only the instruction. "
                  "Do not include examples, answers, tool requests or external references.\n"
                  + json.dumps(dict(goal=self.goal, **summary), ensure_ascii=False))
        result = self.client.solve(prompt, verify=lambda q, a: bool(a.strip()), practice=True)
        return result["answer"] if result["accepted"] else None


class StrategySearch:
    """One domain per directory. Optional generated hints need approval and paired testing."""

    def __init__(self, root, hints, *, minimum=20, floor=0.9, budget=10,
                 validation_source=None, infer=None, author=None, approve=None):
        if ((author is not None or approve is not None)
                and not (callable(author) and callable(approve))):
            raise ValueError("generated strategies require an author and independent approval")
        if ((not hints and author is None) or len(hints) > 64 or not 0 < floor <= 1
                or type(minimum) is not int or minimum < 1 or type(budget) is not int or budget < 1
                or not all(isinstance(s,str) and s.strip() for s in hints) or len(set(hints)) != len(hints)):
            raise ValueError("invalid search policy")
        if ((validation_source is not None or infer is not None)
                and not (callable(validation_source) and callable(infer))):
            raise ValueError("automatic experiments require an independent source and evaluator")
        self.source, self.infer = validation_source, infer
        self.author, self.approve = author, approve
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

    def _approved(self, hint):
        return (isinstance(hint, str) and 0 < len(hint) <= 512 and hint.isprintable()
                and hint == hint.strip() and self.approve is not None and self.approve(hint) is True)

    def _instructions(self, arm):
        hints = []
        for item in json.loads(arm):
            if type(item) is int and 0 <= item < len(self.hints):
                hints.append(self.hints[item])
            elif self._approved(item):
                hints.append(item)
            else:
                raise ValueError("strategy no longer authorized")
        return hints

    def _prompt(self, arm, question):
        return "".join(hint + "\n" for hint in self._instructions(arm)) + question

    def _generate(self, arm, misses, used):
        previous = self.db.execute(
            "SELECT arm,total,gains,losses,outcome FROM trials ORDER BY id DESC LIMIT 1").fetchone()
        summary = dict(current=self._instructions(arm), misses=misses, previous=None)
        if previous:
            metrics = dict(zip(("total", "gains", "losses", "outcome"), previous[1:]))
            if previous[0] and previous[-1] == "rejected":
                try:
                    metrics["instructions"] = self._instructions(previous[0])
                except ValueError:
                    pass  # A revoked hint must not go back to the author.
            summary["previous"] = metrics
        # Commit the charge before calling a model. A crash or invalid reply still costs one attempt.
        with self.db:
            reservation = self.db.execute("""INSERT INTO trials(arm,total,outcome)
                SELECT NULL,0,'interrupted' WHERE (SELECT COUNT(*) FROM trials) < ?""", (self.budget,))
            if not reservation.rowcount:
                return None, None
        hint = self.author(summary)
        if self._approved(hint) and hint not in self.hints:
            candidate = json.dumps([hint])
            if candidate != arm and candidate not in used:
                return candidate, reservation.lastrowid
        with self.db:
            self.db.execute("UPDATE trials SET outcome='blocked' WHERE id=?", (reservation.lastrowid,))
        return None, reservation.lastrowid

    def _reserve_prompt(self, question):
        self.db.execute("INSERT OR IGNORE INTO prompts VALUES(?)", (fingerprint(question),))

    def apply(self, question):
        """Exclude the live question from experiments before releasing the selected prompt."""
        with self.lock, self.db:
            self._reserve_prompt(question)
            arm = self.db.execute("SELECT arm FROM route").fetchone()[0]
            return self._prompt(arm, question), arm

    def observe(self, question, arm, accepted):
        """Use independently reviewed outcomes from the exact policy served."""
        if type(accepted) is not bool:
            raise ValueError("expected boolean review")
        with self.lock, self.db:
            # Direct callers may submit feedback without applying a prompt through this instance.
            self._reserve_prompt(question)
            current, prior, n, good = self.db.execute("SELECT arm,prior,reviewed,accepted FROM route").fetchone()
            if current != arm:
                return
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
            attempts = self.db.execute("SELECT COUNT(*) FROM trials").fetchone()[0]
            if not misses or attempts >= self.budget:
                return "idle"
            used = {row[0] for row in self.db.execute("SELECT arm FROM trials")}
            trial = None
            existing = json.loads(arm)
            options = [existing + [i] for i in range(len(self.hints)) if i not in existing]
            options += [[i] for i in range(len(self.hints))]
            candidate = next((s for s in map(json.dumps, options) if s != arm and s not in used), None)
            if self.author is not None and (not candidate or attempts % 2 == 0):
                candidate, trial = self._generate(arm, misses, used)
                if candidate is None:
                    return "rejected" if trial is not None else "idle"
            if candidate is None:
                return "exhausted"
            cases = list(cases)
            if len(cases) < self.minimum or not all(q.strip() and a.strip() for q,a in cases):
                raise ValueError("insufficient independent cases")
            try:
                with self.db:
                    self.db.executemany("INSERT INTO prompts VALUES(?)", ((fingerprint(q),) for q,_ in cases))
                    if trial is None:
                        trial = self.db.execute("INSERT INTO trials(arm,total,outcome) VALUES(?,?,'interrupted')",
                                                (candidate,len(cases))).lastrowid
                    else:
                        self.db.execute("UPDATE trials SET arm=?,total=? WHERE id=?", (candidate,len(cases),trial))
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
                if promote:
                    changed = self.db.execute("""UPDATE route SET prior=arm,arm=?,misses=0,reviewed=0,accepted=0
                        WHERE arm=? AND misses>0""", (candidate, arm))
                    if not changed.rowcount:
                        result = "stale"
                self.db.execute("UPDATE trials SET gains=?, losses=?, outcome=? WHERE id=?",
                                (gains, losses, result, trial))
            return result

    def optimize(self, validation_source, infer):
        """After a failure, test new variants on new batches until promotion or exhaustion."""
        from itertools import islice
        def batch():
            yield from islice(validation_source(), self.minimum)

        decisions = []
        for _ in range(self.budget):
            result = self.experiment(batch(), infer)
            decisions.append(result)
            if result != "rejected":
                break
        return decisions

    def close(self):
        self.db.close()
