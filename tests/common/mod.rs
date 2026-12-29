//! Connecting to the server of the tests.

#![allow(dead_code, reason = "each of the test programs needs something else")]

use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use futures_util::FutureExt as _;
use oracle_thin::*;

pub fn config() -> Config {
    let url = std::env::var("ORACLE_THIN_URL").expect("ORACLE_THIN_URL");
    let config: Config = url.parse().unwrap();
    let config = config.session("TIME_ZONE", "+00:00").first_rows(100);
    match std::env::var("ORACLE_THIN_FIELD_VERSION") {
        Ok(version) => config.newest_field_version(version.parse().unwrap()),
        Err(_) => config,
    }
}

/// Whether the server is older than this version, which means that it doesn't have what comes next.
pub fn lacks(connection: &Connection, version: [u8; 2]) -> bool {
    connection.server_version()[..2] < version[..]
}

/// Whether the tests speak as a driver from before version 20, see `config`.
pub fn is_older() -> bool {
    std::env::var("ORACLE_THIN_FIELD_VERSION").is_ok_and(|v| v.parse::<u8>().unwrap() < 14)
}

/// What a row has in a column.
pub fn at(row: &Row, column: usize) -> ValueRef<'_> {
    row.get(column).unwrap()
}

pub async fn connect() -> Connection {
    Connection::connect_with(config()).await.unwrap()
}

pub async fn with_table(
    connection: Connection,
    columns: &str,
    test: impl AsyncFnOnce(Connection, String),
) {
    with_table_like(connection, &format!("({columns})"), test).await;
}

/// Runs a test with a table of its own, which is dropped also after a failure.
pub async fn with_table_like(
    connection: Connection,
    definition: &str,
    test: impl AsyncFnOnce(Connection, String),
) {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("thin_{}_{number}", std::process::id());
    let sql = format!("CREATE TABLE {name} {definition}");
    connection.execute(&sql, &[]).await.unwrap();
    let result = AssertUnwindSafe(test(connection, name.clone())).catch_unwind().await;
    let connection = connect().await;
    // The server may not have noticed yet that the test's connection is gone.
    connection.execute("ALTER SESSION SET DDL_LOCK_TIMEOUT = 30", &[]).await.unwrap();
    connection.execute(&format!("DROP TABLE {name} PURGE"), &[]).await.unwrap();
    result.unwrap_or_else(|panic| resume_unwind(panic));
}
