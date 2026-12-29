//! Compares this driver with `oracledb`, which is Oracle's own, and with `oracle-rs`, on a server in
//! ORACLE_THIN_URL:
//!
//! `cargo run --release -- [part of a name] [alone]`
//!
//! With `alone`, only this driver runs, and ten times as often, which is for a profiler.
//!
//! With `THIN_BENCH_DELAY=1000`, a trip to the server and back takes that many microseconds longer,
//! as in a network.
//!
//! All do the same work in turns, and what they read is compared. The time that passes has the
//! server's part in it, the CPU time and the allocations haven't. `oracle-rs` 0.1.7 never closes a
//! statement on the server, which allows 300, so it gets a new connection for each round.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use cpu_time::ProcessTime;

struct Counting;
static COUNT: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// SAFETY: it only counts, and passes everything on.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

type Failure = Box<dyn std::error::Error>;

const ONE: &str = "SELECT id, name, price, at FROM thin_bench WHERE id = :1";
const MANY: &str = "SELECT id, name, price, at, note FROM thin_bench WHERE id <= :1";
const NUMBERS: &str =
    "SELECT id, price, id * 7, price / 3, MOD(id, 10) FROM thin_bench WHERE id <= :1";
const TEXTS: &str =
    "SELECT name, note, name || '!', RPAD(name, 200, 'é') FROM thin_bench WHERE id <= :1";
const LOBS: &str = "SELECT id, body FROM thin_bench_lobs WHERE id <= :1";
const INSERT: &str = "INSERT INTO thin_bench_target VALUES (:1, :2, :3)";

/// What a scenario found: how many rows, and a sum over them.
type Found = (u64, f64);

mod thin {
    use super::*;
    use oracle_thin::{Connection, ValueRef};

    pub async fn open(url: &str) -> Result<Connection, Failure> {
        let config: oracle_thin::Config = url.parse()?;
        Ok(Connection::connect_with(config.inline_lobs(true)).await?)
    }

    fn size(value: ValueRef<'_>) -> f64 {
        match value {
            ValueRef::String(text) => text.len() as f64,
            other => other.as_f64().unwrap_or(0.0),
        }
    }

    pub async fn read(c: &Connection, sql: &str, most: i64) -> Result<Found, Failure> {
        let mut found = (0, 0.0);
        let mut rows = c.rows(sql, (most,)).await?;
        while let Some(row) = rows.next().await? {
            found.0 += 1;
            for value in row.values() {
                found.1 += size(value?);
            }
        }
        Ok(found)
    }

    /// So many small queries that don't depend on each other.
    pub async fn several(c: &Connection, count: i64) -> Result<Found, Failure> {
        let mut found = (0, 0.0);
        let mut pipeline = c.pipeline();
        for id in 1..=count {
            pipeline.add(ONE, (id,));
        }
        for result in pipeline.run().await? {
            for row in result.rows {
                found.0 += 1;
                for value in row.values() {
                    found.1 += size(value?);
                }
            }
        }
        Ok(found)
    }

    pub async fn insert(c: &Connection, batch: i64) -> Result<Found, Failure> {
        let rows = (0..batch).map(|id| (id, format!("name {id}"), id as f64 / 4.0));
        let done = c.execute_batch_and_commit(INSERT, rows).await?.rows_affected;
        Ok((done, 0.0))
    }
}

mod other {
    use super::*;
    use oracle_rs::{BatchBuilder, Config, Connection, OracleType, Value};

    pub async fn open(url: &str) -> Result<Connection, Failure> {
        let config: oracle_thin::Config = url.parse()?;
        let oracle_thin::ServiceMethod::ServiceName(service) = &config.service else {
            return Err("it needs a service".into());
        };
        let login = url.trim_start_matches("oracle://").split_once('@').ok_or("no user")?.0;
        let (user, password) = login.split_once(':').ok_or("no password")?;
        let config = Config::new(&config.host, config.port, service, user, password);
        Ok(Connection::connect_with_config(config).await?)
    }

    fn size(value: &Value) -> f64 {
        match value {
            Value::String(text) => text.len() as f64,
            Value::Integer(number) => *number as f64,
            Value::Float(number) => *number,
            Value::Number(number) => number.as_str().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub async fn read(c: &Connection, sql: &str, most: i64) -> Result<Found, Failure> {
        let mut found = (0, 0.0);
        let mut result = c.query(sql, &[Value::Integer(most)]).await?;
        loop {
            for row in &result.rows {
                found.0 += 1;
                for (value, column) in row.values().iter().zip(&result.columns) {
                    found.1 += match value {
                        Value::Lob(oracle_rs::LobValue::Locator(lob)) => {
                            c.read_clob(lob).await?.len() as f64
                        }
                        Value::Lob(oracle_rs::LobValue::Inline(bytes)) => bytes.len() as f64,
                        // It gives out numbers as text.
                        Value::String(text) if column.oracle_type == OracleType::Number => {
                            text.parse()?
                        }
                        other => size(other),
                    };
                }
            }
            if !result.has_more_rows {
                return Ok(found);
            }
            let (cursor, columns) = (result.cursor_id, std::mem::take(&mut result.columns));
            result = c.fetch_more(cursor, &columns, 1000).await?;
            if result.columns.is_empty() {
                result.columns = columns;
            }
            if result.cursor_id == 0 {
                result.cursor_id = cursor;
            }
        }
    }

    pub async fn insert(c: &Connection, batch: i64) -> Result<Found, Failure> {
        let mut rows = BatchBuilder::new(INSERT);
        for id in 0..batch {
            rows = rows.add_row(vec![
                Value::Integer(id),
                Value::String(format!("name {id}")),
                Value::Float(id as f64 / 4.0),
            ]);
        }
        let done = c.execute_batch(&rows.build()).await?.total_rows_affected;
        c.commit().await?;
        Ok((done, 0.0))
    }
}

/// Oracle's own driver. It has no `async`, so a call keeps its thread busy until it is done.
mod official {
    use super::*;
    use oracledb::{BindParameters, Config, Connection, ToDbValue};

    pub fn open(url: &str) -> Result<Connection, Failure> {
        let rest = url.trim_start_matches("oracle://");
        let (login, address) = rest.split_once('@').ok_or("no user")?;
        let (user, password) = login.split_once(':').ok_or("no password")?;
        let config =
            Config::default().set_credentials(user, password).set_connect_string(address)?;
        Ok(oracledb::connect(config)?)
    }

    pub fn read(c: &Connection, sql: &str, most: i64) -> Result<Found, Failure> {
        let mut found = (0, 0.0);
        // Unless told, it asks for 2 rows at first and for 100 each time after that. Its guide for
        // tuning says to ask for more.
        let statement = c.statement(sql)?.prefetch_rows(128).fetch_array_size(1000);
        let mut statement = statement.build()?;
        for row in statement.query(&[&most])? {
            let row = row?;
            found.0 += 1;
            for (i, column) in row.columns().iter().enumerate() {
                found.1 += match column.db_type().name() {
                    "DB_TYPE_NUMBER" => row.get::<Option<f64>>(i)?.unwrap_or(0.0),
                    "DB_TYPE_TIMESTAMP" => 0.0,
                    _ => row.get::<Option<&str>>(i)?.map_or(0.0, |text| text.len() as f64),
                };
            }
        }
        Ok(found)
    }

    pub fn insert(c: &Connection, batch: i64) -> Result<Found, Failure> {
        let rows: Vec<_> =
            (0..batch).map(|id| (id, format!("name {id}"), id as f64 / 4.0)).collect();
        let rows: Vec<[&dyn ToDbValue; 3]> =
            rows.iter().map(|(id, name, price)| [id as _, name as _, price as _]).collect();
        let rows: Vec<&[&dyn ToDbValue]> = rows.iter().map(|row| &row[..]).collect();
        let done = c.execute_batch(INSERT, BindParameters::Slice(&rows))?.rows_affected();
        c.commit()?;
        Ok((done, 0.0))
    }
}

#[derive(Default)]
struct Side {
    times: Vec<Duration>,
    cpu: Duration,
    allocations: u64,
    bytes: u64,
    runs: u32,
    found: Option<Found>,
    failure: Option<String>,
}

impl Side {
    async fn run(&mut self, times: u32, mut work: impl AsyncFnMut() -> Result<Found, Failure>) {
        if self.failure.is_some() {
            return;
        }
        let (count, bytes) = (COUNT.load(Relaxed), BYTES.load(Relaxed));
        let cpu = ProcessTime::now();
        for _ in 0..times {
            let start = Instant::now();
            // Some mistakes make a driver wait for something that never comes.
            match tokio::time::timeout(Duration::from_secs(20), work()).await {
                Ok(Ok(found)) => self.found = Some(found),
                Ok(Err(e)) => return self.failure = Some(e.to_string()),
                Err(_) => return self.failure = Some("it waits forever".to_owned()),
            }
            self.times.push(start.elapsed());
        }
        self.cpu += cpu.elapsed();
        self.allocations += COUNT.load(Relaxed) - count;
        self.bytes += BYTES.load(Relaxed) - bytes;
        self.runs += times;
    }

    fn print(&mut self, name: &str) {
        if let Some(failure) = &self.failure {
            let failure: String = failure.chars().take(90).collect();
            return println!("  {name:<12} fails: {failure}");
        }
        self.times.sort_unstable();
        let runs = f64::from(self.runs);
        let micros = |time: Duration| time.as_secs_f64() * 1e6;
        println!(
            "  {name:<12} {:>10.0} µs {:>10.0} µs CPU {:>9.0} allocations {:>8.0} KB   {:?}",
            micros(self.times[self.times.len() / 2]),
            micros(self.cpu) / runs,
            self.allocations as f64 / runs,
            self.bytes as f64 / runs / 1024.0,
            self.found.unwrap_or_default(),
        );
    }
}

/// Passes everything on, and later: half of `trip` in each direction. It takes nothing from how
/// much fits through. These are threads, as the timer of an async program is too coarse for this.
fn far_away(url: &str, trip: Duration) -> Result<String, Failure> {
    use std::io::{Read as _, Write as _};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc;

    let config: oracle_thin::Config = url.parse()?;
    let server = (config.host.clone(), config.port);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let pass = move |mut from: TcpStream, mut to: TcpStream| {
        let (sender, receiver) = mpsc::channel::<(Instant, Vec<u8>)>();
        std::thread::spawn(move || {
            let mut buffer = vec![0; 1 << 16];
            while let Ok(length @ 1..) = from.read(&mut buffer) {
                let due = Instant::now() + trip / 2;
                if sender.send((due, buffer[..length].to_vec())).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            for (due, data) in receiver {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if to.write_all(&data).is_err() {
                    return;
                }
            }
            let _ = to.shutdown(Shutdown::Both);
        });
    };
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (Ok(client), Ok(server)) = (client, TcpStream::connect(&server)) else { return };
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            let (Ok(client2), Ok(server2)) = (client.try_clone(), server.try_clone()) else {
                return;
            };
            pass(client, server);
            pass(server2, client2);
        }
    });
    let near = format!("127.0.0.1:{port}");
    Ok(url.replace(&format!("{}:{}", config.host, config.port), &near))
}

/// Whether they read the same, apart from what adding up rounds.
fn same(a: Option<Found>, b: Option<Found>) -> bool {
    let (a, b) = (a.unwrap_or_default(), b.unwrap_or_default());
    a.0 == b.0 && (a.1 - b.1).abs() <= a.1.abs() * 1e-12
}

enum Work {
    Connect,
    Read(&'static str, i64),
    /// [`ONE`] for so many ids.
    Several(i64),
    Insert(i64),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Failure> {
    let mut url = std::env::var("ORACLE_THIN_URL")?;
    if let Ok(delay) = std::env::var("THIN_BENCH_DELAY") {
        url = far_away(&url, Duration::from_micros(delay.parse()?))?;
    }
    let filter = std::env::args().nth(1).unwrap_or_default();
    let alone = std::env::args().nth(2).is_some_and(|arg| arg == "alone");
    let ours = thin::open(&url).await?;
    prepare(&ours).await?;
    let theirs = official::open(&url)?;
    ours.execute("TRUNCATE TABLE thin_bench_target", ()).await?;
    println!("median time, then for each run: CPU time, allocations, and what was found");
    for (name, work, times) in [
        ("connect", Work::Connect, 5),
        ("1 row by key", Work::Read(ONE, 5), 200),
        // Few enough for `oracle-rs` to stay below its limit.
        ("10 rows by key, one query each", Work::Several(10), 20),
        ("100 rows", Work::Read(MANY, 100), 100),
        ("100 rows of numbers", Work::Read(NUMBERS, 100), 100),
        ("100000 rows", Work::Read(MANY, 100_000), 2),
        ("100000 rows of numbers", Work::Read(NUMBERS, 100_000), 2),
        ("20000 rows of texts", Work::Read(TEXTS, 20_000), 3),
        ("50 rows with a CLOB of 2 KB", Work::Read(LOBS, 50), 20),
        ("200 rows with a CLOB of 2 KB", Work::Read(LOBS, 200), 5),
        ("insert and commit 1 row", Work::Insert(1), 100),
        ("insert and commit 100 rows", Work::Insert(100), 50),
        ("insert and commit 1000 rows", Work::Insert(1000), 20),
        ("insert and commit 50000 rows", Work::Insert(50_000), 5),
    ] {
        if !name.contains(&filter) {
            continue;
        }
        println!("{name}");
        let (mut a, mut b, mut c) = (Side::default(), Side::default(), Side::default());
        for round in 0..6 {
            // The first one is for warming up.
            let times = if round == 0 { 1 } else { times };
            let times = if alone { times * 10 } else { times };
            match &work {
                Work::Connect => {
                    let work =
                        async || Ok(thin::open(&url).await?.close().await.map(|()| (0, 0.0))?);
                    a.run(times, work).await;
                }
                Work::Read(sql, most) => {
                    a.run(times, async || thin::read(&ours, sql, *most).await).await;
                }
                Work::Several(count) => {
                    a.run(times, async || thin::several(&ours, *count).await).await;
                }
                Work::Insert(batch) => {
                    a.run(times, async || thin::insert(&ours, *batch).await).await;
                }
            }
            if !alone {
                match &work {
                    Work::Connect => {
                        let work = async || {
                            official::open(&url)?.close()?;
                            Ok((0, 0.0))
                        };
                        c.run(times, work).await;
                    }
                    Work::Read(sql, most) => {
                        c.run(times, async || official::read(&theirs, sql, *most)).await;
                    }
                    Work::Several(count) => {
                        let work = async || {
                            (1..=*count).try_fold((0, 0.0), |sum, id| {
                                official::read(&theirs, ONE, id).map(|f| (sum.0 + f.0, sum.1 + f.1))
                            })
                        };
                        c.run(times, work).await;
                    }
                    Work::Insert(batch) => {
                        c.run(times, async || official::insert(&theirs, *batch)).await;
                    }
                }
            }
            if !alone && b.failure.is_none() {
                let theirs = &other::open(&url).await?;
                match &work {
                    Work::Connect => {
                        let work = async || {
                            Ok(other::open(&url).await?.close().await.map(|()| (0, 0.0))?)
                        };
                        b.run(times, work).await;
                    }
                    Work::Read(sql, most) => {
                        b.run(times, async || other::read(theirs, sql, *most).await).await;
                    }
                    Work::Several(count) => {
                        let work = async || {
                            let mut sum = (0, 0.0);
                            for id in 1..=*count {
                                let found = other::read(theirs, ONE, id).await?;
                                sum = (sum.0 + found.0, sum.1 + found.1);
                            }
                            Ok(sum)
                        };
                        b.run(times, work).await;
                    }
                    Work::Insert(batch) => {
                        b.run(times, async || other::insert(theirs, *batch).await).await;
                    }
                }
            }
            if round == 0 {
                for side in [&mut a, &mut b, &mut c] {
                    *side = Side { failure: side.failure.take(), ..Side::default() };
                }
            }
        }
        a.print("oracle-thin");
        if alone {
            continue;
        }
        for (side, name) in [(&mut c, "oracledb"), (&mut b, "oracle-rs")] {
            if side.failure.is_none() && !same(a.found, side.found) {
                let found = side.found.unwrap_or_default();
                side.failure = Some(format!("found {found:?} without an error"));
            }
            side.print(name);
        }
    }
    Ok(())
}

/// Makes the tables, unless they are there.
async fn prepare(c: &oracle_thin::Connection) -> Result<(), Failure> {
    let there =
        "SELECT COUNT(*) FROM user_tables WHERE table_name LIKE 'THIN\\_BENCH%' ESCAPE '\\'";
    if c.query_one(there, ()).await?.get::<i64>(0)? == 3 {
        return Ok(());
    }
    for sql in [
        "CREATE TABLE thin_bench (id NUMBER PRIMARY KEY, name VARCHAR2(80), price NUMBER(12, 2),
             at TIMESTAMP, note VARCHAR2(200))",
        "INSERT INTO thin_bench SELECT LEVEL, 'meter number ' || LEVEL, MOD(LEVEL * 7919, 1000000) / 100,
             TIMESTAMP '2026-01-01 00:00:00' + NUMTODSINTERVAL(LEVEL, 'SECOND'),
             CASE WHEN MOD(LEVEL, 3) > 0 THEN 'a note about it that is a little longer ' || LEVEL END
             FROM dual CONNECT BY LEVEL <= 100000",
        "CREATE TABLE thin_bench_lobs (id NUMBER PRIMARY KEY, body CLOB)",
        "INSERT INTO thin_bench_lobs SELECT LEVEL, RPAD('x', 2000, 'y') FROM dual CONNECT BY LEVEL <= 200",
        "CREATE TABLE thin_bench_target (id NUMBER, name VARCHAR2(80), price BINARY_DOUBLE)",
    ] {
        c.execute(sql, ()).await?;
    }
    Ok(c.commit().await?)
}
