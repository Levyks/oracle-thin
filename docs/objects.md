# Objects and collections

Types that somebody made with `CREATE TYPE`, and the records and collections of packages.

```sql
CREATE TYPE address AS OBJECT (street VARCHAR2(80), zip VARCHAR2(9));
CREATE TYPE phones AS VARRAY(10) OF VARCHAR2(20);
CREATE TABLE people (id NUMBER, home address, phone phones);
```

## Read them

An object is an `Object`, and `get` reads its attributes as it reads the columns of a row. `items` reads what a collection has:

```rust,no_run
# use oracle_thin::{Connection, Object, Result};
# async fn run(connection: Connection) -> Result<()> {
for row in connection.query("SELECT id, home, phone FROM people", ()).await? {
    let home: &Object = row.get("home")?;
    println!("{}: {}", row.get::<i64>("id")?, home.get::<&str>("street")?);

    let phone: Option<&Object> = row.get("phone")?;
    let numbers: Vec<String> = phone.map_or(Ok(Vec::new()), Object::items)?;
    println!("{}", numbers.join(", "));
}
# Ok(())
# }
```

An attribute can be an object or a collection itself. An object of a subtype has the attributes of that type too, whatever type its column has.

## Send them

`object_type` asks the server what a type looks like, once for each connection. Then `object` makes one from the values of its attributes, and `list` makes a nested table or a `VARRAY`:

```rust,no_run
# use oracle_thin::{Connection, Result, params};
# async fn run(connection: Connection) -> Result<()> {
let address = connection.object_type("address").await?;
let phones = connection.object_type("phones").await?;

let home = address.object(params! { street: "Main St 7", zip: "10115" })?;
let numbers = phones.list(["+49 30 1234", "+49 171 5678"])?;
let insert = "INSERT INTO people VALUES (:1, :2, :3)";
connection.execute(insert, (1, home, numbers)).await?;
# Ok(())
# }
```

An attribute that you leave out is NULL. A value of the wrong type is an error right there, before anything is sent. For a NULL in place of a whole object, send `Value::NullObject(address.clone())`.

A collection is also a way to send a list to a query:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection, ids: Vec<i64>) -> Result<()> {
let numbers = connection.object_type("SYS.ODCINUMBERLIST").await?;
let sql = "SELECT name FROM meters WHERE id IN (SELECT column_value FROM TABLE(:1))";
let rows = connection.query(sql, (numbers.list(ids)?,)).await?;
# Ok(())
# }
```

## In PL/SQL

Since Oracle 12.1, this works for the types of packages too. A record is made with `object`, and a `TABLE OF … INDEX BY PLS_INTEGER` with `map`, from keys and values:

```rust,no_run
# use oracle_thin::{Connection, Object, Result, Value, params};
# async fn run(connection: Connection) -> Result<()> {
// PACKAGE billing: TYPE line IS RECORD (name VARCHAR2(80), amount NUMBER);
//                  TYPE lines IS TABLE OF line INDEX BY PLS_INTEGER;
let lines = connection.object_type("billing.lines").await?;
let line = lines.item_type().expect("it has records");
let tea = line.object(params! { name: "tea", amount: 3 })?;

let block = "BEGIN billing.check_lines(:1, :2); END;";
let filled = Value::OutObject(lines.clone());
let result = connection.execute(block, (lines.map([(1, tea)])?, filled)).await?;
for (key, line) in result.output::<Object>(0)?.entries::<&Object>()? {
    println!("{key}: {}", line.get::<String>("name")?);
}
# Ok(())
# }
```

`Value::OutObject` is for a parameter that is `OUT`, and `Value::in_out` works with an object as with any other value.

## What to know

- A `CLOB` or `BLOB` in an object is always a `Lob`, which [`read_lob`](values.md#clob-and-blob) reads.
- `REF`, `ANYDATA` and keys that are texts can't be read. The error names the attribute.
- If another program changes a type, a connection that knew the old one has to be opened again.
- Oracle 23 hangs when an object goes into a table that stores a part of it with `NESTED TABLE … STORE AS`, if that part is of a type that is `NOT FINAL`. Its own driver has the same problem.
