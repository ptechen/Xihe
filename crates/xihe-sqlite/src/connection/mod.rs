//! Each store has a single long-lived connection. Only the private executor
//! accepts SQL. The independent runtime also serves synchronous callers inside
//! single-threaded Tokio applications.
mod values;
use crate::{Error, Result};
use sqlx::{
    Connection, Executor, SqliteConnection,
    sqlite::{SqliteArguments, SqliteConnectOptions},
};
use std::{
    cell::Cell,
    path::Path,
    sync::{OnceLock, mpsc},
    time::Duration,
};
use tokio::runtime::Runtime;
pub use values::{Bind, Column, Record, Values};

enum Action {
    Execute,
    Read,
    Script,
    Close,
}

#[derive(Default)]
struct Reply {
    changes: usize,
    rows: Vec<Record>,
}

struct Request {
    action: Action,
    sql: &'static str,
    args: SqliteArguments<'static>,
    reply: mpsc::SyncSender<Result<Reply>>,
}

async fn serve(
    options: SqliteConnectOptions,
    mut rx: tokio::sync::mpsc::Receiver<Request>,
    ready: mpsc::SyncSender<Result<()>>,
) {
    let mut connection = match SqliteConnection::connect_with(&options).await {
        Ok(db) => db,
        Err(e) => {
            let _ = ready.send(Err(e.into()));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    while let Some(Request {
        action,
        sql,
        args,
        reply,
    }) = rx.recv().await
    {
        let result = match action {
            Action::Close => {
                let result = connection.close().await;
                let _ = reply.send(result.map(|_| Reply::default()).map_err(Error::from));
                return;
            }
            Action::Read => sqlx::query_with(sql, args)
                .fetch_all(&mut connection)
                .await
                .map(|rows| Reply {
                    rows: rows.into_iter().map(Record).collect(),
                    changes: 0,
                }),
            Action::Execute => sqlx::query_with(sql, args)
                .execute(&mut connection)
                .await
                .map(|r| Reply {
                    changes: r.rows_affected() as usize,
                    rows: Vec::new(),
                }),
            Action::Script => connection.execute(sql).await.map(|_| Reply::default()),
        };
        let _ = reply.send(result.map_err(Error::from));
    }
}

/// Serial access to a single database. Move between threads or protect with a
/// mutex. Sharing between threads without a lock could interleave transactions.
pub struct Store {
    pub(crate) readonly: bool,
    tx: tokio::sync::mpsc::Sender<Request>,
    in_transaction: Cell<bool>,
}

impl Store {
    /// Open or create an on-disk database.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::connect(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
    }

    /// Open an existing file for updates without creating it.
    pub fn existing(path: impl AsRef<Path>) -> Result<Self> {
        Self::connect(SqliteConnectOptions::new().filename(path))
    }

    /// Fail immediately if another process owns the board.
    pub fn open_board(path: impl AsRef<Path>) -> Result<Self> {
        Self::connect(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .busy_timeout(Duration::ZERO),
        )
    }

    /// Open an existing database without creating, migrating or recovering it.
    pub fn read_only(path: impl AsRef<Path>) -> Result<Self> {
        let mut store = Self::connect(SqliteConnectOptions::new().filename(path).read_only(true))?;
        store.readonly = true;
        Ok(store)
    }

    /// Open an isolated, ephemeral database.
    pub fn open_in_memory() -> Result<Self> {
        Self::connect(SqliteConnectOptions::new().in_memory(true))
    }

    fn connect(options: SqliteConnectOptions) -> Result<Self> {
        static RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
        let runtime = RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("xihe-sqlite")
                    .enable_all()
                    .build()
            })
            .as_ref()
            .map_err(|e| Error::Io(e.to_string()))?;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let (send, ready) = mpsc::sync_channel(1);
        runtime.spawn(serve(options.foreign_keys(false), rx, send));
        ready.recv().map_err(|_| Error::Closed)??;
        Ok(Self {
            tx,
            readonly: false,
            in_transaction: Cell::new(false),
        })
    }

    fn request(&self, action: Action, sql: &'static str, inputs: &[&dyn Bind]) -> Result<Reply> {
        let mut args = Values::default();
        for value in inputs {
            value.bind(&mut args)?;
        }
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .try_send(Request {
                action,
                sql,
                args: args.0,
                reply,
            })
            .map_err(|_| Error::Closed)?;
        rx.recv().map_err(|_| Error::Closed)?
    }

    pub(crate) fn write(&self, sql: &'static str, args: &[&dyn Bind]) -> Result<usize> {
        Ok(self.request(Action::Execute, sql, args)?.changes)
    }

    pub(crate) fn read(&self, sql: &'static str, args: &[&dyn Bind]) -> Result<Vec<Record>> {
        Ok(self.request(Action::Read, sql, args)?.rows)
    }

    pub(crate) fn one<T>(
        &self,
        sql: &'static str,
        args: &[&dyn Bind],
        decode: impl FnOnce(&Record) -> Result<T>,
    ) -> Result<T> {
        let rows = self.read(sql, args)?;
        decode(rows.first().ok_or(Error::NotFound)?)
    }

    pub(crate) fn script(&self, sql: &'static str) -> Result<()> {
        self.request(Action::Script, sql, &[]).map(|_| ())
    }

    /// Group named operations into a deferred transaction.
    pub fn transaction(&self) -> Result<Transaction<'_>> {
        self.begin("BEGIN")
    }

    /// Acquire the writer lock before checking state or fencing tokens.
    pub fn immediate(&self) -> Result<Transaction<'_>> {
        self.begin("BEGIN IMMEDIATE")
    }

    pub(crate) fn begin(&self, sql: &'static str) -> Result<Transaction<'_>> {
        if self.in_transaction.get() {
            return Err(Error::InvalidQuery);
        }
        self.script(sql)?;
        self.in_transaction.set(true);
        Ok(Transaction(self))
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.request(Action::Close, "", &[]);
    }
}

/// A sequence of operations that rolls back unless committed.
pub struct Transaction<'a>(&'a Store);

impl std::ops::Deref for Transaction<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        self.0
    }
}

impl Transaction<'_> {
    /// Make the changes durable. A failed commit also attempts rollback.
    pub fn commit(self) -> Result<()> {
        self.0.script("COMMIT")?;
        self.0.in_transaction.set(false);
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.0.in_transaction.replace(false) {
            let _ = self.0.script("ROLLBACK");
        }
    }
}
