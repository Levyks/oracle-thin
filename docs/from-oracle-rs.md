# Coming from oracle-rs

This driver started as [`oracle-rs`](https://github.com/stiang/oracle-rs) by Stian Grytøyr, and learned most of the protocol from it. Then the part that speaks to the server was written anew, and the API changed.

| In `oracle-rs` | Here |
| --- | --- |
| `Connection::connect(address, user, password)` | `Connection::connect("oracle://user:password@address")` |
| `Connection::connect_with_config(config)` | `Connection::connect_with(config)` |
| `query(sql, &[Value::Integer(5)])` | `query(sql, (5,))` |
| `result.rows`, up to 100 | `query` returns every row |
| `row.values()[0].as_i64()` | `row.get::<i64>(0)?` |
| `BatchBuilder`, `execute_batch(&batch)` | `execute_batch(sql, rows)` |
| `execute_plsql(sql, &[BindParam::output(…)])` | `execute(sql, (Value::out(…),))` |
| `BindParam::output_cursor()`, `fetch_cursor(&cursor)` | `Value::out(OracleType::Cursor)`, `fetch_cursor(cursor)` |
| `read_clob(&locator)` | `read_lob(&lob)`, or `Config::inline_lobs(true)` |
| `deadpool-oracle` | the feature `deadpool` |

## What you gain

We compared both on Oracle 21 and 23 in December 2026, with version 0.1.7 of `oracle-rs`, which was the latest then:

- It returns the first 100 rows of a query, and says that there are no more.
- It doesn't connect to [Oracle 11g](old-servers.md), as it begins with 12.1.
- It never closes a statement, so its connection breaks after 299 of them.
- Batches of 1,000 small rows, and some results that need several packets, end with an error.

None of these happen here, and the driver is [faster](https://levyks.github.io/oracle-thin/performance/).

## What you lose

`oracle-rs` can do some things that this driver can't: wallets, `VECTOR`, object types and collections, scrollable cursors, `BFILE`, and changing a part of a LOB. If you need one of them, look at [Oracle's own driver](which-driver.md) too.
