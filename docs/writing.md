# Insert, update and delete

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection) -> Result<()> {
let sql = "UPDATE meters SET site = :1 WHERE id = :2";
let changed = connection.execute(sql, ("south", 7)).await?.rows_affected;
connection.commit().await?;
# Ok(())
# }
```

`rollback` undoes everything since the last commit. `in_transaction` tells whether there is something to save or undo. A statement that fails undoes only itself.

`CREATE TABLE`, `ALTER` and the like commit by themselves, as always in Oracle.

## Lists

`execute_batch` sends any number of rows in one trip:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection) -> Result<()> {
let meters = (0..10_000).map(|id| (id, format!("meter {id}")));
let insert = "INSERT INTO meters (id, name) VALUES (:1, :2)";
connection.execute_batch(insert, meters).await?;
connection.commit().await?;
# Ok(())
# }
```

It works for `UPDATE`, `DELETE`, `MERGE` and blocks too. A parameter needs the same type in every row, where NULL fits any.

If a row fails, the ones before it have worked and the ones after it didn't run. `worked` says how many:

```rust,no_run
# use oracle_thin::{Connection, Error, Result};
# async fn run(connection: Connection, rows: Vec<(i64, String)>) -> Result<()> {
let insert = "INSERT INTO meters (id, name) VALUES (:1, :2)";
match connection.execute_batch(insert, rows).await {
    Err(Error::Oracle(e)) => println!("row {} failed: {}", e.worked, e.message),
    other => println!("{} rows were added", other?.rows_affected),
}
# Ok(())
# }
```

## Save in the same trip

A statement and a `commit` are two trips to the server. These need only one:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection) -> Result<()> {
connection.execute_and_commit("DELETE FROM meters WHERE id = :1", (7,)).await?;

let insert = "INSERT INTO meters (id, name) VALUES (:1, :2)";
let meters = [(8, "Attic"), (9, "Cellar")];
connection.execute_batch_and_commit(insert, meters).await?;
# Ok(())
# }
```

They save everything the transaction did, not only this statement. If it fails, nothing is saved, and the transaction stays open.

Don't use them if you [cancel calls](connections.md#time-limits-and-cancelling): a server that waits for a lock doesn't notice that nobody waits any more, and would still save the change later.

## What was written

`RETURNING … INTO` fills parameters, which are marked with `Value::out`:

```rust,no_run
# use oracle_thin::{Connection, OracleType, Result, Value};
# async fn run(connection: Connection) -> Result<()> {
let sql = "INSERT INTO meters (name) VALUES (:1) RETURNING id INTO :2";
let result = connection.execute(sql, ("Attic", Value::out(OracleType::Number))).await?;
let id: i64 = result.output(0)?;

let sql = "DELETE FROM meters WHERE site = :1 RETURNING id, name INTO :2, :3";
let places = (Value::out(OracleType::Number), Value::out(OracleType::Varchar));
let result = connection.execute(sql, ("north", places.0, places.1)).await?;
let ids: Vec<i64> = result.returned(0)?;
let names: Vec<Option<String>> = result.returned(1)?;
# Ok(())
# }
```

`output` is for one row, and `returned` for any number. The first place is 0, whatever the number of the parameter is.
