# Your first query

You need Rust 1.90 or newer and a database. This starts one in a container:

```sh
docker run -d -e ORACLE_PASSWORD=secret -p 1521:1521 gvenzl/oracle-free:23-slim-faststart
```

Add the driver and tokio:

```sh
cargo add oracle-thin
cargo add tokio --features macros,rt-multi-thread
```

Nothing of Oracle's has to be installed, neither here nor where your program runs. That is also true if your database is an [Oracle 11g](old-servers.md).

## Connect and ask

```rust,no_run
use oracle_thin::{Connection, Result};

#[tokio::main]
async fn main() -> Result<()> {
    let url = "oracle://system:secret@localhost:1521/FREEPDB1";
    let connection = Connection::connect(url).await?;

    let table = "CREATE TABLE meters
        (id NUMBER PRIMARY KEY, name VARCHAR2(80), site VARCHAR2(20))";
    connection.execute(table, ()).await?;

    let insert = "INSERT INTO meters VALUES (:1, :2, :3)";
    let meters = [(1, "Main hall", "north"), (2, "Garage", "south")];
    connection.execute_batch(insert, meters).await?;
    connection.commit().await?;

    let sql = "SELECT id, name FROM meters WHERE site = :1";
    for row in connection.query(sql, ("north",)).await? {
        println!("{}: {}", row.get::<i64>("id")?, row.get::<String>("name")?);
    }
    connection.close().await
}
```

- `query` returns every row. For very many, [read them one after the other](queries.md#many-rows).
- Parameters are a tuple. With one value, that is `("north",)`, and with none `()`.
- `get` reads a value as the type you name. If it doesn't fit, that is an error and never another value.

## Nothing is saved until you commit

Oracle starts a transaction with the first change, and there is no mode that saves each statement. So `commit` is up to you, and closing a connection undoes the rest. To save a single statement, [`execute_and_commit`](writing.md#save-in-the-same-trip) does both in one trip to the server.

## Next

- [Queries](queries.md): parameters, your own types, large results.
- [Insert, update and delete](writing.md): lists, and what a statement returns.
- [Connections](connections.md): pools, encryption, time limits.
- [Which driver?](which-driver.md): this one, Oracle's own, and the others.
