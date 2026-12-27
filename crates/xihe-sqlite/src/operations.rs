//! Named operations for operations.
repository! {
    OperationsStore;
    init init_operations("operations", "PRAGMA synchronous=FULL;", include_str!("../migrations/operations/001.sql"), "");
    write configure_operations(2) =>
        "INSERT OR IGNORE INTO operation_policy(singleton,budget,capacity) VALUES(1,?,?)";
    fetch check_policy(2, bool) =>
        "SELECT budget=? AND capacity=? FROM operation_policy WHERE singleton=1";
    write pause_operations(1) =>
        "UPDATE operation_policy SET paused=? WHERE singleton=1";
    write revoke_operation(1) =>
        "INSERT OR IGNORE INTO revoked_operations VALUES(?)";
    one operation_receipt(1) =>
        "SELECT receipt FROM operations WHERE id=?";
    scan pending_operations(0, (String,String)) =>
        "SELECT id,request FROM operations WHERE receipt IS NULL ORDER BY id";
    write reconcile_operation(2) =>
        "UPDATE operations SET receipt=? WHERE id=? AND receipt IS NULL";
    write reserve_operation(2) =>
        "INSERT OR IGNORE INTO operations(id,request)
         SELECT ?1,?2 FROM operation_policy WHERE singleton=1 AND paused=0
         AND NOT EXISTS (SELECT 1 FROM revoked_operations WHERE id=?1)
         AND (SELECT count(*) FROM operations)<budget
         AND (SELECT count(*) FROM operations WHERE receipt IS NULL)<capacity";
}
