//! Named operations for desk.
repository! {
    DeskStore;
    fetch has_pending(0, bool) =>
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE state IN
         ('approval','review','suspended','running','waiting'))";
    write suspend_expired(1) =>
        "UPDATE tasks SET state='suspended',revision=revision+1 WHERE state IN ('approval','review') AND id IN (SELECT task FROM decision_window WHERE expires<=?)";
    keys waiting_tasks(0) =>
        "SELECT id FROM tasks WHERE state='waiting' ORDER BY rowid";
    fetch task_input(1, (String,String)) =>
        "SELECT source,scope FROM inputs WHERE task=?";
    write pause_quality(2) =>
        "INSERT INTO quality VALUES(?,'','',?) ON CONFLICT(task) DO UPDATE SET paused=excluded.paused";
    write update_input(3) =>
        "UPDATE inputs SET source=?,history=? WHERE task=?";
    fetch active_tasks(0, u32) =>
        "SELECT count(*) FROM tasks WHERE state='waiting'";
    list goals(0) =>
        "SELECT id,question,profile,period,remaining,due,paused,last,version
         FROM goals WHERE remaining>0 ORDER BY due,rowid";
    fetch active_goals(0, u64) =>
        "SELECT COUNT(*) FROM goals WHERE remaining>0";
    write add_goal(7) =>
        "INSERT INTO goals VALUES(?,?,?,?,?,?,?,0,NULL,0)";
    write remove_goal(2) =>
        "UPDATE goals SET remaining=0,source='',paused=1,version=version+1 WHERE id=? AND version=? AND remaining>0";
    write pause_goal(2) =>
        "UPDATE goals SET paused=1,version=version+1 WHERE id=? AND version=? AND remaining>0";
    write resume_goal(2) =>
        "UPDATE goals SET paused=0,version=version+1,
         last=CASE WHEN paused=1 AND EXISTS(
             SELECT 1 FROM tasks WHERE tasks.id=goals.last AND state='interrupted'
         ) THEN NULL ELSE last END WHERE id=? AND version=? AND remaining>0";
    write record_agenda(2) =>
        "INSERT INTO events VALUES('agenda',?,?)";
    write block_goal(1) =>
        "UPDATE goals SET paused=1,version=version+1 WHERE id=?";
    fetch goal_source(1, String) =>
        "SELECT source FROM goals WHERE id=?";
    write advance_goal(3) =>
        "UPDATE goals SET remaining=remaining-1,last=?,due=?,version=version+1 WHERE id=?";
    keys suspended_tasks(0) =>
        "SELECT id FROM tasks WHERE state='suspended' ORDER BY rowid";
    keys visible_tasks(0) =>
        "SELECT id FROM tasks ORDER BY state IN ('approval','review','suspended') DESC, state IN ('running','waiting')
         DESC, rowid DESC LIMIT 50";
    fetch event_task(2, String) =>
        "SELECT task FROM events WHERE channel=? AND event=?";
    one task_detail(1) =>
        "SELECT t.id,created,channel,question,state,detail,revision,coalesce(profile,'default'),(SELECT parent FROM dependencies WHERE child=t.id)
         FROM tasks t LEFT JOIN inputs i ON t.id=i.task WHERE t.id=?";
    write clear_quality(1) =>
        "DELETE FROM quality WHERE task=?";
    write decision_deadline(2) =>
        "INSERT OR REPLACE INTO decision_window VALUES(?,?)";
    write update_task(3) =>
        "UPDATE tasks SET state=?,detail=?,revision=revision+1 WHERE id=?";
    scan training_samples(2, String) =>
        "SELECT flow FROM training JOIN tasks ON tasks.id=training.task WHERE scope=?1 AND (channel=?2 OR (channel NOT LIKE 'remote/%' AND ?2 NOT LIKE 'remote/%')) ORDER BY seq DESC LIMIT 32";
    write create_task(4) =>
        "INSERT INTO tasks VALUES(?,?,?,?,'running','{}',0)";
    write save_input(5) =>
        "INSERT INTO inputs VALUES(?,?,?,?,NULL,?)";
    write save_event(3) =>
        "INSERT INTO events VALUES(?,?,?)";
    write save_quality(4) =>
        "INSERT INTO quality VALUES(?,?,?,?)";
    write defer_quality(1) =>
        "INSERT INTO quality VALUES(?,'','',1)";
    write add_dependency(2) =>
        "INSERT INTO dependencies VALUES(?,?)";
    fetch restore_input(1, (String,String,String,String)) =>
        "SELECT source,scope,checkpoint,history FROM inputs WHERE task=?";
    fetch decision_expiry(1, u64) =>
        "SELECT expires FROM decision_window WHERE task=?";
    write record_event(3) =>
        "INSERT INTO events VALUES(?,?,?)";
    write record_decision(5) =>
        "INSERT INTO decisions VALUES(?,?,?,?,?)";
    write reset_checkpoint(1) =>
        "UPDATE inputs SET checkpoint=NULL WHERE task=?";
    write resume_task(1) =>
        "UPDATE tasks SET state='running',revision=revision+1 WHERE id=?";
    fetch quality_detail(1, (String,String,bool)) =>
        "SELECT mode,answer,paused FROM quality WHERE task=?";
    list suggestion_results(2) =>
        "SELECT state='accepted',json_type(detail,'$.advice')='object'
         FROM training JOIN tasks ON tasks.id=training.task WHERE scope=?1
         AND (channel=?2 OR (channel NOT LIKE 'remote/%' AND ?2 NOT LIKE 'remote/%'))
         ORDER BY seq DESC LIMIT 8";
    rows growth_results(0) =>
        "SELECT state='accepted',coalesce(json_type(detail,'$.advice')='object',0),
         coalesce(json_extract(detail,'$.spend.input_tokens'),0),coalesce(json_extract(detail,'$.spend.output_tokens'),0),
         json_extract(detail,'$.check.passed'),coalesce(json_extract(detail,'$.suggestions_paused'),0)
         FROM tasks LEFT JOIN decisions d ON d.task=tasks.id AND d.action IN ('accept','reject')
         WHERE state IN ('accepted','rejected') ORDER BY ifnull(d.at,created) DESC, d.rowid DESC, tasks.rowid DESC";
    fetch growth_counts(0, u64) =>
        "SELECT count(*) FROM tasks WHERE state IN ('interrupted','blocked','suspended')";
    fetch remote_expiry(1, u64) =>
        "SELECT expires FROM decision_window WHERE task=?";
    scan recent_remote(1, (String,String,u64)) =>
        "SELECT id,state,revision FROM tasks WHERE channel=? ORDER BY rowid DESC LIMIT 50";
    scan remote_states(2, (String,String,u64)) =>
        "SELECT id,state,revision FROM tasks
         WHERE channel=?1 AND id IN (SELECT value FROM json_each(?2))
         ORDER BY rowid DESC";
    scan pending_notices(1, String) =>
        "SELECT t.id FROM tasks t LEFT JOIN remote_notice n ON n.task=t.id
         WHERE t.channel=? AND t.state!='running' AND coalesce(n.revision,-1)<t.revision ORDER BY t.rowid LIMIT 32";
    write mark_notified(3) =>
        "INSERT INTO remote_notice SELECT id,?1 FROM tasks WHERE id=?2 AND channel=?3 AND revision>=?1
         ON CONFLICT(task) DO UPDATE SET revision=max(revision,excluded.revision)";
    fetch has_checkpoint(1, bool) =>
        "SELECT checkpoint IS NOT NULL FROM inputs WHERE task=?";
    write save_task_checkpoint(2) =>
        "UPDATE inputs SET checkpoint=? WHERE task=?";
    write add_training(2) =>
        "INSERT INTO training(task,scope,flow) SELECT task,scope,? FROM inputs WHERE task=?";
    write redact_input(1) =>
        "UPDATE inputs SET source='',checkpoint=NULL,history='[]' WHERE task=?";
    write discard_checkpoint(1) =>
        "UPDATE inputs SET checkpoint=NULL WHERE task=?";
    init init_board("desk", "PRAGMA locking_mode=EXCLUSIVE;", include_str!("../migrations/desk/001.sql"), include_str!("../migrations/desk/recover.sql"));
}
