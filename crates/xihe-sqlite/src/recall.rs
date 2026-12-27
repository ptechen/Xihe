//! Named operations for recall.
repository! {
    RecallStore;
    init init_recall("recall", "", include_str!("../migrations/recall/001.sql"), "");
    exists contains_item(2) =>
        "SELECT 1 FROM recall_items WHERE ns=?1 AND k=?2";
    scan recall_keys(1, String) =>
        "SELECT k FROM recall_items WHERE ns=?1";
    write reconcile_fact(3) =>
        "UPDATE recall_items SET fact=?3
         WHERE ns=?1 AND k=?2 AND fact<>?3";
    write index_item(4) =>
        "INSERT INTO recall_items VALUES(?1,?2,?3,?4)";
    write add_bucket(4) =>
        "INSERT INTO recall_buckets VALUES(?1,?2,?3,?4)";
    write purge_buckets(2) =>
        "DELETE FROM recall_buckets WHERE ns=?1 AND k=?2";
    write purge_item(2) =>
        "DELETE FROM recall_items WHERE ns=?1 AND k=?2";
    write record_vote(5) =>
        "INSERT INTO recall_votes VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(ns,k,source) DO UPDATE
         SET rev=excluded.rev,value=excluded.value
         WHERE excluded.rev>recall_votes.rev";
    rows recall_votes(2) =>
        "SELECT value,source FROM recall_votes
         WHERE ns=?1 AND k=?2 AND value IS NOT NULL";
    fetch recall_match(3, (bool,bool)) =>
        "SELECT fact IS NOT NULL,vec=?3 FROM recall_items WHERE ns=?1 AND k=?2";
    write clear_buckets(2) =>
        "DELETE FROM recall_buckets WHERE ns=?1 AND k=?2";
    write insert_bucket(4) =>
        "INSERT INTO recall_buckets VALUES(?1,?2,?3,?4)";
    write remove_item(2) =>
        "DELETE FROM recall_items WHERE ns=?1 AND k=?2";
    write update_item(4) =>
        "INSERT INTO recall_items VALUES(?1,?2,?3,?4)
         ON CONFLICT(ns,k) DO UPDATE SET fact=excluded.fact";
    write forget_votes(2) =>
        "UPDATE recall_votes SET value=NULL WHERE ns=?1 AND k=?2 AND value IS NOT NULL";
    write forget_buckets(2) =>
        "DELETE FROM recall_buckets WHERE ns=?1 AND k=?2";
    write forget_item(2) =>
        "DELETE FROM recall_items WHERE ns=?1 AND k=?2";
    scan nearest_keys(4, String) =>
        "SELECT k FROM recall_buckets WHERE ns=?1 AND t=?2 AND b=?3
         ORDER BY k LIMIT ?4";
    fetch recall_vector(2, (Vec<u8>,Vec<u8>)) =>
        "SELECT fact,vec FROM recall_items WHERE ns=?1 AND k=?2";
    fetch recall_fact(2, Vec<u8>) =>
        "SELECT fact FROM recall_items WHERE ns=?1 AND k=?2 AND fact IS NOT NULL";
}
