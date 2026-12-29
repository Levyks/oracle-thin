# oracle-thin

An async driver for Oracle databases, written in Rust. It runs on tokio, needs none of Oracle's client libraries, and works with every server from **11g** to 23.

```rust,no_run
use oracle_thin::{Connection, Result};

#[tokio::main]
async fn main() -> Result<()> {
    let connection = Connection::connect("oracle://user:password@localhost/FREEPDB1").await?;

    let meters = [(1, "Main hall"), (2, "Kitchen")];
    connection.execute_batch("INSERT INTO meters (id, name) VALUES (:1, :2)", meters).await?;
    connection.commit().await?;

    for row in connection.query("SELECT id, name FROM meters WHERE id < :1", (100,)).await? {
        println!("{}: {}", row.get::<i64>("id")?, row.get::<String>("name")?);
    }
    Ok(())
}
```

**It is experimental.** All of its tests run on Oracle 11g, 19c, 21c and 23ai, but it is new, so test it with your own data before you depend on it.

**[Guides, and how it compares](https://levyks.github.io/oracle-thin/)** · [API](https://docs.rs/oracle-thin)

## What it does

- **[Oracle 11g](docs/old-servers.md)**, without an old client to install. Other drivers without a client begin with 12.1.
- **Every row and every digit.** `query` returns the whole result, and a `NUMBER` that doesn't fit the type you ask for is an error, never another number. [Correctness](docs/correctness.md) says how that is checked.
- **Parameters** as a tuple or by name, and rows as tuples or [your own types](docs/queries.md#your-own-types).
- **Few trips.** A [list](docs/writing.md#lists) of any length is one, with the commit in it if you like. A [pipeline](docs/writing.md#several-statements-in-one-trip) sends different statements together, and the next rows of a large result are on their way while you use the last ones.
- **[PL/SQL](docs/plsql.md)**: `OUT` and `IN OUT` parameters, `REF CURSOR`, `RETURNING … INTO`.
- **Every type**: [objects and collections](docs/objects.md), [`CLOB`, `BLOB`, `BFILE`](docs/values.md#clob-and-blob), `JSON`, `XMLTYPE` and [`VECTOR`](docs/values.md#vectors).
- **[Apache Arrow](docs/arrow.md)**: results as columns, and batches as parameters.
- **[Connections](docs/connections.md)**: a pool, TLS, proxy users, administrators, and calls that can be cancelled without losing the connection.

| Feature | Adds |
| --- | --- |
| `tls` (on by default) | encrypted connections, by rustls |
| `deadpool` | a pool |
| `arrow` | results and parameters as columns of Apache Arrow |
| `chrono`, `decimal`, `uuid`, `json` | the types of `chrono`, `rust_decimal`, `uuid` and `serde_json` as values |

It doesn't do wallets, which many databases in Oracle's cloud need, and scrollable cursors. [Known limits](docs/limits.md) has the whole list, and [Which driver?](docs/which-driver.md) compares it with the others, one of which is Oracle's own.

## Speed

Next to `oracledb` 26.0.0-beta.7, which is Oracle's own, and `oracle-rs` 0.1.7, on Oracle 23, over a network where a trip to the server and back takes one millisecond:

| | oracle-thin | oracledb | oracle-rs |
| --- | --- | --- | --- |
| One row by key | 2.6 ms | 2.6 ms | 2.6 ms |
| Ten rows by key, one query each | 2.8 ms | 26.2 ms | 26.2 ms |
| 200 rows with a CLOB of 2 KB | 4.8 ms | 6.7 ms | fails |
| Insert and commit one row | 7.3 ms | 9.8 ms | 9.9 ms |
| 20,000 rows of longer texts | 81 ms | 131 ms | fails |
| 100,000 rows | 57 ms | 336 ms | stops after 100 |

[How it was measured](https://levyks.github.io/oracle-thin/performance/). It has the numbers without a network too, and `cargo run --release` in `bench` repeats them.

## Working on it

The tests need a server, and a user who may create tables and users in it. They clean up after themselves:

```sh
docker run -d -e ORACLE_PASSWORD=secret -p 1521:1521 gvenzl/oracle-free:23-slim-faststart
ORACLE_THIN_URL=oracle://system:secret@127.0.0.1:1521/FREEPDB1 cargo test --all-features
```

With `ORACLE_THIN_FIELD_VERSION=12` as well, they speak as a driver for version 19 does. The servers of versions 11, 21 and 23 are in the workflow; for 19c, Oracle's own image needs an account. They also compile the examples in this file and in `docs`, and run those of the website, which is in `site`.

## Where it comes from

It started as [`oracle-rs`](https://github.com/stiang/oracle-rs) by Stian Grytøyr, and was made for [Queria](https://github.com/Levyks/queria). The part that speaks to the server was written anew. `NOTICE` says what comes from python-oracledb and OracleNIO, and what was learned from go-ora.

It is licensed under either MIT or Apache 2.0, as `oracle-rs` is. Oracle is a trademark of Oracle Corporation, which has nothing to do with this project.
