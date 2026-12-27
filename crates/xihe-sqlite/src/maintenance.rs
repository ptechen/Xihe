//! Named operations for maintenance.
repository! {
    MaintenanceStore;
    fetch integrity_check(0, String) =>
        "PRAGMA integrity_check";
    script suspend_board(0) =>
        "UPDATE goals SET paused=1;
         UPDATE tasks SET state='blocked',revision=revision+1 WHERE state='waiting';";
    fetch has_quality(0, bool) =>
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='quality')";
    write scrub_quality(0) =>
        "DELETE FROM quality WHERE task IN (SELECT id FROM tasks WHERE state='blocked')";
}

use crate::{Error, Result, Store, params};
use std::path::Path;

impl Store {
    /// Export a consistent SQLite image, including any committed WAL data.
    /// The destination must be a new file in a caller-controlled directory.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        if !destination.is_absolute() {
            return Err(Error::InvalidQuery);
        }
        let path = destination.to_str().ok_or(Error::InvalidQuery)?;
        let mut create = std::fs::OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            create.mode(0o600);
        }
        let file = create
            .open(destination)
            .map_err(|e| Error::Io(e.to_string()))?;
        self.write("VACUUM INTO ?", &params![path])?;
        file.sync_all().map_err(|e| Error::Io(e.to_string()))
    }

    /// Suspend restored goals and clear private references before any worker runs.
    pub fn pause_restored_board(&self) -> Result<()> {
        let tx = self.immediate()?;
        tx.suspend_board()?;
        // Older v1 boards have no private acceptance criteria.
        if tx.has_quality([])? {
            tx.scrub_quality([])?;
        }
        tx.commit()
    }
}
