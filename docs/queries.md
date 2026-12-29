# Queries

In the examples, `connection` is a [`Connection`](connections.md).

## Which method

| Method | Gives you |
| --- | --- |
| `query` | every row |
| `query_as` | every row, as a tuple or your own type |
| `query_one` | the only row. None or several are an error |
| `query_opt` | the only row or `None`. Several are an error |
| `rows` | one row after the other |

`execute` runs any statement, and for a query it returns only the first rows, with `has_more_rows`.

## Parameters

Write `:1`, `:2` and so on, or names. Never put values into the text of a statement.

```rust,no_run
# use oracle_thin::{Connection, Result, Value, params};
# async fn run(connection: Connection) -> Result<()> {
// In their order.
let sql = "SELECT * FROM meters WHERE site = :1 AND id > :2";
connection.query(sql, ("north", 5)).await?;

// By name, in any order.
let sql = "SELECT * FROM meters WHERE site = :site AND id > :id";
connection.query(sql, params! { id: 5, site: "north" }).await?;

// More than 12, or a list that is only known when the program runs.
let sites = ["north", "south"].map(Value::from);
let places: Vec<String> = (1..=sites.len()).map(|n| format!(":{n}")).collect();
let sql = format!("SELECT * FROM meters WHERE site IN ({})", places.join(", "));
connection.query(&sql, &sites).await?;
# Ok(())
# }
```

If you give names in a tuple's order, they count in the order they first appear in the statement. A name that is missing, unknown or there twice is an error before anything is sent.

`None` is NULL. Remember that `= NULL` is never true in SQL.

## Read a row

```rust,no_run
# use oracle_thin::{Row, Result};
# fn read(row: Row) -> Result<()> {
let id: i64 = row.get(0)?;
let name: String = row.get("name")?;
let note = row.get::<Option<String>>("note")?;
let (id, name) = row.read::<(i64, String)>()?;
# Ok(())
# }
```

A column is meant by its place, from 0, or by its name in any case. NULL needs an `Option`, and is an error otherwise. [Values](values.md) lists which types fit.

A `&str` or `&[u8]` borrows from the row, which saves copying the text:

```rust,no_run
# use oracle_thin::{Row, Result};
# fn read(row: Row) -> Result<()> {
let name: &str = row.get("name")?;
# Ok(())
# }
```

The rows that arrived together share their memory, until the last of them is dropped. So if you keep a few rows out of many, keep their values instead.

## Your own types

Say once how a row becomes one, and `query_as` does the rest:

```rust,no_run
use oracle_thin::{Connection, FromRow, Result, Row};

struct Meter {
    id: i64,
    name: Option<String>,
}

impl FromRow for Meter {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Meter { id: row.get("id")?, name: row.get("name")? })
    }
}

async fn meters(connection: &Connection) -> Result<Vec<Meter>> {
    connection.query_as("SELECT id, name FROM meters", ()).await
}
```

If you want queries that are checked while you compile, look at [Queria](https://levyks.github.io/queria/), which is built on this driver.

## Many rows

`rows` keeps only a part of the result in memory:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection) -> Result<()> {
let mut rows = connection.rows("SELECT id, name FROM meters", ()).await?;
while let Some(row) = rows.next().await? {
    println!("{}", row.get::<String>("name")?);
}
# Ok(())
# }
```

You can run other statements on the same connection in between, and stop whenever you like.

The first 128 rows come with the answer to the query, so most queries need one trip to the server. After that, each trip brings more rows than the one before, up to about a megabyte. From the second trip on, the next rows are on their way while you use the ones that are here.

If your program read all rows of a query, the connection remembers how many there were. The next time, all of them come with the first answer. To decide that yourself, set [`Config::first_rows`](connections.md#settings).

## The same statement again

A connection keeps the last 20 statements open on the server, found by their text. Running one again skips the parsing. That is another reason for parameters: a text with the values in it is a new statement each time.
