# oracle-thin

An async driver for Oracle databases, written in Rust. It runs on tokio and needs none of Oracle's client libraries.

```rust,no_run
use oracle_thin::{Connection, params};

# async fn run() -> oracle_thin::Result<()> {
let connection = Connection::connect("localhost:1521/FREEPDB1", "user", "password").await?;

let insert = "INSERT INTO meters (id, name) VALUES (:1, :2)";
connection.execute(insert, params![7, "north"]).await?;
connection.commit().await?;

for row in connection.query("SELECT id, name FROM meters WHERE id > :1", params![5]).await? {
    println!("{}: {}", row.get::<i64>("id")?, row.get::<Option<String>>("name")?.unwrap_or_default());
}
# Ok(())
# }
```

**It is experimental.** It is tested on Oracle 21 and 23, and on both of them in the older protocol that version 19 speaks. Nobody has tried it on a real server of version 19 yet. The protocol it needs exists since 12.1.

## What it does

- **Queries**: all rows at once with `query`, or one after the other with `rows`, whatever their number.
- **Batches**: `execute_batch` sends many rows in one trip.
- **Statements that return something**: `RETURNING … INTO`, and `OUT` parameters of PL/SQL blocks.
- **Exact numbers**: a `NUMBER` keeps all of its digits. Reading one as a type that can't hold it is an error, and never another number.
- **Large values**: `CLOB`, `BLOB`, `LONG` and `JSON` of any size.
- **Encryption**: TLS, which Oracle calls TCPS, with the server's certificate always checked.
- **Errors**: the number after `ORA-`, the place in the SQL, and which row of a batch failed. The connection stays usable after one.
- **Cancelling**: drop the future of a call to stop waiting. `recover` stops the server too and makes the connection usable again, and `abort` closes it.

Statements that ran before are kept open on the server, so that it doesn't parse them again.

## What it doesn't do

- Wallets, Kerberos, and Oracle's own network encryption. If a server insists on the last one, use TLS.
- Object types, `VECTOR`, `REF CURSOR` and scrollable cursors.
- Pools. One of the general ones works, such as `deadpool`. Before reusing a connection, look at `is_closed` and `in_transaction`.
- Clusters are only supported as far as their listener sends a connection to another server.

## Values

| In Rust | To send | To read |
| --- | --- | --- |
| `i32`, `i64`, `u32`, `u64` | `NUMBER` | `NUMBER`, if it is whole and fits. Also `i8`, `i16`, `i128`, `u8`, `u16` |
| `f64` | `BINARY_DOUBLE` | that, `BINARY_FLOAT`, or the nearest to a `NUMBER` |
| `Number` | `NUMBER` | `NUMBER` |
| `bool` | `BOOLEAN`, since Oracle 23 | `BOOLEAN`, or a `NUMBER` that is 0 or 1 |
| `String`, `&str` | `VARCHAR2` | all kinds of text, and `JSON` |
| `Vec<u8>`, `&[u8]` | `RAW` | `RAW`, `BLOB` |
| `DateTime` | `Value::Date` or `Value::Timestamp` | `DATE` and every `TIMESTAMP` |
| `Interval` | `INTERVAL DAY TO SECOND` | the same |
| `Lob` | `CLOB`, `BLOB` | a locator |
| `Option<T>` | NULL for `None` | NULL as `None` |

`CLOB` and `BLOB` columns arrive as a `Lob`, which `read_lob` reads. With `Config::inline_lobs(true)` they are a `String` or `Vec<u8>`. For Oracle, an empty text is NULL.

These features add more types:

| Feature | Types |
| --- | --- |
| `chrono` | `DateTime<Utc>` and `DateTime<FixedOffset>` for `TIMESTAMP WITH TIME ZONE`, `NaiveDateTime` for `TIMESTAMP`, `NaiveDate` for `DATE`, `TimeDelta` for `INTERVAL DAY TO SECOND` |
| `decimal` | `rust_decimal::Decimal` for `NUMBER` |
| `tls` (on by default) | `TlsConfig`, for encrypted connections |

## More examples

What a statement returned:

```rust,no_run
# use oracle_thin::{Connection, OracleType, Value, params};
# async fn run(connection: Connection) -> oracle_thin::Result<()> {
let sql = "INSERT INTO meters (name) VALUES (:1) RETURNING id INTO :2";
let result = connection.execute(sql, params!["south", Value::Out(OracleType::Number, 22)]).await?;
let id = result.outputs[0][0].as_i64();
# Ok(())
# }
```

Many rows at once:

```rust,no_run
# use oracle_thin::{Connection, params};
# async fn run(connection: Connection) -> oracle_thin::Result<()> {
let rows: Vec<_> = (0..1000).map(|id| params![id, format!("meter {id}")].to_vec()).collect();
connection.execute_batch("INSERT INTO meters (id, name) VALUES (:1, :2)", &rows).await?;
connection.commit().await?;
# Ok(())
# }
```

An encrypted connection, and settings for the session:

```rust,no_run
# #[cfg(feature = "tls")]
# async fn run() -> oracle_thin::Result<()> {
use oracle_thin::{Config, Connection, TlsConfig};

let config = Config::new("db.example.com", 2484, "ORDERS", "user", "password")
    .tls(TlsConfig::from_pem_file("ca.pem")?)
    .session("TIME_ZONE", "+00:00");
let connection = Connection::connect_with_config(config).await?;
# Ok(())
# }
```

## Tests

They need a server, and a user who may create tables and users in it. They clean up after themselves:

```sh
docker run -d -e ORACLE_PASSWORD=secret -p 1521:1521 gvenzl/oracle-free:23-slim-faststart
ORACLE_THIN_URL=oracle://system:secret@127.0.0.1:1521/FREEPDB1 cargo test --all-features
```

With `ORACLE_THIN_FIELD_VERSION=12` as well, they speak as a driver for version 19 does.

## Where it comes from

It started as [`oracle-rs`](https://github.com/stiang/oracle-rs) by Stian Grytøyr, and was made for [Queria](https://github.com/Levyks/queria). The part that speaks to the server was written anew. `NOTICE` says what comes from python-oracledb and OracleNIO.

It is licensed under either MIT or Apache 2.0, as `oracle-rs` is. Oracle is a trademark of Oracle Corporation, which has nothing to do with this project.
