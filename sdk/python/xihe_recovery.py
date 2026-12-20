"""Single-host checkpoint coordination. The host opens the same private stores on restart."""
import json
import secrets


def _state(client, study, pipeline):
    if study.pipeline is not pipeline:
        raise ValueError("campaign belongs to a different pipeline")
    study.sync_revocations()
    with study.db:
        study.db.execute("CREATE TABLE IF NOT EXISTS study_identity(id INTEGER PRIMARY KEY, token TEXT)")
        study.db.execute("INSERT OR IGNORE INTO study_identity VALUES(1,?)",(secrets.token_hex(16),))
    identity = study.db.execute("SELECT token FROM study_identity WHERE id=1").fetchone()[0]
    used, = study.db.execute("SELECT used FROM campaigns WHERE id=?", (study.campaign,)).fetchone()
    return dict(identity=identity, campaign=study.campaign, used=used,
                runtime=json.loads(json.dumps(client.session_identity)),
                generation=pipeline.route["generation"], model=pipeline.route["current"],
                state=pipeline.route["state"])


def save(client, study, pipeline):
    """Publish the pointer last. No pending task, prompt or key is copied into the manifest."""
    # A running fit may call a validation source that reads the study store.
    with pipeline.fit_lock, study.worker, study.lock, pipeline.lock:
        point = _state(client, study, pipeline)
        slot = secrets.token_hex(16)
        point.update(slot=slot, **client.runtime("save", slot=slot))
        with pipeline.db:
            pipeline.db.execute("INSERT OR REPLACE INTO recovery VALUES(?,?)",
                                (study.campaign, json.dumps(point)))
        return slot


def restore(client, study, pipeline):
    """Restore a fresh MCP session and resume interrupted work without rewinding host decisions."""
    with pipeline.fit_lock, study.worker, study.lock, pipeline.lock:
        live = _state(client, study, pipeline)
        row = pipeline.db.execute("SELECT point FROM recovery WHERE campaign=?", (study.campaign,)).fetchone()
        if not row:
            raise ValueError("no committed recovery point")
        saved = json.loads(row[0])
        if any(live[k] != saved[k] for k in live if k != "used") or live["used"] < saved["used"]:
            raise ValueError("incompatible or stale recovery point")
        state = client.runtime("restore", slot=saved["slot"], sequence=saved["sequence"])
        if not study._paused():
            pipeline.recover()
        return state
