# Values

| In Rust | Sent as | Reads |
| --- | --- | --- |
| `i32`, `i64`, `u32`, `u64` and smaller | `NUMBER` | a `NUMBER` that is whole and fits. Also `i128` |
| `f64`, `f32` | `BINARY_DOUBLE` | `BINARY_DOUBLE`, `BINARY_FLOAT` or `NUMBER`, only as `f64` |
| `Number` | `NUMBER` | `NUMBER` |
| `bool` | `BOOLEAN`: since Oracle 23, or 12.1 in blocks | `BOOLEAN`, or a `NUMBER` that is 0 or 1 |
| `&str`, `String`, `char` | `VARCHAR2` | text of any kind, `ROWID` and `JSON`, as `String` |
| `&[u8]`, `Vec<u8>` | `RAW` | `RAW` and `LONG RAW`, as `Vec<u8>` |
| `DateTime` | `TIMESTAMP`, with a time zone if it has one | `DATE` and every `TIMESTAMP` |
| `Interval` | `INTERVAL DAY TO SECOND` | the same |
| `Lob` | `CLOB` or `BLOB` | `CLOB` and `BLOB` |
| `Option<T>` | NULL for `None` | NULL too |

Everything is a [`Value`](https://docs.rs/oracle-thin/latest/oracle_thin/enum.Value.html) in between, which you can use directly too.

## Types of other crates

| Feature | Type | In the database |
| --- | --- | --- |
| `chrono` | `DateTime<Utc>`, `DateTime<FixedOffset>` | `TIMESTAMP WITH TIME ZONE` |
| `chrono` | `NaiveDateTime` | `TIMESTAMP`. It reads a `DATE` too |
| `chrono` | `NaiveDate` | `DATE`. Reading one that has a time is an error |
| `chrono` | `TimeDelta` | `INTERVAL DAY TO SECOND` |
| `decimal` | `rust_decimal::Decimal` | `NUMBER` |
| `uuid` | `Uuid` | `RAW(16)` |
| `json` | `serde_json::Value` | `JSON`, or a text |

```sh
cargo add oracle-thin --features chrono,decimal
```

## Numbers

A `NUMBER` has up to 40 digits, more than any number of Rust. `Number` keeps all of them:

```rust
use oracle_thin::Number;

let price: Number = "12345678901234567890.123456789".parse()?;
assert_eq!(price.to_string(), "12345678901234567890.123456789");
assert_eq!(price.to_i64(), None);
# Ok::<_, oracle_thin::Error>(())
```

Reading one as `i64` or `Decimal` only works if nothing gets lost. `f64` is the exception: it takes the nearest one.

## Dates and times

A `DATE` has a time of day, down to the second. A `TIMESTAMP` has fractions, and `DateTime` keeps all nine digits.

For a column that is a `DATE`, send a `Value::Date` or a `NaiveDate`. If you compare it with a `TIMESTAMP`, Oracle converts every row of the column first and can't use its index.

## Text

Oracle doesn't tell an empty text from NULL. Whatever you store as `""` comes back as `None`.

A text that isn't sent as a `Lob` can have 32,767 bytes for a block, and as many as the column allows for an `INSERT` or `UPDATE`. Elsewhere in SQL the limit of the server counts, which is often 4000 bytes.

## CLOB and BLOB

A column of these arrives as a `Lob`, which only says where the content is. Reading it is another trip:

```rust,no_run
# use oracle_thin::{Connection, Lob, Result};
# async fn run(connection: Connection) -> Result<()> {
let sql = "SELECT body FROM reports WHERE id = :1";
let row = connection.query_one(sql, (7,)).await?;
let body = connection.read_lob(&row.get::<Lob>("body")?).await?;
println!("{:?}", body.as_str());
# Ok(())
# }
```

If you want all of them anyway, connect with [`inline_lobs`](connections.md#settings). They are a `String` or a `Vec<u8>` then and come with their rows, which is much faster for many small ones.

To write one, send a text or bytes as they are. `create_lob` makes one on the server, for functions and blocks that need more than 32,767 bytes.

## What can't be read

Object types, `VECTOR`, `BFILE`, `UROWID` and cursors inside a query are an error that names the column. Convert them in SQL, for example with `TO_CHAR` or `JSON_OBJECT`. [Known limits](limits.md) has the rest.
