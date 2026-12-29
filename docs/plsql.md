# PL/SQL

A block runs with `execute`, as any statement does. It ends with `;` and has no `/` after it.

```rust,no_run
# use oracle_thin::{Connection, Result, params};
# async fn run(connection: Connection) -> Result<()> {
let block = "BEGIN billing.close_month(:year, :month); END;";
connection.execute(block, params! { year: 2026, month: 12 }).await?;
# Ok(())
# }
```

## Parameters that are filled

| For the procedure it is | Send |
| --- | --- |
| `IN` | the value |
| `OUT`, or what a function returns | `Value::out(type)` |
| `IN OUT` | `Value::in_out(value)` |

```rust,no_run
# use oracle_thin::{Connection, OracleType, Result, Value, params};
# async fn run(connection: Connection) -> Result<()> {
let block = "BEGIN :total := billing.add_tax(:price, :currency); END;";
let result = connection
    .execute(block, params! {
        total: Value::out(OracleType::Number),
        price: 100,
        currency: Value::in_out("EUR"),
    })
    .await?;
let total: f64 = result.output(0)?;
let currency: String = result.output(1)?;
# Ok(())
# }
```

Outputs count in the order they have in the block, without the ones that are only read. If you mark one wrongly, the error says which and how it should be.

For a NULL that is `IN OUT`, say of what type: `Value::in_out(Value::NullOf(OracleType::Date))`.

Records and collections work too. [Objects and collections](objects.md#in-plsql) shows how.

## Cursors

A procedure that opens a `SYS_REFCURSOR` gives you rows to read:

```rust,no_run
# use oracle_thin::{Connection, Cursor, OracleType, Result, Value};
# async fn run(connection: Connection) -> Result<()> {
let block = "BEGIN billing.open_invoices(:1, :2); END;";
let result = connection.execute(block, (2026, Value::out(OracleType::Cursor))).await?;
let mut invoices = connection.fetch_cursor(result.output::<Cursor>(0)?);
while let Some(invoice) = invoices.next().await? {
    println!("{}", invoice.get::<String>("customer")?);
}
# Ok(())
# }
```

A block can open several, and you can read them in turns. When you drop one, it is closed.

## Procedures with mistakes

Oracle creates a procedure even if it doesn't compile. `compilation_errors` tells, and the view `user_errors` says why:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection, source: &str) -> Result<()> {
if connection.execute(source, ()).await?.compilation_errors {
    let sql = "SELECT line, text FROM user_errors ORDER BY name, sequence";
    for (line, text) in connection.query_as::<(u32, String)>(sql, ()).await? {
        println!("line {line}: {text}");
    }
}
# Ok(())
# }
```

## What DBMS_OUTPUT printed

```rust,no_run
# use oracle_thin::{Connection, OracleType, Result, Value};
# async fn run(connection: Connection) -> Result<()> {
connection.execute("BEGIN DBMS_OUTPUT.ENABLE(NULL); END;", ()).await?;
connection.execute("BEGIN DBMS_OUTPUT.PUT_LINE('hello'); END;", ()).await?;
loop {
    let block = "BEGIN DBMS_OUTPUT.GET_LINE(:1, :2); END;";
    let line = (Value::out(OracleType::Varchar), Value::out(OracleType::Number));
    let result = connection.execute(block, line).await?;
    if result.output::<i64>(1)? == 1 {
        break;
    }
    println!("{}", result.output::<Option<String>>(0)?.unwrap_or_default());
}
# Ok(())
# }
```
