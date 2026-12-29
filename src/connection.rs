use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use lru::LruCache;
use tokio::sync::{Mutex, MutexGuard};

use crate::buffer::{Output, text};
use crate::capabilities::Capabilities;
use crate::config::Config;
use crate::convert::{FromRow, FromValue};
use crate::date;
use crate::error::{Error, OracleError, Result};
use crate::handshake::{self, LoggedIn};
use crate::lob::{Lob, Operation};
use crate::object::ObjectType;
use crate::params::{Given, Params};
use crate::reply::{Asked, NO_MORE_ROWS, Reply, Way, message, utf16};
use crate::request::{self, Execute, function};
use crate::row::Row;
use crate::rows::Rows;
use crate::session::{Session, Tags};
use crate::statement::{self, Parsed, StatementKind};
use crate::value::{ColumnInfo, ColumnObject, Declared, OracleType, Value, declare};
use crate::wire::Wire;

mod objects;
mod pipeline;

pub use pipeline::{Pipeline, PipelineError};

/// What a statement did.
#[derive(Clone, Debug)]
pub struct QueryResult {
    pub columns: Arc<[ColumnInfo]>,
    /// The first rows of a query.
    pub rows: Vec<Row>,
    /// How many rows were inserted, changed or deleted.
    pub rows_affected: u64,
    /// More rows are waiting, see [`Connection::fetch_more`].
    pub has_more_rows: bool,
    /// What was put into each [`Value::Out`]: one value, or for `RETURNING` one for each row.
    pub outputs: Vec<Vec<Value>>,
    /// The statement made a procedure, trigger or the like, but it can't run. The view
    /// `user_errors` tells why.
    pub compilation_errors: bool,
    /// The rest of the rows.
    rest: Option<Rest>,
    /// See [`next_fetch`](Self::next_fetch).
    next_fetch: u32,
}

/// Where the rows of a query go on.
#[derive(Clone, Debug)]
struct Rest {
    run: Arc<Run>,
    /// How many rows came before.
    given: u64,
    /// The last of them. The server leaves out what is the same in the next one.
    last: Option<Row>,
}

/// How much may arrive at once. This is more than what a network has on its way.
const MOST: usize = 0x10_0000;
const MOST_ROWS: usize = 20_000;

/// How many rows to ask for after so many, that had this size. More each time, so that a long
/// result needs few trips, and somebody who stops early didn't ask for much in vain.
fn next_fetch(rows: usize, size: usize) -> u32 {
    let fit = MOST / (size / rows.max(1)).max(1);
    (rows * 8).min(fit).clamp(100, MOST_ROWS) as u32
}

/// The rows of a query that a block opened, a `REF CURSOR`. They can be read once, with
/// [`Connection::fetch_cursor`], on the connection that it came from.
#[derive(Clone, Debug)]
pub struct Cursor(Arc<Run>);

impl Cursor {
    pub(crate) fn new(cursor: u16, columns: Arc<[ColumnInfo]>) -> Self {
        // Without that, servers before 23 don't expect a NULL among the rows, and fail.
        Cursor(Arc::new(Run::new(cursor, columns, true)))
    }

    pub fn columns(&self) -> &[ColumnInfo] {
        &self.0.columns
    }
}

/// One run of a query. As long as a result refers to it, its rows can be fetched.
#[derive(Debug)]
struct Run {
    cursor: u16,
    columns: Arc<[ColumnInfo]>,
    /// How many rows the server gave out.
    given: AtomicU64,
    /// How many bytes they had.
    size: AtomicU64,
    /// The server has to be told how to send the columns before it gives out the first row.
    defines: bool,
}

impl Run {
    fn new(cursor: u16, columns: Arc<[ColumnInfo]>, defines: bool) -> Self {
        let zero = || AtomicU64::new(0);
        Run { cursor, columns, given: zero(), size: zero(), defines }
    }
}

impl QueryResult {
    /// How many rows are worth asking for with [`Connection::fetch_more`]. It depends on how many
    /// came with this result, and how large they were.
    pub fn next_fetch(&self) -> u32 {
        self.next_fetch
    }

    /// The rows of a query, one after the other: the ones here, and then those that are left. See
    /// [`Connection::rows`].
    pub fn into_rows(self, connection: &Connection) -> Rows<'_> {
        Rows::new(connection, self)
    }

    /// Reads what a statement put into a place: the first [`Value::Out`] or [`Value::InOut`] of
    /// its parameters is 0. It is an error if `RETURNING` found no row, or several.
    pub fn output<T: for<'r> FromValue<'r>>(&self, index: usize) -> Result<T> {
        let mut values = self.returned(index)?;
        match (values.pop(), values.len()) {
            (Some(value), 0) => Ok(value),
            (None, _) => Err(Error::Data("the statement returned no value".to_owned())),
            (_, more) => {
                let count = more + 1;
                Err(Error::Data(format!("the statement returned {count} values, not one")))
            }
        }
    }

    /// Reads what `RETURNING` put into a place, for each row that was changed.
    pub fn returned<T: for<'r> FromValue<'r>>(&self, index: usize) -> Result<Vec<T>> {
        let missing = || Error::Data(format!("the statement had no place {index} to fill"));
        let values = self.outputs.get(index).ok_or_else(missing)?;
        let read = values.iter().map(|value| {
            let read = if value.is_null() { T::null() } else { T::from_value(value.into()) };
            read.ok_or_else(|| {
                let ty = std::any::type_name::<T>();
                Error::Data(if value.is_null() {
                    format!("output {index} is NULL, so it can only be read as an Option<{ty}>")
                } else {
                    format!("output {index} can't be read as {ty}")
                })
            })
        });
        read.collect()
    }

    fn new(reply: Reply, run: Option<Arc<Run>>) -> Self {
        let rows = Row::all(reply.page);
        let next_fetch = next_fetch(rows.len(), reply.size);
        let rest = run.map(|run| {
            let more = rows.len() as u64;
            let given = run.given.fetch_add(more, Ordering::Relaxed) + more;
            run.size.fetch_add(reply.size as u64, Ordering::Relaxed);
            Rest { run, given, last: rows.last().cloned().or(reply.before) }
        });
        QueryResult {
            has_more_rows: rest.is_some(),
            next_fetch,
            rest,
            columns: reply.columns,
            rows,
            rows_affected: reply.end.rows,
            outputs: reply.outputs,
            compilation_errors: reply.end.compilation_errors,
        }
    }
}

impl QueryResult {
    /// The result of a query that ran, but gave out no rows yet.
    fn of(Cursor(run): Cursor) -> Self {
        QueryResult {
            columns: Arc::clone(&run.columns),
            rows: Vec::new(),
            rows_affected: 0,
            has_more_rows: true,
            outputs: Vec::new(),
            compilation_errors: false,
            next_fetch: next_fetch(0, 0),
            rest: Some(Rest { run, given: 0, last: None }),
        }
    }
}

/// A connection to a database.
///
/// Nothing is saved until [`commit`](Self::commit), as always in Oracle. Calls at the same
/// time wait for each other.
///
/// Dropping the future of a call leaves the connection in the middle of it. It can't be used
/// any more then, which [`is_closed`](Self::is_closed) tells, and [`abort`](Self::abort) makes
/// the server stop.
///
/// ```no_run
/// # async fn run() -> oracle_thin::Result<()> {
/// use oracle_thin::Connection;
///
/// let connection = Connection::connect("oracle://user:password@localhost/FREEPDB1").await?;
/// let sql = "SELECT id, name FROM meters WHERE site = :1";
/// for row in connection.query(sql, ("north",)).await? {
///     println!("{}: {}", row.get::<i64>("id")?, row.get::<String>("name")?);
/// }
/// # Ok(())
/// # }
/// ```
pub struct Connection {
    inner: Mutex<Inner>,
    logged_in: LoggedIn,
}

/// Where a call is.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    /// Part of a message may be on its way.
    Sending,
    /// The server works, or its answer is arriving.
    Waiting,
}

struct Inner {
    wire: Wire,
    caps: Capabilities,
    state: State,
    sequence: u8,
    in_transaction: bool,
    inline_lobs: bool,
    /// See [`Config::first_rows`].
    first_rows: Option<u32>,
    /// The statements that the server has ready, by their text.
    statements: Option<LruCache<Box<str>, Cached>>,
    /// Runs of statements that aren't among them any more, but may have rows that somebody wants.
    open: Vec<(u16, Weak<Run>)>,
    /// Statements to forget, which is told with the next call.
    unused: Vec<u16>,
    /// Those that the server was told with a call that isn't over.
    closing: Vec<u16>,
    /// The number of the statement that a call is about, or 0.
    running: u16,
    /// How many statements may still be open without anybody knowing their number, as the answer
    /// with it was given up.
    lost: u32,
    /// How many minutes the zone of the database is ahead of UTC, once somebody needed it.
    zone: Option<i16>,
    /// Temporary LOBs that somebody has to free.
    lobs: u32,
    /// Rows that were asked for before somebody needs them. The answer is on its way, and has to be
    /// read before anything else.
    ahead: Option<Ahead>,
    /// The ones that had to be read before they were needed.
    arrived: Vec<Ahead>,
    /// The types of objects that somebody needed, by the name that was asked for.
    types: HashMap<String, ObjectType>,
    /// What the server should be told about the program with the next call.
    tags: Option<Tags>,
    /// What it was told with a call that may not have been sent.
    telling: Option<Tags>,
    /// The process belongs to the server's own pool.
    is_shared: bool,
}

/// The next rows of a query, which were asked for already.
struct Ahead {
    run: Weak<Run>,
    cursor: u16,
    reply: Reply,
    /// Why they can't be read.
    failure: Option<Error>,
}

/// A statement whose answer has to be read.
struct Sent {
    reply: Reply,
    /// How many lists of parameters it runs for.
    lists: usize,
    /// The number the server had given it before.
    cursor: u16,
}

/// A statement that ran before.
struct Cached {
    parsed: Parsed,
    /// The number the server gave it, or 0.
    cursor: u16,
    declared: Vec<Declared>,
    columns: Arc<[ColumnInfo]>,
    /// The columns as the server described them, if it was told to send some as something else.
    described: Option<Arc<[ColumnInfo]>>,
    /// The last time it ran, while a result has rows left.
    run: Weak<Run>,
    /// How many rows to ask for when it runs.
    first_rows: u32,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection").finish_non_exhaustive()
    }
}

impl Connection {
    /// Connects to `oracle://user:password@host:port/service`. What else can be in it is with
    /// [`Config`].
    pub async fn connect(url: &str) -> Result<Self> {
        Self::connect_with(url.parse()?).await
    }

    pub async fn connect_with(config: Config) -> Result<Self> {
        let (wire, logged_in) = handshake::connect(&config).await?;
        let size = std::num::NonZeroUsize::new(config.statement_cache_size);
        let inner = Inner {
            wire,
            caps: logged_in.caps,
            state: State::Idle,
            // Logging in took up to three.
            sequence: 3,
            in_transaction: false,
            inline_lobs: config.inline_lobs,
            first_rows: config.first_rows,
            statements: size.map(LruCache::new),
            open: Vec::new(),
            unused: Vec::new(),
            closing: Vec::new(),
            running: 0,
            lost: 0,
            zone: None,
            lobs: 0,
            ahead: None,
            arrived: Vec::new(),
            types: HashMap::new(),
            tags: None,
            telling: None,
            is_shared: config.shared.is_some(),
        };
        Ok(Connection { inner: Mutex::new(inner), logged_in })
    }

    /// The version of the server, such as `[19, 22, 0, 0, 0]`. For what only newer ones can do,
    /// compare it: `connection.server_version() >= [12, 2, 0, 0, 0]`.
    pub fn server_version(&self) -> [u8; 5] {
        self.logged_in.version
    }

    /// What the server said about the session when it began.
    pub fn session(&self) -> &Session {
        &self.logged_in.session
    }

    /// Says what the connection is doing, for whoever looks after the database. This takes no trip,
    /// as the server is told together with the next call.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// use oracle_thin::Tags;
    ///
    /// connection.tag(Tags::default().module("billing").action("send invoices")).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn tag(&self, tags: Tags) -> Result<()> {
        self.ready().await?.tags.get_or_insert_default().merge(tags);
        Ok(())
    }

    /// Gives the user of the session another password.
    pub async fn change_password(&self, old: &str, new: &str) -> Result<()> {
        let mut inner = self.ready().await?;
        let mut out = inner.message();
        let sequence = inner.sequence();
        handshake::change_password(&mut out, &inner.caps, sequence, &self.logged_in, old, new)?;
        let mut reply = Reply::new(inner.caps, Asked::LogIn, [].into());
        inner.round(out, &mut reply).await?;
        reply.end.error.map_or(Ok(()), |e| Err(Error::Oracle(e)))
    }

    /// Gives the process of the server back to its pool until the next call, for a connection with
    /// [`Config::shared`]. What wasn't committed is undone, and rows that are left can't be read any
    /// more. For any other connection, this does nothing.
    pub async fn release(&self) -> Result<()> {
        self.ready().await?.release().await
    }

    /// Whether it can't be used any more: it failed, a call was cancelled halfway, or the server
    /// closed it. A server that is gone without a word is only noticed by a call, such as
    /// [`ping`](Self::ping).
    pub fn is_closed(&self) -> bool {
        // Whoever has the lock is using it.
        self.inner.try_lock().is_ok_and(|mut inner| inner.state != State::Idle || inner.is_stale())
    }

    /// Makes the server stop a call that was cancelled, after which the connection can be used
    /// again. What the call did, if anything, belongs to the transaction. Without such a call, this
    /// does nothing.
    ///
    /// Fails if that isn't possible, or after many such calls, and then the connection stays
    /// closed. A server that waits for a lock doesn't listen, so give this a time limit.
    pub async fn recover(&self) -> Result<()> {
        let mut inner = self.inner.lock().await;
        inner.recover().await?;
        inner.settle().await
    }

    async fn ready(&self) -> Result<MutexGuard<'_, Inner>> {
        let mut inner = self.inner.lock().await;
        if inner.state != State::Idle {
            return Err(Error::Closed);
        }
        inner.settle().await?;
        Ok(inner)
    }

    /// Whether something was changed or locked that isn't saved yet, as the server said with
    /// its last answer. Not while a call is running.
    pub fn in_transaction(&self) -> bool {
        self.inner.try_lock().is_ok_and(|inner| inner.in_transaction)
    }

    /// Runs a query and returns all of its rows. For more rows than should be in memory at once,
    /// use [`rows`](Self::rows).
    ///
    /// See [`Params`] for the ways to give parameters. For none, that is `()`.
    pub async fn query<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<Vec<Row>> {
        let mut pages = self.rows(sql, params).await?.pages();
        let mut all = pages.next().await?;
        loop {
            let mut more = pages.next().await?;
            if more.is_empty() {
                return Ok(all);
            }
            all.append(&mut more);
        }
    }

    /// Runs a query and reads each row as a tuple, or as a type of your own that is [`FromRow`].
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// let sql = "SELECT id, name FROM meters";
    /// for (id, name) in connection.query_as::<(i64, Option<String>)>(sql, ()).await? {
    ///     println!("{id}: {name:?}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn query_as<'a, T: FromRow>(
        &self,
        sql: &str,
        params: impl Params<'a>,
    ) -> Result<Vec<T>> {
        let mut pages = self.rows(sql, params).await?.pages();
        let mut all = Vec::new();
        loop {
            let rows = pages.next().await?;
            if rows.is_empty() {
                return Ok(all);
            }
            all.reserve(rows.len());
            for row in &rows {
                all.push(row.read()?);
            }
        }
    }

    /// Runs a query that has one row. None or several are an error.
    pub async fn query_one<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<Row> {
        let row = self.query_opt(sql, params).await?;
        row.ok_or_else(|| Error::Data("the query has no row, and one was expected".to_owned()))
    }

    /// Runs a query that has one row or none. Several are an error.
    pub async fn query_opt<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<Option<Row>> {
        let mut rows = self.execute(sql, params).await?.rows;
        if rows.len() > 1 {
            return Err(Error::Data("the query has more than one row".to_owned()));
        }
        Ok(rows.pop())
    }

    /// Runs a query, and gets its rows as they are needed. Other statements can run in between.
    ///
    /// From the second trip on, the next rows are on their way while you use the ones that are here.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// let mut rows = connection.rows("SELECT id FROM meters", ()).await?;
    /// while let Some(row) = rows.next().await? {
    ///     println!("{}", row.get::<i64>(0)?);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn rows<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<Rows<'_>> {
        Ok(Rows::new(self, self.execute(sql, params).await?))
    }

    /// The rows of a query that a block opened.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// use oracle_thin::{Cursor, OracleType, Value};
    ///
    /// let block = "BEGIN OPEN :1 FOR SELECT id FROM meters WHERE site = :2; END;";
    /// let result = connection.execute(block, (Value::out(OracleType::Cursor), "north")).await?;
    /// let mut rows = connection.fetch_cursor(result.output::<Cursor>(0)?);
    /// while let Some(row) = rows.next().await? {
    ///     println!("{}", row.get::<i64>(0)?);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn fetch_cursor(&self, cursor: Cursor) -> Rows<'_> {
        Rows::new(self, QueryResult::of(cursor))
    }

    /// Runs any statement. For a query, the result has the first 128 rows, or as many as
    /// [`Config::first_rows`] says, and [`fetch_more`](Self::fetch_more) gets the others.
    pub async fn execute<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<QueryResult> {
        let params = params.given();
        self.ready().await?.execute(sql, vec![params], false).await
    }

    /// Runs a statement and commits, in one trip to the server instead of two. If it fails,
    /// nothing is committed, and what the transaction did before stays open. Not for queries.
    ///
    /// A server that waits for a lock doesn't notice that a call was cancelled. So if the future of
    /// this one is dropped, the change may still be made and committed later.
    pub async fn execute_and_commit<'a>(
        &self,
        sql: &str,
        params: impl Params<'a>,
    ) -> Result<QueryResult> {
        self.batch(sql, vec![params.given()], true).await
    }

    /// Runs a statement once for each list of parameters, in one trip to the server, or in one
    /// for each if it is a block that fills parameters. If one fails, the ones before it have
    /// worked, and [`OracleError::worked`] says how many. A query can't have several.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// let meters = [(1, "north"), (2, "south")];
    /// connection.execute_batch("INSERT INTO meters (id, site) VALUES (:1, :2)", meters).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn execute_batch<'a>(
        &self,
        sql: &str,
        rows: impl IntoIterator<Item = impl Params<'a>>,
    ) -> Result<QueryResult> {
        self.batch(sql, rows.into_iter().map(Params::given).collect(), false).await
    }

    /// The same as [`execute_batch`](Self::execute_batch), and commits in the same trip if every
    /// row worked.
    pub async fn execute_batch_and_commit<'a>(
        &self,
        sql: &str,
        rows: impl IntoIterator<Item = impl Params<'a>>,
    ) -> Result<QueryResult> {
        self.batch(sql, rows.into_iter().map(Params::given).collect(), true).await
    }

    async fn batch(&self, sql: &str, rows: Vec<Given<'_>>, commits: bool) -> Result<QueryResult> {
        check_lists(sql, rows.len(), commits)?;
        self.ready().await?.execute(sql, rows, commits).await
    }

    /// The next rows of a query, for the latest result of it. They are the ones after that,
    /// whatever else ran meanwhile.
    pub async fn fetch_more(&self, result: &QueryResult, rows: u32) -> Result<QueryResult> {
        self.ready().await?.fetch_more(result, rows).await
    }

    /// The same, and asks for the ones after them, which arrive while somebody uses these.
    pub(crate) async fn fetch_and_ask(&self, result: &QueryResult) -> Result<QueryResult> {
        let mut inner = self.ready().await?;
        let next = inner.fetch_more(result, result.next_fetch).await?;
        inner.ask(&next).await?;
        Ok(next)
    }

    /// Only asks.
    pub(crate) async fn ask(&self, result: &QueryResult) -> Result<()> {
        self.ready().await?.ask(result).await
    }

    pub async fn commit(&self) -> Result<()> {
        self.ready().await?.simple(function::COMMIT).await
    }

    pub async fn rollback(&self) -> Result<()> {
        self.ready().await?.simple(function::ROLLBACK).await
    }

    /// Asks the server for a sign of life.
    pub async fn ping(&self) -> Result<()> {
        self.ready().await?.simple(function::PING).await
    }

    /// Reads a LOB: the whole of a `BLOB` as bytes, and of a `CLOB` as text.
    pub async fn read_lob(&self, lob: &Lob) -> Result<Value> {
        self.ready().await?.read_lob(lob).await
    }

    /// Makes a LOB that lasts until [`free_lob`](Self::free_lob) or the end of the session,
    /// for using a text or bytes of any length as a parameter.
    pub async fn create_lob(&self, content: &Value) -> Result<Lob> {
        self.ready().await?.create_lob(content).await
    }

    /// Asks how large a LOB is now, which only needs a trip for the ones whose
    /// [`size`](Lob::size) isn't known, or that somebody changed.
    pub async fn lob_size(&self, lob: &Lob) -> Result<u64> {
        self.ready().await?.lob_size(lob).await
    }

    /// Reads a part of a LOB: up to `amount` from `from`, which is 0 for its start. Both count what
    /// its [`size`](Lob::size) does, so a part of a `CLOB` mustn't begin or end in the middle of an
    /// emoji, which counts as 2.
    pub async fn read_lob_part(&self, lob: &Lob, from: u64, amount: u64) -> Result<Value> {
        self.ready().await?.read_lob_part(lob, from, amount).await
    }

    /// Replaces a part of a LOB, or adds to it, from a place that is counted as in
    /// [`read_lob_part`](Self::read_lob_part). Returns how much was written.
    ///
    /// To change the one of a row, that row has to be locked: `SELECT body FROM documents WHERE
    /// id = :1 FOR UPDATE`.
    pub async fn write_lob(
        &self,
        lob: &mut Lob,
        from: u64,
        content: impl Into<Value>,
    ) -> Result<u64> {
        let content = content.into();
        self.ready().await?.write_lob(lob, from, &content).await
    }

    /// Cuts off what a LOB has after `size`.
    pub async fn trim_lob(&self, lob: &mut Lob, size: u64) -> Result<()> {
        let mut inner = self.ready().await?;
        lob.locator = inner.lob(Operation::Trim { size }, &lob.locator, &[]).await?.locator.into();
        lob.size = Some(size);
        Ok(())
    }

    /// Whether the file of a `BFILE` is there.
    pub async fn file_exists(&self, lob: &Lob) -> Result<bool> {
        Ok(self.ready().await?.lob(Operation::FileExists, &lob.locator, &[]).await?.is)
    }

    pub async fn free_lob(&self, lob: Lob) -> Result<()> {
        self.ready().await?.free_lob(&lob).await
    }

    /// Logs off, after undoing what wasn't saved.
    pub async fn close(self) -> Result<()> {
        let mut inner = self.inner.into_inner();
        // Nobody can read these any more.
        if inner.give_up() {
            let _ = inner.recover().await;
        }
        let result = if inner.state == State::Idle { inner.log_off().await } else { Ok(()) };
        inner.wire.shut_down().await;
        result
    }

    /// Makes the server stop what it is doing for this connection, and closes it. Everything
    /// that wasn't saved is undone.
    pub async fn abort(self) {
        let mut inner = self.inner.into_inner();
        inner.give_up();
        match inner.state {
            State::Idle => {
                let _ = inner.log_off().await;
            }
            State::Waiting => {
                let _ = inner.wire.send_break().await;
            }
            // Half a message is of no use, and the server undoes everything when the
            // connection breaks.
            State::Sending => return,
        }
        inner.wire.shut_down().await;
    }
}

impl Inner {
    fn sequence(&mut self) -> u8 {
        self.sequence = self.sequence.checked_add(1).unwrap_or(1);
        self.sequence
    }

    /// See [`Connection::is_closed`]. While rows are on their way, what arrives says nothing.
    fn is_stale(&mut self) -> bool {
        self.ahead.is_none() && self.wire.is_stale()
    }

    /// If rows are on their way, the connection is in the middle of that call from now on.
    fn give_up(&mut self) -> bool {
        let Some(ahead) = self.ahead.take() else { return false };
        (self.state, self.running) = (State::Waiting, ahead.cursor);
        true
    }

    /// Makes the way free for another call, if rows are arriving that nobody needs yet.
    async fn settle(&mut self) -> Result<()> {
        self.arrived.retain(|ahead| ahead.run.strong_count() > 0);
        if self.ahead.as_ref().is_some_and(|ahead| ahead.run.strong_count() == 0) {
            // Nobody will need them, and finding them may take the server a long time.
            self.give_up();
            return self.recover().await;
        }
        let Some(mut ahead) = self.ahead.take() else { return Ok(()) };
        // If nobody waits for the end of this, they are lost.
        (self.state, self.running) = (State::Waiting, ahead.cursor);
        match self.finish(&mut ahead.reply).await {
            Ok(()) => self.running = 0,
            Err(e @ Error::Data(_)) => {
                self.recover().await?;
                ahead.failure = Some(e);
            }
            Err(e) => return Err(e),
        }
        self.arrived.push(ahead);
        Ok(())
    }

    /// See [`Connection::recover`].
    async fn recover(&mut self) -> Result<()> {
        /// Servers allow 300 open statements by default.
        const MOST_LOST: u32 = 50;
        // The LOBs of a call that nobody knows any more would stay until the end.
        if self.state == State::Sending || self.state == State::Waiting && self.lobs > 0 {
            return Err(Error::Closed);
        }
        if self.state == State::Idle {
            return Ok(());
        }
        // Only until everything is as it should be.
        self.state = State::Sending;
        let mut reply = Reply::new(self.caps, Asked::Nothing, [].into());
        self.wire.stop(&mut reply).await?;
        if self.running == 0 && reply.end.cursor == 0 {
            self.lost += 1;
            if self.lost > MOST_LOST {
                return Err(Error::Closed);
            }
        }
        self.in_transaction = reply.end.in_transaction;
        // The server may not have come to closing these, and doing it again is harmless before
        // another statement gets one of the numbers.
        let closing = std::mem::take(&mut self.closing);
        // It may name one that is ready for later, and that isn't sure to work any more.
        let running = std::mem::take(&mut self.running);
        for cursor in closing.into_iter().chain([running, reply.end.cursor]) {
            self.close(cursor);
        }
        self.state = State::Idle;
        self.simple(function::PING).await
    }

    /// Has a statement closed with the next call, and doesn't use it again.
    fn close(&mut self, cursor: u16) {
        if let Some(statements) = &mut self.statements {
            let found = statements.iter().find(|(_, s)| s.cursor == cursor);
            if let Some(sql) = found.map(|(sql, _)| sql.clone()) {
                statements.pop(&sql);
            }
        }
        self.open.retain(|(open, _)| *open != cursor);
        if cursor != 0 && !self.unused.contains(&cursor) {
            self.unused.push(cursor);
        }
    }

    /// Closes a statement, or keeps it as long as somebody may want more of its rows.
    fn retire(&mut self, cursor: u16, run: Weak<Run>) {
        if run.strong_count() > 0 {
            self.open.push((cursor, run));
        } else if cursor != 0 {
            self.unused.push(cursor);
        }
    }

    /// Starts a message, with what the server should know before.
    fn message(&mut self) -> Output {
        let unused = &mut self.unused;
        self.open.retain(|(cursor, run)| {
            let wanted = run.strong_count() > 0;
            unused.extend((!wanted).then_some(*cursor));
            wanted
        });
        let mut out = Output { small_chunks: !self.caps.large_chunks, ..Output::default() };
        if !self.unused.is_empty() {
            let sequence = self.sequence();
            request::close_cursors(&mut out, &self.caps, sequence, &self.unused);
            self.closing = std::mem::take(&mut self.unused);
        }
        self.telling = self.tags.take();
        if let Some(tags) = self.telling.take() {
            let sequence = self.sequence();
            request::tags(&mut out, &self.caps, sequence, &tags);
            self.telling = Some(tags);
        }
        out
    }

    /// Sends a message and waits for the answer.
    async fn round(&mut self, message: Output, reply: &mut Reply) -> Result<()> {
        self.state = State::Sending;
        self.wire.send(&message.data).await?;
        self.state = State::Waiting;
        self.finish(reply).await
    }

    /// Waits for the answer to a message that was sent.
    async fn finish(&mut self, reply: &mut Reply) -> Result<()> {
        reply.size = self.wire.receive(reply).await?;
        while std::mem::take(&mut reply.flushes) {
            self.state = State::Sending;
            self.wire.send(&[message::FLUSH_OUT_BINDS]).await?;
            self.state = State::Waiting;
            self.wire.receive(reply).await?;
        }
        self.state = State::Idle;
        self.closing.clear();
        self.in_transaction = reply.end.in_transaction;
        Ok(())
    }

    /// See [`Connection::release`].
    async fn release(&mut self) -> Result<()> {
        if !self.is_shared {
            return Ok(());
        }
        // The next call may get another session, which has none of these statements.
        let statements = self.statements.iter_mut().flat_map(|all| {
            std::iter::from_fn(|| all.pop_lru()).map(|(_, statement)| statement.cursor)
        });
        let open = std::mem::take(&mut self.open).into_iter().map(|(cursor, _)| cursor);
        self.unused.extend(statements.chain(open).filter(|cursor| *cursor != 0));
        self.types.clear();
        if self.in_transaction || !self.unused.is_empty() {
            self.simple(function::ROLLBACK).await?;
        }
        self.send_release(false).await
    }

    async fn send_release(&mut self, ends: bool) -> Result<()> {
        let mut out = Output::default();
        let sequence = self.sequence();
        request::release(&mut out, &self.caps, sequence, ends);
        self.state = State::Sending;
        self.wire.send(&out.data).await?;
        self.state = State::Idle;
        Ok(())
    }

    async fn log_off(&mut self) -> Result<()> {
        // It would save what was changed.
        if self.in_transaction {
            self.simple(function::ROLLBACK).await?;
        }
        if self.is_shared {
            return self.send_release(true).await;
        }
        self.simple(function::LOG_OFF).await
    }

    async fn simple(&mut self, function: u8) -> Result<()> {
        let mut out = self.message();
        let sequence = self.sequence();
        request::call(&mut out, &self.caps, function, sequence);
        let mut reply = Reply::new(self.caps, Asked::Nothing, [].into());
        self.round(out, &mut reply).await?;
        reply.end.error.map_or(Ok(()), |e| Err(Error::Oracle(e)))
    }

    async fn execute(
        &mut self,
        sql: &str,
        rows: Vec<Given<'_>>,
        commits: bool,
    ) -> Result<QueryResult> {
        let (key, mut statement) = self.take(sql);
        let rows = rows.into_iter().map(|row| row.into_places(&statement.parsed));
        let rows = match rows.collect::<Result<Vec<_>>>() {
            Ok(rows) => rows,
            Err(e) => {
                self.keep(key, statement);
                return Err(e);
            }
        };
        let fills = rows[0].iter().any(Value::is_filled);
        let block = statement.parsed.kind == StatementKind::PlSql;
        let result = if block && fills && rows.len() > 1 {
            match self.one_by_one(sql, &mut statement, &rows).await {
                Ok(result) if commits => self.simple(function::COMMIT).await.map(|()| result),
                result => result,
            }
        } else {
            self.run(sql, &mut statement, &rows, commits).await
        };
        if statement.parsed.kind == StatementKind::Ddl {
            // It may have changed one.
            self.types.clear();
        }
        self.keep(key, statement);
        result
    }

    /// Takes a statement from where it was kept, if it ran before.
    fn take(&mut self, sql: &str) -> (Box<str>, Cached) {
        let kept = self.statements.as_mut().and_then(|statements| statements.pop_entry(sql));
        let (key, mut statement) = kept.unwrap_or_else(|| {
            let statement = Cached {
                parsed: statement::parse(sql),
                cursor: 0,
                declared: Vec::new(),
                columns: [].into(),
                described: None,
                run: Weak::new(),
                // A page of 100 rows, which is common, comes with the news that it was all.
                first_rows: self.first_rows.unwrap_or(128),
            };
            (sql.into(), statement)
        });
        if statement.run.strong_count() > 0 {
            // Running it again would take away the rows that are left.
            self.start_over(&mut statement);
        }
        (key, statement)
    }

    /// Puts a statement where it is found the next time.
    fn keep(&mut self, sql: Box<str>, statement: Cached) {
        let keeps = statement.cursor != 0 && statement.parsed.kind != StatementKind::Ddl;
        match &mut self.statements {
            Some(statements) if keeps => {
                if let Some((_, old)) = statements.push(sql, statement) {
                    self.retire(old.cursor, old.run);
                }
            }
            _ => self.retire(statement.cursor, statement.run),
        }
    }

    /// Lets go of what the server has for a statement, so that it is parsed anew.
    fn start_over(&mut self, statement: &mut Cached) {
        let cursor = std::mem::take(&mut statement.cursor);
        self.retire(cursor, std::mem::take(&mut statement.run));
        statement.described = None;
    }

    /// The server can't fill the parameters of a block for several lists.
    async fn one_by_one(
        &mut self,
        sql: &str,
        statement: &mut Cached,
        rows: &[Cow<'_, [Value]>],
    ) -> Result<QueryResult> {
        let mut all = self.run(sql, statement, &rows[..1], false).await?;
        for (worked, row) in rows.iter().enumerate().skip(1) {
            let next = self.run(sql, statement, std::slice::from_ref(row), false).await;
            let next = next.map_err(|e| match e {
                Error::Oracle(e) => {
                    Error::Oracle(OracleError { worked, rows_affected: all.rows_affected, ..e })
                }
                other => other,
            })?;
            all.rows_affected += next.rows_affected;
            for (values, more) in all.outputs.iter_mut().zip(next.outputs) {
                values.extend(more);
            }
        }
        Ok(all)
    }

    async fn run(
        &mut self,
        sql: &str,
        statement: &mut Cached,
        rows: &[Cow<'_, [Value]>],
        commits: bool,
    ) -> Result<QueryResult> {
        let query = statement.parsed.kind == StatementKind::Query;
        let ran_before = statement.cursor != 0;
        let result = self.run_once(sql, statement, rows, commits).await;
        let changed = match &result {
            Err(Error::Outdated) => true,
            // The columns aren't the ones that were declared last time.
            Err(Error::Oracle(e)) => query && ran_before && matches!(e.code, 932 | 1007),
            // Something in the answer can't be read, and the rest of it is still on its way.
            Err(Error::Data(problem)) if self.state == State::Waiting => {
                if query {
                    let _ = self.recover().await;
                    return result;
                }
                // The statement did its work, but nobody knows what that was.
                let saved = if commits { "it may have been committed" } else { "nothing is saved" };
                return Err(Error::Data(format!(
                    "{problem}. The connection is closed, and {saved}"
                )));
            }
            _ => false,
        };
        if !changed {
            return result;
        }
        // Nothing was read yet, so it can start over.
        self.recover().await?;
        self.start_over(statement);
        self.run_once(sql, statement, rows, commits).await
    }

    async fn run_once(
        &mut self,
        sql: &str,
        statement: &mut Cached,
        rows: &[Cow<'_, [Value]>],
        commits: bool,
    ) -> Result<QueryResult> {
        let mut out = self.message();
        let Sent { mut reply, lists, cursor } =
            match self.write(&mut out, sql, statement, rows, commits) {
                Ok(sent) => sent,
                Err(e) => {
                    // The server wasn't told about these.
                    self.unused.append(&mut self.closing);
                    self.tags = self.telling.take();
                    return Err(e);
                }
            };
        statement.cursor = 0;
        self.running = cursor;
        self.round(out, &mut reply).await?;
        self.running = 0;
        let more = self.ran(statement, &mut reply, cursor).map_err(|e| e.of_batch(lists))?;
        self.finished(sql, statement, reply, more).await
    }

    /// Writes the message that runs a statement. If that isn't possible, nothing has changed.
    fn write(
        &mut self,
        out: &mut Output,
        sql: &str,
        statement: &mut Cached,
        rows: &[Cow<'_, [Value]>],
        commits: bool,
    ) -> Result<Sent> {
        let (params, kind) = (statement.parsed.params, statement.parsed.kind);
        if let Some(row) = rows.iter().find(|row| row.len() != params) {
            let has = row.len();
            return Err(Error::Data(format!("the statement has {params} parameters, not {has}")));
        }
        let mut declared = Vec::with_capacity(params);
        for param in 0..params {
            // A NULL without a type is of the one that the last value had.
            let before = statement.declared.get(param).cloned();
            let mut now = declare(rows, param)?.or(before).unwrap_or(Declared::NULL);
            let has_large = |row: &Cow<'_, [Value]>| {
                // The first byte of a letter that is a pair in UTF-16.
                row[param].as_str().is_some_and(|text| text.bytes().any(|byte| byte >= 0xf0))
            };
            if self.caps.breaks_stored_letters()
                && now.ty == OracleType::Varchar
                && now.size > self.caps.longest_text
                && kind != StatementKind::PlSql
                && rows.iter().any(has_large)
            {
                (now.wide, now.size) = (true, now.size.saturating_mul(2));
            }
            declared.push(now);
        }
        let query = kind == StatementKind::Query;
        let mut both = statement.declared.iter().zip(&declared);
        if query && statement.cursor != 0 && both.any(|(before, now)| before.ty != now.ty) {
            // Its columns may have other types now, which the server wouldn't tell.
            self.start_over(statement);
        }
        let binds = statement.parsed.binds.iter();
        let filled: Vec<_> = binds.map(|param| rows[0][*param].is_filled()).collect();
        // A block that fills something needs the declarations each time.
        let fills = kind == StatementKind::PlSql && filled.contains(&true);
        let known = statement.cursor != 0
            && !fills
            && statement.declared.len() == declared.len()
            && statement.declared.iter().zip(&declared).all(|(known, new)| known.covers(new));
        if known {
            declared.clone_from(&statement.declared);
        }
        let parsed = &statement.parsed;
        let mut places = Vec::new();
        for (param, _) in parsed.binds.iter().zip(&filled).filter(|(_, filled)| **filled) {
            let ty = declared[*param].ty;
            if !ty.can_be_filled() || ty == OracleType::Cursor && kind != StatementKind::PlSql {
                return Err(Error::Data(format!("a statement can't fill a {ty:?}")));
            }
            places.push(place(*param, &declared[*param]));
        }
        if kind != StatementKind::PlSql
            && filled.iter().enumerate().any(|(i, filled)| *filled != (i >= parsed.sent))
        {
            let message = "each parameter after `RETURNING ... INTO` has to be a `Value::Out`, \
                           and no other";
            return Err(Error::Data(message.to_owned()));
        }
        let asked = match kind {
            StatementKind::Query => Asked::Rows { most: statement.first_rows },
            StatementKind::PlSql => {
                let ways = parsed.binds.iter().map(|param| (param + 1, Way::of(&rows[0][*param])));
                Asked::Filled { places, ways: ways.collect() }
            }
            _ if places.is_empty() => Asked::Nothing,
            _ => Asked::Returned(places),
        };

        let sequence = self.sequence();
        let execute = Execute {
            sql,
            parsed,
            cursor: statement.cursor,
            rows,
            declared: &declared,
            known,
            define: None,
            prefetch: statement.first_rows,
            commits,
        };
        execute.write(out, &self.caps, sequence)?;
        let mut reply = Reply::new(self.caps, asked, Arc::clone(&statement.columns));
        reply.token = out.token;
        reply.runs_again = statement.cursor != 0;
        reply.described = statement.described.take().filter(|_| statement.cursor != 0);
        statement.declared = declared;
        Ok(Sent { reply, lists: rows.len(), cursor: statement.cursor })
    }

    /// Learns from the answer to a statement. Returns whether it is a query with more rows.
    fn ran(&mut self, statement: &mut Cached, reply: &mut Reply, cursor: u16) -> Result<bool> {
        let query = statement.parsed.kind == StatementKind::Query;
        let cursor = if reply.end.cursor == 0 { cursor } else { reply.end.cursor };
        let more = self.check(reply, cursor, query)?;
        statement.cursor = cursor;
        statement.described = reply.described.take();
        if query {
            reply.end.rows = 0;
        }
        Ok(more && query)
    }

    /// Does what is left to do after a statement ran.
    async fn finished(
        &mut self,
        sql: &str,
        statement: &mut Cached,
        reply: Reply,
        more: bool,
    ) -> Result<QueryResult> {
        let query = statement.parsed.kind == StatementKind::Query;
        if query
            && statement.described.is_none()
            // For a `BFILE`, version 11 sends the rows without being told anything.
            && more && reply.rows == 0
            && reply.columns.iter().any(|c| c.oracle_type.is_lob())
        {
            return self.define_lobs(sql, statement, &reply.columns).await;
        }
        self.result(statement, reply, more).await
    }

    /// Makes the result of a statement that ran.
    async fn result(
        &mut self,
        statement: &mut Cached,
        mut reply: Reply,
        more: bool,
    ) -> Result<QueryResult> {
        statement.columns = Arc::clone(&reply.columns);
        let run = more.then(|| {
            let columns = Arc::clone(&reply.columns);
            Arc::new(Run::new(statement.cursor, columns, false))
        });
        statement.run = run.as_ref().map(Arc::downgrade).unwrap_or_default();
        self.complete(&mut reply).await?;
        Ok(QueryResult::new(reply, run))
    }

    /// Does what is left to do for the values of an answer: gets the LOBs in outputs, which never have
    /// their contents. And a
    /// `TIMESTAMP WITH LOCAL TIME ZONE` comes in the zone of the database, without saying so.
    async fn complete(&mut self, reply: &mut Reply) -> Result<()> {
        let is_local = |column: &ColumnInfo| column.oracle_type == OracleType::TimestampLtz;
        if reply.rows > 0 && reply.columns.iter().any(is_local) {
            reply.page.zone = self.database_zone().await?;
        }
        if !reply.page.images.is_empty() || !reply.images.is_empty() {
            self.read_objects(reply).await?;
        }
        for value in reply.outputs.iter_mut().flatten() {
            if let Value::Cursor(Cursor(run)) = value {
                let columns = defined(&run.columns, self.inline_lobs, &self.caps);
                *run = Arc::new(Run::new(run.cursor, columns, true));
                self.open.push((run.cursor, Arc::downgrade(run)));
            }
        }
        if !self.inline_lobs {
            return Ok(());
        }
        let outputs = self.complete_outputs(&mut reply.outputs).await;
        if outputs.is_err() {
            // The statement did its work, but nobody will know. So it must not be saved.
            self.state = State::Waiting;
        }
        outputs
    }

    async fn database_zone(&mut self) -> Result<i16> {
        if let Some(zone) = self.zone {
            return Ok(zone);
        }
        let result =
            Box::pin(self.execute("SELECT DBTIMEZONE FROM dual", vec![().given()], false)).await?;
        let name = result.rows.first().map_or(Ok(None), |row| row.get::<Option<&str>>(0))?;
        let name = name.unwrap_or_default();
        let zone = date::offset(name).ok_or_else(|| {
            Error::Data(format!(
                "the time zone of the database is `{name}`, so a TIMESTAMP WITH LOCAL TIME ZONE \
                 can only be read as `CAST(... AS TIMESTAMP WITH TIME ZONE)`"
            ))
        })?;
        self.zone = Some(zone);
        Ok(zone)
    }

    async fn complete_outputs(&mut self, outputs: &mut [Vec<Value>]) -> Result<()> {
        for value in outputs.iter_mut().flatten() {
            if let Value::Lob(lob) = value {
                let lob = lob.clone();
                let temporary = lob.is_temporary();
                self.lobs += u32::from(temporary);
                *value = self.read_lob(&lob).await?;
                if temporary {
                    self.free_lob(&lob).await?;
                }
            }
        }
        Ok(())
    }

    /// Turns the error of an answer into one. Returns whether a query has more rows.
    fn check(&mut self, reply: &mut Reply, cursor: u16, query: bool) -> Result<bool> {
        match reply.end.error.take() {
            None => Ok(true),
            Some(e) if query && e.code == NO_MORE_ROWS => Ok(false),
            Some(e) => {
                self.close(cursor);
                Err(Error::Oracle(e))
            }
        }
    }

    /// Says how LOBs should arrive, and gets the first rows. The server remembers it for the next
    /// time the statement runs.
    async fn define_lobs(
        &mut self,
        sql: &str,
        statement: &mut Cached,
        described: &Arc<[ColumnInfo]>,
    ) -> Result<QueryResult> {
        let columns = defined(described, self.inline_lobs, &self.caps);
        let mut out = self.message();
        let sequence = self.sequence();
        let execute = Execute {
            sql,
            parsed: &statement.parsed,
            cursor: statement.cursor,
            rows: &[],
            declared: &[],
            known: false,
            define: Some(&columns),
            prefetch: statement.first_rows,
            commits: false,
        };
        execute.write(&mut out, &self.caps, sequence)?;
        let mut reply = Reply::new(self.caps, Asked::Rows { most: statement.first_rows }, columns);
        let cursor = std::mem::take(&mut statement.cursor);
        self.round(out, &mut reply).await?;
        let more = self.check(&mut reply, cursor, true)?;
        statement.cursor = cursor;
        statement.described = Some(Arc::clone(described));
        reply.end.rows = 0;
        self.result(statement, reply, more).await
    }

    /// Asks for the next rows of a query, and returns what has to be read then. `None` if there are
    /// none, and an error if these aren't the latest rows of it.
    async fn send_fetch(&mut self, result: &QueryResult, rows: u32) -> Result<Option<Ahead>> {
        let Some(Rest { run, last, .. }) = self.rest(result)? else { return Ok(None) };
        let mut out = self.message();
        let sequence = self.sequence();
        let most = rows.max(1);
        if run.defines && run.given.load(Ordering::Relaxed) == 0 {
            let execute = Execute {
                sql: "",
                parsed: &statement::parse("SELECT"),
                cursor: run.cursor,
                rows: &[],
                declared: &[],
                known: false,
                define: Some(&run.columns),
                prefetch: most,
                commits: false,
            };
            execute.write(&mut out, &self.caps, sequence)?;
        } else {
            request::call(&mut out, &self.caps, function::FETCH, sequence);
            out.number(run.cursor);
            out.number(most);
        }
        let mut reply = Reply::new(self.caps, Asked::Rows { most }, Arc::clone(&run.columns));
        reply.before.clone_from(last);
        self.state = State::Sending;
        self.wire.send(&out.data).await?;
        self.state = State::Idle;
        Ok(Some(Ahead { run: Arc::downgrade(run), cursor: run.cursor, reply, failure: None }))
    }

    /// Where the rows of a result go on, which can only be read once.
    fn rest<'a>(&self, result: &'a QueryResult) -> Result<Option<&'a Rest>> {
        let Some(rest @ Rest { run, given, .. }) = &result.rest else { return Ok(None) };
        let is_it = |other: &Weak<Run>| std::ptr::eq(other.as_ptr(), Arc::as_ptr(run));
        let known = self.open.iter().any(|(_, open)| is_it(open))
            || self.statements.iter().flat_map(LruCache::iter).any(|(_, s)| is_it(&s.run));
        if !known || run.given.load(Ordering::Relaxed) != *given {
            let message = "these aren't the latest rows of a query that is open on this connection";
            return Err(Error::Data(message.to_owned()));
        }
        Ok(Some(rest))
    }

    /// Has the next rows of a query sent, and doesn't wait for them.
    async fn ask(&mut self, result: &QueryResult) -> Result<()> {
        self.ahead = self.send_fetch(result, result.next_fetch).await?;
        Ok(())
    }

    async fn fetch_more(&mut self, result: &QueryResult, rows: u32) -> Result<QueryResult> {
        let Some(Rest { run, .. }) = self.rest(result)? else {
            let reply = Reply::new(self.caps, Asked::Nothing, Arc::clone(&result.columns));
            return Ok(QueryResult::new(reply, None));
        };
        let is_it = |ahead: &Ahead| std::ptr::eq(ahead.run.as_ptr(), Arc::as_ptr(run));
        if !self.arrived.iter().any(is_it) {
            self.ahead = self.send_fetch(result, rows).await?;
            self.settle().await?;
        }
        let found =
            self.arrived.iter().position(is_it).map(|index| self.arrived.swap_remove(index));
        let Ahead { mut reply, failure, .. } = found.ok_or(Error::Closed)?;
        if let Some(e) = failure {
            return Err(e);
        }
        let more = self.check(&mut reply, run.cursor, true)?;
        reply.end.rows = 0;
        if !more && self.first_rows.is_none() {
            self.learn(run, &reply);
        }
        self.complete(&mut reply).await?;
        Ok(QueryResult::new(reply, more.then(|| Arc::clone(run))))
    }

    /// Remembers how many rows a query had, now that these were the last. If it has as many the next
    /// time, all of them come with its first answer.
    fn learn(&mut self, run: &Arc<Run>, last: &Reply) {
        let rows = run.given.load(Ordering::Relaxed) as usize + last.rows;
        let size = run.size.load(Ordering::Relaxed) as usize + last.size;
        let mut statements = self.statements.iter_mut().flat_map(LruCache::iter_mut);
        let is_it = |s: &Cached| std::ptr::eq(s.run.as_ptr(), Arc::as_ptr(run));
        if rows < MOST_ROWS
            && size < MOST
            && let Some((_, statement)) = statements.find(|(_, s)| is_it(s))
        {
            // A few more than that, as the server only knows the end when it looks for another.
            statement.first_rows = (rows + rows / 8 + 1) as u32;
        }
    }

    async fn lob(&mut self, operation: Operation, locator: &[u8], data: &[u8]) -> Result<Reply> {
        let mut out = self.message();
        let sequence = self.sequence();
        request::call(&mut out, &self.caps, function::LOB, sequence);
        operation.write(&mut out, locator, data);
        let asked = Asked::Lob { operation, locator: locator.len() };
        let mut reply = Reply::new(self.caps, asked, [].into());
        self.round(out, &mut reply).await?;
        reply.end.error.take().map_or(Ok(reply), |e| Err(Error::Oracle(e)))
    }

    async fn read_lob(&mut self, lob: &Lob) -> Result<Value> {
        let size = match lob.size {
            Some(size) => size,
            None => self.lob_size(lob).await?,
        };
        self.read_lob_part(lob, 0, size).await
    }

    async fn lob_size(&mut self, lob: &Lob) -> Result<u64> {
        Ok(self.lob(Operation::Size, &lob.locator, &[]).await?.amount)
    }

    async fn read_lob_part(&mut self, lob: &Lob, from: u64, amount: u64) -> Result<Value> {
        let read = Operation::Read { offset: from + 1, amount };
        let data = match lob.ty {
            // The server doesn't take that for nothing.
            _ if amount == 0 => Vec::new(),
            OracleType::Bfile => {
                let open = self.lob(Operation::OpenFile, &lob.locator, &[]).await?.locator;
                let data = self.lob(read, &open, &[]).await;
                self.lob(Operation::CloseFile, &open, &[]).await?;
                data?.lob_data
            }
            _ => self.lob(read, &lob.locator, &[]).await?.lob_data,
        };
        match lob.ty {
            OracleType::Blob | OracleType::Bfile => Ok(Value::Bytes(data)),
            _ if lob.is_utf16() => utf16(&data).map(Value::String),
            _ => text(data).map(Value::String),
        }
    }

    /// Writes to a LOB, and returns how much that was, counted as its size is.
    async fn write_lob(&mut self, lob: &mut Lob, from: u64, content: &Value) -> Result<u64> {
        let wide: Vec<u8>;
        let (data, size) = match (content, lob.ty) {
            (Value::String(text), OracleType::Clob) if lob.is_utf16() => {
                wide = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
                (&wide[..], wide.len() / 2)
            }
            (Value::String(text), OracleType::Clob) => {
                (text.as_bytes(), text.encode_utf16().count())
            }
            (Value::Bytes(bytes), OracleType::Blob) => (&bytes[..], bytes.len()),
            _ => return Err(Error::Data(format!("this can't be written to a {:?}", lob.ty))),
        };
        if !data.is_empty() {
            let write = Operation::Write { offset: from + 1 };
            lob.locator = self.lob(write, &lob.locator, data).await?.locator.into();
        }
        let end = from + size as u64;
        lob.size = lob.size.map(|before| before.max(end));
        Ok(size as u64)
    }

    async fn free_lob(&mut self, lob: &Lob) -> Result<()> {
        self.lob(Operation::FreeTemporary, &lob.locator, &[]).await?;
        self.lobs = self.lobs.saturating_sub(1);
        Ok(())
    }

    async fn create_lob(&mut self, content: &Value) -> Result<Lob> {
        let ty = match content {
            Value::String(_) => OracleType::Clob,
            Value::Bytes(_) => OracleType::Blob,
            _ => return Err(Error::Data("a LOB has a text or bytes".to_owned())),
        };
        self.lobs += 1;
        let locator = self.lob(Operation::CreateTemporary(ty), &[0; 40], &[]).await?.locator;
        let mut lob = Lob { locator: locator.into(), ty, size: Some(0) };
        self.write_lob(&mut lob, 0, content).await?;
        Ok(lob)
    }
}

/// Whether a statement can run for this many lists of parameters.
fn check_lists(sql: &str, lists: usize, commits: bool) -> Result<()> {
    if lists == 0 {
        return Err(Error::Data("a batch needs at least one list of parameters".to_owned()));
    }
    if (lists > 1 || commits) && StatementKind::of(sql) == StatementKind::Query {
        let what = if commits { "has nothing to commit" } else { "runs with one list of values" };
        return Err(Error::Data(format!("a query {what}")));
    }
    Ok(())
}

/// Says how each LOB should come with its row. A server only sends rows with one after it was told.
pub(crate) fn defined(
    described: &[ColumnInfo],
    inline_lobs: bool,
    caps: &Capabilities,
) -> Arc<[ColumnInfo]> {
    /// The most that servers offer.
    const MOST: u32 = 0x200_0000;
    const MOST_VECTOR: u32 = 0x10_0000;
    let columns = described.iter().cloned().map(|column| match column.oracle_type {
        // It can't be read in any other way.
        OracleType::Json => ColumnInfo { size: MOST, ..column },
        OracleType::Vector => ColumnInfo { size: MOST_VECTOR, ..column },
        OracleType::Clob => ColumnInfo {
            size: 0,
            whole: inline_lobs,
            wide: column.national || caps.breaks_letters(),
            ..column
        },
        OracleType::Blob => ColumnInfo { size: 0, whole: inline_lobs, ..column },
        _ => column,
    });
    columns.collect()
}

pub(crate) fn place(param: usize, declared: &Declared) -> ColumnInfo {
    ColumnInfo {
        name: format!(":{}", param + 1),
        oracle_type: declared.ty,
        precision: 0,
        scale: 0,
        nullable: true,
        domain: None,
        annotations: Vec::new(),
        // A locator comes without a part of what it is for.
        size: if declared.ty.is_lob() { 0 } else { declared.size },
        national: false,
        wide: false,
        whole: false,
        object: declared.object.clone().map(ColumnObject::Known),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_more_each_time() {
        assert_eq!(next_fetch(128, 128 * 50), 1024);
        assert_eq!(next_fetch(1024, 1024 * 50), 8192);
        assert_eq!(next_fetch(8192, 8192 * 50), 20_000);
        assert_eq!(next_fetch(1024, 1024 * 1000), 1048);
        assert_eq!(next_fetch(100, 100 << 20), 100);
        assert_eq!(next_fetch(0, 0), 100);
    }
}
