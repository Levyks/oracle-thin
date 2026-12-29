# Errors

| `Error::…` | What happened | The connection |
| --- | --- | --- |
| `Oracle` | the database refused a statement | goes on |
| `Data` | a value can't be sent or read | goes on, unless the message says that it is closed |
| `Refused` | the server doesn't want the connection | |
| `Authentication` | the server couldn't prove that it knows the password | |
| `Config` | the URL or the settings can't be used | |
| `Timeout` | connecting took too long | |
| `Closed` | it was closed, or a call was cancelled halfway | is closed |
| `Io` | the network failed | is closed |
| `Protocol` | the server sent something that this driver doesn't know | is closed |

A wrong password is an `Oracle` error with the number 1017.

```rust,no_run
# use oracle_thin::{Connection, Error};
# async fn run(connection: Connection) -> oracle_thin::Result<()> {
match connection.execute("INSERT INTO meters (id) VALUES (:1)", (7,)).await {
    Err(e) if e.code() == Some(1) => println!("it is there already"),
    Err(Error::Oracle(e)) => println!("{} at byte {:?}", e.message, e.position),
    other => drop(other?),
}
# Ok(())
# }
```

`code` is the number after `ORA-`. `position` is the place in the SQL where the database found a mistake.

## After an error

A statement that fails undoes what it did itself, and the transaction goes on. Oracle doesn't stop a transaction after an error, as Postgres does.

There is one case where a connection closes although the statement worked: when it filled a parameter with a value that can't be read, such as a text that isn't valid. Nobody would know what was done, so nothing of the transaction is saved.

## Did the commit work?

If `commit` or `execute_and_commit` fails with `Io` or `Closed`, the server may have saved it before the connection broke. Look, before you do it again.
