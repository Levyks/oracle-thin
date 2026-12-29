# Apache Arrow

With the feature `arrow`, a result can be columns in the format that Polars, DataFusion, DuckDB and many others read:

```sh
cargo add oracle-thin --features arrow
```

```rust,no_run
# #[cfg(feature = "arrow")]
# async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
let batch = connection.query_arrow("SELECT id, name, price FROM articles", ()).await?;
println!("{} rows of {}", batch.num_rows(), batch.schema());
# Ok(())
# }
```

It is a `RecordBatch` of `arrow-array` 60. Your program needs the same version of that crate.

## Many rows

`arrow_batches` gives you the rows as they arrive. The next ones are on their way while you use a batch:

```rust,no_run
# #[cfg(feature = "arrow")]
# async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
let mut batches = connection.arrow_batches("SELECT * FROM readings", ()).await?;
while let Some(batch) = batches.next().await? {
    println!("{} more", batch.num_rows());
}
# Ok(())
# }
```

## Which types you get

| In the database | In Arrow |
| --- | --- |
| `NUMBER(p)` with up to 18 digits | `Int8`, `Int16`, `Int32` or `Int64` |
| `NUMBER(p, s)`, and more digits | `Decimal128` |
| `NUMBER` without a precision, such as `COUNT(*)` | `Float64` |
| `BINARY_FLOAT`, `BINARY_DOUBLE` | `Float32`, `Float64` |
| `VARCHAR2`, `CHAR`, `ROWID` | `Utf8` |
| `CLOB`, `LONG`, `JSON` | `LargeUtf8` |
| `RAW` | `Binary` |
| `BLOB` | `LargeBinary` |
| `DATE`, `TIMESTAMP` | `Timestamp` |
| `TIMESTAMP` with a time zone | `Timestamp` in UTC |
| `INTERVAL` | `Duration`, or `Interval` for years and months |
| `BOOLEAN` | `Boolean` |

A `CLOB` or `BLOB` needs [`inline_lobs`](connections.md#settings).

`Float64` rounds a `NUMBER` to about 15 digits. To choose other types, give a schema with a field for each column:

```rust,no_run
# #[cfg(feature = "arrow")]
# async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
use std::sync::Arc;

use arrow_schema::{DataType, Field, Schema};

let sql = "SELECT site, SUM(price) FROM articles GROUP BY site";
let schema = Arc::new(Schema::new(vec![
    Field::new("site", DataType::Utf8, false),
    Field::new("total", DataType::Decimal128(38, 2), true),
]));
let batch = connection.arrow_batches(sql, ()).await?.with_schema(schema)?.all().await?;
# Ok(())
# }
```

A value that doesn't fit into its type is an error, and nothing is cut off.

## Insert a batch

Its columns are the parameters, in their order. All rows are sent in one trip:

```rust,no_run
# #[cfg(feature = "arrow")]
# async fn run(connection: oracle_thin::Connection, batch: arrow_array::RecordBatch) -> oracle_thin::Result<()> {
let insert = "INSERT INTO articles (id, name, price) VALUES (:1, :2, :3)";
connection.execute_arrow(insert, &batch).await?;
connection.commit().await?;
# Ok(())
# }
```
