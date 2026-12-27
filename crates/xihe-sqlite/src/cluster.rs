//! Named operations for cluster.
repository! {
    ClusterStore;
    write watch_stream(1) =>
        "INSERT OR IGNORE INTO xihe_streams VALUES(?1,0)";
    fetch stream_position(1, i64) =>
        "SELECT seq FROM xihe_streams WHERE cap=?1";
    list stream_events(2) =>
        "SELECT seq,state,worker FROM xihe_events
         WHERE cap=?1 AND seq>?2 ORDER BY seq LIMIT 64";
    list monitored_workers(2) =>
        "SELECT w.worker,(SELECT COUNT(*) FROM xihe_jobs j
          WHERE j.worker=w.worker AND j.capability=w.capability AND j.state='running')
         FROM xihe_workers w WHERE w.capability=?1 AND w.seen>=?2
         ORDER BY w.worker LIMIT 257";
    write cancel_job(2) =>
        "UPDATE xihe_jobs SET state='failed',output='cancelled by host',deadline=NULL WHERE id=?1 AND capability=?2 AND state IN ('queued','running')";
    write create_managed_job(3) =>
        "INSERT INTO xihe_jobs(id,capability,prompt,attempts,state) SELECT ?3,capability,prompt,attempts,'queued' FROM xihe_jobs WHERE id=?1 AND capability=?2 AND state='failed' ON CONFLICT(id) DO NOTHING";
    script check_job_table(0) =>
        "SELECT id,capability,state FROM xihe_jobs LIMIT 0";
    init init_cluster("cluster", "", include_str!("../migrations/cluster/001.sql"), "");
    list capabilities(1) =>
        "SELECT w.capability,COUNT(*),(SELECT COUNT(*) FROM xihe_jobs j WHERE j.capability=w.capability AND j.state IN ('queued','running'))
         FROM xihe_workers w WHERE w.seen>=?1 GROUP BY w.capability ORDER BY w.capability";
    fetch publication(1, i64) =>
        "SELECT revision FROM xihe_publications WHERE capability=?1";
    write publish_revision(2) =>
        "INSERT INTO xihe_publications VALUES(?1,?2) ON CONFLICT(capability) DO UPDATE SET revision=excluded.revision";
    write publish_tools(2) =>
        "INSERT INTO xihe_skills(capability,tools) VALUES(?1,?2) ON CONFLICT(capability) DO UPDATE SET tools=excluded.tools";
    write remove_tools(1) =>
        "DELETE FROM xihe_skills WHERE capability=?1";
    write insert_job(6) =>
        "INSERT INTO xihe_jobs(id,capability,prompt,attempts,state,deadline) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO NOTHING";
    one job_definition(1) =>
        "SELECT id,capability,prompt,attempts FROM xihe_jobs WHERE id=?1";
    scan reservations(1, String) =>
        "SELECT id FROM xihe_jobs WHERE state='staged' AND (deadline IS NULL OR deadline<=?1) ORDER BY id";
    write abandon_reservation(1) =>
        "UPDATE xihe_jobs SET state='failed',output='reservation abandoned',deadline=NULL WHERE id=?1 AND state='staged'";
    write expire_leases(1) =>
        "UPDATE xihe_jobs SET
           state=CASE WHEN attempt<attempts THEN 'queued' ELSE 'failed' END,
           output=CASE WHEN attempt>=attempts THEN 'lease expired' END,
           worker=NULL, deadline=NULL
         WHERE state='running' AND deadline<=?1";
    write activate_job(4) =>
        "UPDATE xihe_jobs SET state='queued',deadline=NULL WHERE id=?1 AND capability=?2 AND prompt=?3 AND attempts=?4 AND state='staged'";
    one job_status(1) =>
        "SELECT state,worker,attempt,output,capability,prompt,attempts FROM xihe_jobs WHERE id=?1";
    write heartbeat(3) =>
        "INSERT INTO xihe_workers(worker,capability,seen) VALUES(?1,?2,?3)
         ON CONFLICT(worker) DO UPDATE SET capability=excluded.capability,seen=excluded.seen";
    write start_round(4) =>
        "INSERT OR IGNORE INTO xihe_rounds VALUES(?1,?2,?3,?4)";
    fetch round_deadline(2, (i64,i64)) =>
        "SELECT deadline,ms FROM xihe_rounds WHERE capability=?1 AND topic=?2";
    write first_vote(4) =>
        "INSERT OR IGNORE INTO xihe_votes VALUES(?1,?2,?3,1,?4)";
    write revise_vote(5) =>
        "INSERT INTO xihe_votes VALUES(?1,?2,?3,?4,?5) ON CONFLICT(capability,topic,worker) DO UPDATE SET revision=excluded.revision,value=excluded.value WHERE xihe_votes.revision<excluded.revision";
    fetch round_exists(3, bool) =>
        "SELECT EXISTS(SELECT 1 FROM xihe_rounds WHERE capability=?1 AND topic=?2 AND deadline<=?3)";
    fetch round_votes(3, String) =>
        "SELECT value FROM xihe_votes WHERE capability=?1 AND topic=?2 GROUP BY value HAVING COUNT(*)>=?3 AND COUNT(*)*2>(SELECT COUNT(*) FROM xihe_votes WHERE capability=?1 AND topic=?2)";
    one current_model(1) =>
        "SELECT revision,version FROM xihe_models WHERE capability=?1";
    fetch published_tools(1, String) =>
        "SELECT tools FROM xihe_skills WHERE capability=?1";
    one next_job(1) =>
        "SELECT id,capability,prompt,attempts FROM xihe_jobs
         WHERE capability=?1 AND state='queued' ORDER BY rowid LIMIT 1";
    fetch claim_job(3, u32) =>
        "UPDATE xihe_jobs SET state='running',worker=?1,deadline=?2,
         attempt=attempt+1 WHERE id=?3 AND state='queued' RETURNING attempt";
    write extend_job(5) =>
        "UPDATE xihe_jobs SET deadline=?1 WHERE id=?2 AND attempt=?3
         AND worker=?4 AND capability=?5 AND state='running'";
    write complete_job(6) =>
        "UPDATE xihe_jobs SET state=?1,output=?2,deadline=NULL
         WHERE id=?3 AND attempt=?4 AND worker=?5 AND capability=?6 AND state='running'";
    one primary_term(0) =>
        "SELECT term,deadline FROM xihe_primary WHERE slot=1";
    fetch elect_primary(3, i64) =>
        "INSERT INTO xihe_primary VALUES(1,1,?1,?2)
         ON CONFLICT(slot) DO UPDATE SET term=term+1,node=excluded.node,deadline=excluded.deadline
         WHERE deadline<=?3 RETURNING term";
    write renew_primary(1) =>
        "UPDATE xihe_primary SET deadline=?1 WHERE slot=1";

    fetch backlog(1, u32) =>
        "SELECT COUNT(*) FROM xihe_jobs WHERE capability=?1 AND state IN ('queued','running')";
    fetch model_seen(3, bool) =>
        "SELECT EXISTS(SELECT 1 FROM xihe_model_history
         WHERE capability=?1 AND revision=?2 AND version=?3)";
    write replace_model(5) =>
        "UPDATE xihe_models SET revision=?2,version=?3
         WHERE capability=?1 AND revision=?4 AND version=?5";
    write insert_model(3) =>
        "INSERT INTO xihe_models VALUES(?1,?2,?3) ON CONFLICT DO NOTHING";
    write remember_model(3) =>
        "INSERT INTO xihe_model_history VALUES(?1,?2,?3)";
}
