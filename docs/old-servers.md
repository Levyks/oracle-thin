# Oracle 11g

Many companies still run Oracle 11g, and many drivers have left it behind. The ones that need no client of Oracle's usually begin with 12.1. The others need an old client library that has to be installed wherever your program runs.

This driver speaks the protocol of 11g too. There is nothing to install, and nothing to turn on: it finds out which server it talks to.

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run() -> Result<()> {
let connection = Connection::connect("oracle://me:secret@old-server/XE").await?;
assert_eq!(connection.server_version()[..2], [11, 2]);
# Ok(())
# }
```

If the database only has a SID, write `oracle://me:secret@old-server/?sid=ORCL`.

## What works

Everything in these guides, as long as the server has it: lists, `RETURNING`, blocks with `OUT` and `IN OUT` parameters, cursors, objects and collections, `CLOB` and `BLOB` of any size, Arrow, named parameters, pools, and stopping calls. All tests of the driver run on 11.2 as they do on 19c and 23ai. Only what 11g doesn't have is left out of them.

One program can use old and new servers at the same time.

## SQL that 11g doesn't have

The driver sends your SQL as it is, so some of it has to be written in the older way.

**A page of rows**, instead of `FETCH FIRST`:

```rust,no_run
# use oracle_thin::{Connection, Result, Row, params};
# async fn run(connection: Connection) -> Result<Vec<Row>> {
let sql = "SELECT id, name FROM (
               SELECT q.*, ROWNUM AS place FROM (
                   SELECT id, name FROM meters ORDER BY name
               ) q WHERE ROWNUM <= :last
           ) WHERE place > :skip";
connection.query(sql, params! { skip: 40, last: 60 }).await
# }
```

**A number for a new row**, instead of an identity column:

```rust,no_run
# use oracle_thin::{Connection, OracleType, Result, Value};
# async fn run(connection: Connection) -> Result<i64> {
let sql = "INSERT INTO meters (id, name)
           VALUES (meter_numbers.NEXTVAL, :1) RETURNING id INTO :2";
let params = ("Attic", Value::out(OracleType::Number));
let result = connection.execute(sql, params).await?;
result.output(0)
# }
```

If a program has to know both, ask with `server_version`:

```rust,no_run
# use oracle_thin::{Connection, Result};
# async fn run(connection: Connection) -> Result<()> {
let has_fetch_first = connection.server_version() >= [12, 1, 0, 0, 0];
# Ok(())
# }
```

[Known limits](limits.md#what-older-servers-cant-do) lists what came with which version.

## What the driver takes care of

- **Long texts.** 11g takes 4000 bytes of text in SQL, where newer servers can take 32,767. Longer ones for a `CLOB` or `LONG` are sent in the way that it accepts.
- **Emoji in long texts.** 11g turns a long text into its own form piece by piece, and destroys some emoji and rare letters on the way. The driver sends and reads such a text in a form where that doesn't happen.
- **Lists that fail.** For a list of `INSERT … VALUES`, 11g says that every row worked, also when one failed. The driver gives you the right number in `worked`.
- **Passwords.** It logs in with the kind of password that 11g has, and with the newer ones.

## What to watch out for

- An account whose password was set before 11g, and never since, has to get it set again. The error says so.
- A password that has expired can't be replaced while logging in, only by somebody else. Changing one that is still valid works.
- Types of packages can't be parameters. Types that were made with `CREATE TYPE` can.
- 11.1 has the same protocol, but only 11.2 is tested. Anything before that is refused.
- The encryption of 11g is old. If it can't do TLS 1.2, use a tunnel for a network that you don't trust.
