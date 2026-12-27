//! Named operations for workbench.
repository! {
    WorkbenchStore;
    init init_workbench("workbench", "PRAGMA locking_mode=EXCLUSIVE; PRAGMA secure_delete=ON;", include_str!("../migrations/workbench/001.sql"), "");
    fetch catalog(0, String) =>
        "SELECT data FROM catalog WHERE id=1";
    write save_catalog(1) =>
        "INSERT OR REPLACE INTO catalog VALUES(1,?)";
    fetch room_content(1, String) =>
        "SELECT data FROM rooms WHERE id=?";
    write save_room(6) =>
        "INSERT INTO rooms VALUES(?1,?2,?3,0,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET
         updated=?3,turns=?4,tokens=?5,data=?6";
    write pin_room(1) =>
        "UPDATE rooms SET pinned=1-pinned WHERE id=?";
    write rename_room(2) =>
        "UPDATE rooms SET title=? WHERE id=?";
    write delete_room(1) =>
        "DELETE FROM rooms WHERE id=?";
    list list_rooms(0) =>
        "SELECT id,title,updated,pinned,turns,tokens FROM rooms ORDER BY pinned DESC,updated DESC";
}
