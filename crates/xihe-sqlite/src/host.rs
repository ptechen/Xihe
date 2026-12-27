//! Named operations for host.
repository! {
    HostStore;
    init init_routing("routing", "", include_str!("../migrations/routing/001.sql"), "");
    write record_score(5) =>
        "INSERT INTO scores VALUES(?,?,1,?,?,?)
         ON CONFLICT(route,difficulty) DO UPDATE SET attempts=attempts+1,hits=hits+excluded.hits,
         seconds=0.8*seconds+0.2*excluded.seconds,
         cost=CASE WHEN excluded.cost IS NULL THEN cost WHEN cost IS NULL THEN excluded.cost
         ELSE 0.8*cost+0.2*excluded.cost END";
    fetch route_score(2, (u64,u64,f64,Option<f64>)) =>
        "SELECT attempts,hits,seconds,cost FROM scores WHERE route=? AND difficulty=?";
    write observe_prompt(1) =>
        "INSERT OR IGNORE INTO prompts VALUES(?)";
    fetch route_arm(0, String) =>
        "SELECT arm FROM route WHERE id=1";
    write count_review(3) =>
        "UPDATE route SET reviewed=reviewed+1,accepted=accepted+?,misses=misses+?
         WHERE id=1 AND arm=?";
    fetch review_stats(0, (String,usize,usize)) =>
        "SELECT prior,reviewed,accepted FROM route WHERE id=1";
    write rollback_trial(1) =>
        "UPDATE trials SET outcome='rollback' WHERE arm=? AND outcome='promoted'";
    write revert_arm(1) =>
        "UPDATE route SET arm=?,prior='[]' WHERE id=1";
    write reset_review(0) =>
        "UPDATE route SET reviewed=0,accepted=0 WHERE id=1";
    init init_strategies("strategies", "", include_str!("../migrations/strategies/001.sql"), "");
    write create_policy(1) =>
        "INSERT OR IGNORE INTO route VALUES(1,?,'[]','[]',0,0,0)";
    fetch policy(0, String) =>
        "SELECT policy FROM route WHERE id=1";
    fetch reserve_trial(3, i64) =>
        "INSERT INTO trials(arm,total,outcome)
         SELECT ?,?,'interrupted' WHERE (SELECT COUNT(*) FROM trials) < ? RETURNING id";
    one trial_history(0) =>
        "SELECT arm,total,gains,losses,outcome FROM trials ORDER BY id DESC LIMIT 1";
    fetch experiment_status(0, (String,u64,usize)) =>
        "SELECT arm,misses,(SELECT COUNT(*) FROM trials) FROM route WHERE id=1";
    scan trial_arms(0, String) =>
        "SELECT arm FROM trials WHERE arm IS NOT NULL";
    write block_trial(1) =>
        "UPDATE trials SET outcome='blocked' WHERE id=?";
    write score_trial(3) =>
        "UPDATE trials SET arm=?,total=? WHERE id=?";
    write register_prompt(1) =>
        "INSERT OR IGNORE INTO prompts VALUES(?)";
    write promote_arm(2) =>
        "UPDATE route SET prior=arm,arm=?,misses=0,reviewed=0,accepted=0
         WHERE id=1 AND arm=? AND misses>0";
    write finish_trial(4) =>
        "UPDATE trials SET gains=?,losses=?,outcome=? WHERE id=?";
    init init_study("study", "", include_str!("../migrations/study/001.sql"), "");
    write add_campaign(1) =>
        "INSERT OR IGNORE INTO campaigns VALUES(?,0,0)";
    rows campaign_gaps(1) =>
        "SELECT name,question,template FROM gaps WHERE id=?";
    scan agenda_names(1, String) =>
        "SELECT name FROM agenda WHERE id=?";
    write remove_agenda(2) =>
        "DELETE FROM agenda WHERE id=? AND name=?";
    write add_agenda(3) =>
        "INSERT INTO agenda VALUES(?,?,?,0,0,NULL,NULL,0)
         ON CONFLICT(id,name) DO UPDATE SET policy=excluded.policy,misses=0,due=0,answer=NULL,evidence=NULL,expires=0
         WHERE policy<>excluded.policy";
    fetch study_blocked(2, bool) =>
        "SELECT paused OR EXISTS(SELECT 1 FROM revoked WHERE id=?1 AND name=?2)
         FROM campaigns WHERE id=?1";
    scan revoked_names(1, String) =>
        "SELECT name FROM revoked WHERE id=?";
    fetch gap_count(1, u32) =>
        "SELECT COUNT(*) FROM gaps WHERE id=?";
    write add_gap(4) =>
        "INSERT INTO gaps VALUES(?,?,?,?)";
    write add_practice(3) =>
        "INSERT INTO agenda VALUES(?,?,?,1,0,NULL,NULL,0)";
    write record_practice(4) =>
        "UPDATE agenda SET misses=CASE WHEN ?1 THEN 0 ELSE misses+1 END,
         due=CASE WHEN ?1 THEN due ELSE min(due,?2) END WHERE id=?3 AND name=?4";
    one recall_answer(3) =>
        "SELECT answer,evidence,expires FROM agenda WHERE id=? AND name=? AND answer IS NOT NULL AND expires>?";
    write expire_answers(2) =>
        "UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND expires<=? AND answer IS NOT NULL";
    fetch due_practice(2, String) =>
        "SELECT name FROM agenda a WHERE id=? AND due<=?
         AND NOT EXISTS(SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name)
         ORDER BY misses DESC,due,name LIMIT 1";
    write use_budget(2) =>
        "UPDATE campaigns SET used=used+1 WHERE id=? AND paused=0 AND used<?";
    write reserve_practice(3) =>
        "UPDATE agenda SET due=? WHERE id=? AND name=?";
    fetch practice_enabled(2, bool) =>
        "SELECT used < ?2 AND paused=0 AND EXISTS(
            SELECT 1 FROM agenda a WHERE id=?1 AND NOT EXISTS(
                SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name))
         FROM campaigns WHERE id=?1";
    write delay_practice(3) =>
        "UPDATE agenda SET due=? WHERE id=? AND name=?";
    write clear_answer(2) =>
        "UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?";
    write store_answer(5) =>
        "UPDATE agenda SET answer=?1,evidence=?2,expires=?3,due=?3,misses=0 WHERE id=?4 AND name=?5";
    write pause_campaign(2) =>
        "UPDATE campaigns SET paused=? WHERE id=?";
    scan matching_gaps(2, String) =>
        "SELECT name FROM gaps WHERE id=? AND template=?";
    write revoke_gap(2) =>
        "INSERT OR IGNORE INTO revoked VALUES(?,?)";
    write redact_answer(2) =>
        "UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?";
    write delete_gap(2) =>
        "DELETE FROM gaps WHERE id=? AND name=?";
}
