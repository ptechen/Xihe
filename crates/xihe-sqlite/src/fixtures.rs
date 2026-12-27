//! Named operations for fixtures.
use crate::repository::Access;
impl crate::Store {
    fixture_methods! {
        script seed_writes(0) =>
            "CREATE TABLE writes(n INTEGER); INSERT INTO writes VALUES (7);";
        one read_writes(0) =>
            "SELECT n FROM writes";
        script prevent_rewrite(0) =>
            "CREATE TRIGGER no_rewrite BEFORE UPDATE ON xihe_checkpoints
             BEGIN SELECT RAISE(ABORT, 'redundant full snapshot'); END;";
        write seed_worker(2) =>
            "INSERT INTO xihe_workers VALUES(?1,'qa',?2)";
        one queued_count(0) =>
            "SELECT COUNT(*) FROM xihe_jobs WHERE state='queued'";
        write expire_all_jobs(0) =>
            "UPDATE xihe_jobs SET deadline=0 WHERE state='running'";
        write seed_approval(0) =>
            "INSERT INTO tasks VALUES('waiting',1,'web','private','approval','{}',2)";
        write expire_decision(0) =>
            "INSERT INTO decision_window VALUES('waiting',0)";
        write seed_accepted(3) =>
            "INSERT INTO tasks VALUES(?,?,'web','private','accepted',?,1)";
        script seed_recovery(0) =>
            "INSERT INTO tasks VALUES ('started',0,'web','','running','{}',0),
           ('parked',0,'web','','review','{}',0), ('queued',0,'web','','waiting','{}',0),
           ('previous',0,'web','','blocked','{}',0);
         INSERT INTO inputs(task,checkpoint) VALUES('parked','{}');
         INSERT INTO quality SELECT id,'exact','private',0 FROM tasks;";
        list quality_keys(0) =>
            "SELECT task FROM quality ORDER BY task";
        one recovered_state(0) =>
            "SELECT state FROM tasks WHERE id='started'";
        one raw_payload(0) =>
            "SELECT payload FROM xihe_checkpoints";
        write inject_payload(1) =>
            "UPDATE xihe_checkpoints SET payload=?1";
        write unsupported_version(0) =>
            "UPDATE xihe_checkpoints SET version=2";
        write corrupt_payload(0) =>
            "UPDATE xihe_checkpoints SET version=1,payload=x'ff'";
        script reject_save(0) =>
            "CREATE TRIGGER reject_save BEFORE INSERT ON xihe_checkpoints
             BEGIN SELECT RAISE(ABORT, 'reject intent'); END;";
        script reject_full(0) =>
            "CREATE TRIGGER reject_full BEFORE INSERT ON xihe_checkpoints
             BEGIN SELECT RAISE(ABORT, 'unexpected full save'); END;";
        one effect_agent(0) =>
            "SELECT agent FROM xihe_effects WHERE slot='run'";
        script deny_intent(0) =>
            "CREATE TRIGGER deny BEFORE INSERT ON xihe_effects
             BEGIN SELECT RAISE(ABORT, 'blocked intent'); END;";
        script reject_cleanup(0) =>
            "CREATE TRIGGER reject_cleanup BEFORE DELETE ON xihe_effects
             BEGIN SELECT RAISE(ABORT, 'keep old snapshot'); END;";
        script allow_cleanup(0) =>
            "DROP TRIGGER reject_cleanup;";
        script audit_writes(0) =>
            "CREATE TABLE audit(kind TEXT);
         CREATE TRIGGER full_save AFTER UPDATE ON xihe_checkpoints
         BEGIN INSERT INTO audit VALUES ('full'); END;
         CREATE TRIGGER marker BEFORE INSERT ON xihe_effects
         BEGIN INSERT INTO audit VALUES ('marker'); END;";
        list audit_log(0) =>
            "SELECT kind FROM audit ORDER BY rowid";
        one graph_payload(0) =>
            "SELECT payload FROM xihe_checkpoints";
        write patch_graph(1) =>
            "UPDATE xihe_checkpoints SET payload=?1";
        write patch_legacy(1) =>
            "UPDATE xihe_checkpoints SET payload=?1";
        one protected_bytes(0) =>
            "SELECT payload FROM xihe_checkpoints WHERE slot='one'";
        write copy_slot(0) =>
            "INSERT INTO xihe_checkpoints SELECT 'two',version,payload FROM xihe_checkpoints WHERE slot='one'";
        write patch_protected(1) =>
            "UPDATE xihe_checkpoints SET payload=?1";
        write complete_qa(0) =>
            "UPDATE xihe_jobs SET state='done',output='answer' WHERE capability='qa'";
        one qa_job(0) =>
            "SELECT id FROM xihe_jobs WHERE capability='qa'";
        script reject_dispatch(0) =>
            "CREATE TRIGGER reject_save BEFORE INSERT ON xihe_checkpoints BEGIN SELECT RAISE(FAIL,'failed checkpoint'); END";
        one staged_state(1) =>
            "SELECT state FROM xihe_jobs WHERE id=?1";
        script allow_dispatch(0) =>
            "DROP TRIGGER reject_save";
        one item_count(0) =>
            "SELECT count(*) FROM recall_items";
        script seed_jobs(0) =>
            "CREATE TABLE xihe_jobs(id TEXT PRIMARY KEY, capability TEXT, prompt TEXT, attempts INTEGER,
             state TEXT, attempt INTEGER DEFAULT 0, worker TEXT, deadline INTEGER, output TEXT)";
        one training_scope(0) =>
            "SELECT scope FROM inputs";
        write erase_history(0) =>
            "UPDATE inputs SET history='[]'";
        one sample_count(0) =>
            "SELECT count(*) FROM training";
        one input_redacted(0) =>
            "SELECT source='' AND checkpoint IS NULL FROM inputs";
        write corrupt_checkpoint(0) =>
            "UPDATE inputs SET checkpoint=json_set(checkpoint,'$.catalog','changed')";
        one trial_outcome(0) =>
            "SELECT outcome FROM trials";
        one study_score(0) =>
            "SELECT sum(misses)+count(answer) FROM agenda";
        write seed_archive(2) => "INSERT INTO history VALUES(?,?)";
        one history_count(0) =>
            "SELECT count(*) FROM history";
        write corrupt_turn_detail(1) =>
            "UPDATE turns SET detail='{' WHERE room_id=?1";
        one event_done(1) =>
            "SELECT state='done' FROM inbound WHERE event=?";
        script block_delivery_handoff(0) =>
            "CREATE TEMP TRIGGER block_handoff BEFORE INSERT ON outbox
             BEGIN SELECT RAISE(ABORT,'dispatch busy'); END";
        script resume_delivery_handoff(0) =>
            "DROP TRIGGER block_handoff";
        script interrupt_dispatch(0) =>
            "UPDATE outbox SET status='sending'; DELETE FROM outbox WHERE id LIKE
             '%:m3'; UPDATE inbound SET state='started' WHERE event='m3'";
        one queued_body(1) =>
            "SELECT body FROM outbox WHERE id=?";
        one last_body(0) =>
            "SELECT body FROM outbox WHERE id LIKE '%:m3'";
        one first_body(0) =>
            "SELECT body FROM outbox";
        one delivered_count(1) =>
            "SELECT count(*) FROM outbox JOIN replies USING(id) WHERE task=? AND
             reply='om_submit'";
        script legacy_board(0) =>
            "CREATE TABLE goals(paused INTEGER);
         CREATE TABLE tasks(id TEXT,state TEXT,revision INTEGER);
         INSERT INTO tasks VALUES ('child','waiting',1),('parent','suspended',2);";
        script seed_quality(0) =>
            "CREATE TABLE quality(task TEXT,answer TEXT);
             INSERT INTO quality VALUES ('child','secret'),('parent','needed');";
        one child_state(0) =>
            "SELECT state FROM tasks WHERE id='child'";
        one quality_answers(0) =>
            "SELECT group_concat(answer) FROM quality";
        one grant_token(1) =>
            "SELECT token FROM grants WHERE route=?";
        write seed_task(3) =>
            "INSERT INTO tasks VALUES(?,1,?,'question','accepted',?,3)";
        write seed_origin(3) =>
            "INSERT INTO origins VALUES(?,?,'submit',?)";
        script seed_legacy_grants(0) =>
            "INSERT INTO grants VALUES ('device:old','old','peer','m'),('device:keep','keep','main','m');
             INSERT INTO permissions VALUES ('old','default','default');";
        one permission_count(0) =>
            "SELECT count(*) FROM permissions";
        one hook_route(0) =>
            "SELECT route FROM grants WHERE route LIKE 'hook:%'";
    }
}
