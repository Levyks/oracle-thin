# Connections

```text
oracle://user:password@host:1521/service
```

Write characters that mean something in a URL like `%40` for `@`. These can follow after a `?`, with `&` between them:

| Option | |
| --- | --- |
| `connect_timeout=5` | how many seconds connecting may take. 10 unless set |
| `sid=ORCL` | the older name of a database, in place of the service, as in `oracle://user:password@host/?sid=ORCL` |
| `tls=true` | encrypts, and trusts the public authorities |
| `tls_certificates=ca.pem` | encrypts, and trusts the ones in this file |
| `privilege=sysdba` | logs in as an administrator, which `SYS` has to |
| `shared=web` | uses the [server's own pool](#the-servers-own-pool) |

If you have an entry of `tnsnames.ora`, its `HOST`, `PORT` and `SERVICE_NAME` are what goes in here.

## Settings

`Config` has the same and more:

```rust,no_run
# #[cfg(feature = "tls")]
# async fn run() -> oracle_thin::Result<()> {
use oracle_thin::{Config, Connection, TlsConfig};

let config = Config::new("db.example.com", 2484, "ORDERS", "user", "password")
    .tls(TlsConfig::from_pem_file("ca.pem")?)
    .session("TIME_ZONE", "+00:00")
    .session("NLS_SORT", "BINARY")
    .inline_lobs(true);
let connection = Connection::connect_with(config).await?;
# Ok(())
# }
```

| Method | |
| --- | --- |
| `session` | does an `ALTER SESSION` while logging in, without a trip of its own |
| `inline_lobs` | `CLOB` and `BLOB` come with their rows |
| `first_rows` | how many rows come with the answer to a query. 128 unless set, or as many as it had the last time |
| `statement_cache_size` | how many statements stay open. 20 unless set |
| `connect_timeout` | how long connecting may take. 10 seconds unless set |
| `sdu` | the largest packet to ask for |
| `privilege` | `Privilege::SysDba` and other rights of administrators |
| `act_for` | makes it a session of another user, who has to allow that with `GRANT CONNECT THROUGH` |
| `new_password` | sets another password while logging in, also when the old one has expired |
| `shared` | uses the [server's own pool](#the-servers-own-pool) |

With `inline_lobs`, a `CLOB` or `BLOB` with nothing in it is NULL, as an empty text always is in Oracle.

## Pools

With the feature `deadpool`:

```rust,no_run
# #[cfg(feature = "deadpool")]
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
use oracle_thin::{Config, Pool};

let config: Config = "oracle://user:password@localhost/FREEPDB1".parse()?;
let pool: Pool = config.pool(16);

let connection = pool.get().await?;
connection.execute_and_commit("DELETE FROM meters WHERE id = :1", (7,)).await?;
# Ok(())
# }
```

A connection goes back when it is dropped. Before anybody else gets it, changes that weren't committed are undone, and a call that was cancelled is stopped. If that doesn't work within two seconds, a new connection takes its place.

An `ALTER SESSION` that you run on one stays. Use `Config::session` for settings that all of them should have.

### The server's own pool

Each connection has a process on the server. If many programs have few connections each, they can share processes, which Oracle calls DRCP. An administrator turns it on with `EXECUTE DBMS_CONNECTION_POOL.START_POOL()`, and you connect with `Config::shared("web")`.

The text is a class. Connections with the same one may get a session that another of them used before. A connection gives its process back when it goes to its `Pool`, or when you call `release`.

## Several calls at once

A connection does one thing at a time. Calls that you start together wait for each other, so use one connection for each if they should really run at the same time.

## Time limits and cancelling

Drop the future of a call to stop waiting, for example with `tokio::time::timeout`. The connection is in the middle of something then, and can't be used until you choose one of these:

```rust,no_run
# use oracle_thin::{Connection, Result};
use std::time::Duration;

# async fn run(connection: Connection) -> Result<()> {
let slow = connection.query("SELECT COUNT(*) FROM huge", ());
if tokio::time::timeout(Duration::from_secs(5), slow).await.is_err() {
    // Tells the server to stop. The connection and its transaction can go on.
    connection.recover().await?;
}
# Ok(())
# }
```

`recover` doesn't return while the server waits for a lock, as it doesn't listen then, so give that a limit too. `abort` closes the connection instead, and the server undoes its transaction.

## Who is doing this?

`tag` tells whoever looks after the database what a connection is doing. It shows in `v$session` and in their reports, and takes no trip:

```rust,no_run
# use oracle_thin::{Connection, Result, Tags};
# async fn run(connection: Connection) -> Result<()> {
connection.tag(Tags::default().module("billing").action("send invoices")).await?;
# Ok(())
# }
```

`session` has what the server said when you connected: the number of the session, the names of the service and the database, and a warning if the password will expire soon.

`change_password` sets another password for the user who is logged in.

## Is it still there?

`is_closed` tells what is known without asking: that a call was cancelled, or that the server closed the connection. `ping` asks the server.

## Encryption

`TlsConfig` uses [rustls](https://docs.rs/rustls), so nothing has to be installed. The server's certificate is always checked. If the PEM file has a private key too, the server sees who is connecting. For anything else, `TlsConfig::from_rustls` takes your own configuration.
