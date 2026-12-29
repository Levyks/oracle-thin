# oracle-thin

An async driver for Oracle databases, written in Rust. It runs on tokio and needs none of Oracle's client libraries.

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

**It is experimental.** It is tested on Oracle 21 and 23, and on both of them in the older protocol that version 19 speaks. Nobody has tried it on a real server of version 19 yet. The protocol it needs exists since 12.1.

**[Guides, and how it compares](https://levyks.github.io/oracle-thin/)** · [API](https://docs.rs/oracle-thin)

## What it does

- **Every row and every digit.** `query` returns the whole result, and a `NUMBER` that doesn't fit the type you ask for is an error, never another number. [Correctness](docs/correctness.md) says how that is checked.
- **Parameters** as a tuple or by name, and rows as tuples or [your own types](docs/queries.md#your-own-types).
- **[Lists](docs/writing.md#lists)** of any length in one trip to the server, with the commit in the same one if you like.
- **[PL/SQL](docs/plsql.md)**: `OUT` and `IN OUT` parameters, `REF CURSOR`, `RETURNING … INTO`.
- **[Large values](docs/values.md#clob-and-blob)**: `CLOB`, `BLOB`, `LONG` and `JSON`.
- **[Connections](docs/connections.md)**: a pool, TLS, and calls that can be cancelled without losing the connection.

| Feature | Adds |
| --- | --- |
| `tls` (on by default) | encrypted connections, by rustls |
| `deadpool` | a pool |
| `chrono`, `decimal`, `uuid`, `json` | the types of `chrono`, `rust_decimal`, `uuid` and `serde_json` as values |

It doesn't do wallets, object types, `VECTOR` and scrollable cursors. [Known limits](docs/limits.md) has the whole list.

## Speed

Next to `oracle-rs` 0.1.7, on Oracle 23 in a container on the same machine:

SPEED

[How it was measured](https://levyks.github.io/oracle-thin/performance/). `cargo run --release` in `bench` repeats it.

## Working on it

The tests need a server, and a user who may create tables and users in it. They clean up after themselves:

```sh
docker run -d -e ORACLE_PASSWORD=secret -p 1521:1521 gvenzl/oracle-free:23-slim-faststart
ORACLE_THIN_URL=oracle://system:secret@127.0.0.1:1521/FREEPDB1 cargo test --all-features
```

With `ORACLE_THIN_FIELD_VERSION=12` as well, they speak as a driver for version 19 does. They also compile the examples in this file and in `docs`, and run those of the website, which is in `site`.

## Where it comes from

It started as [`oracle-rs`](https://github.com/stiang/oracle-rs) by Stian Grytøyr, and was made for [Queria](https://github.com/Levyks/queria). The part that speaks to the server was written anew. `NOTICE` says what comes from python-oracledb and OracleNIO.

It is licensed under either MIT or Apache 2.0, as `oracle-rs` is. Oracle is a trademark of Oracle Corporation, which has nothing to do with this project.
