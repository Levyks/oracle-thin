# Which driver?

Rust has several drivers for Oracle. This is how they differ, as of December 2026:

| | oracle-thin | [`oracledb`](https://crates.io/crates/oracledb) | [`oracle-rs`](https://crates.io/crates/oracle-rs) | [`oracle`](https://crates.io/crates/oracle) |
| --- | --- | --- | --- | --- |
| Calls | async, on tokio | block the thread | async, on tokio | block the thread |
| Needs Oracle's client | no | no | no | yes |
| Oldest server | **11g** | 12.1 | 12.1 | depends on the client |
| Several statements in one trip | **yes** | no | no | no |
| Objects, collections, vectors | yes | yes | yes | yes |
| Apache Arrow | yes | yes | no | no |
| Wallets, Oracle Cloud | no | yes | yes | yes |
| State | experimental | beta | 0.1 | stable |

**Take this one** if your program is async, if you have a server of version 11, or if your database is far away and trips take time.

**Take Oracle's own** if your database is in Oracle's cloud or needs a wallet, or if you want somebody at Oracle to answer. In an async program, its calls have to run in `spawn_blocking`. Look at [its bugs](#bugs-in-oracles-driver) first.

**Take `oracle`** if you already have Oracle's client and want something that has been used for years.

[Speed](https://levyks.github.io/oracle-thin/performance/) compares the first three. If you use `oracle-rs` now, there is [a page about changing](from-oracle-rs.md).

## Bugs in Oracle's driver

We ran the same cases through both drivers, on Oracle 21c and 23ai. These went wrong with `oracledb` 26.0.0-beta.7 of December 2026, and work here. It is a beta, so a later version may have fixed them.

**The program ends**

- `execute_batch` with an empty list. Here it is an error.
- An `OracleNumber` of 40 digits with an odd number of them before the point, such as 3.333…, as a parameter. Oracle can't hold it, and here it is an error.

**Wrong data, without an error**

- Some emoji in a long `CLOB` become `�` when you read it, if the server is older than 23.
- An `OracleNumber` closer to zero than 1e-130 is saved as a broken value, which Oracle takes for a negative one. Here it is an error before anything is sent.
- An object of a subtype is read without the attributes that the subtype adds.

**It waits forever**

- Inserting an object in which a part of a `NOT FINAL` type is NULL, if the table has a `NESTED TABLE … STORE AS`.

**Valid SQL that fails**

- `RETURN … INTO`, which means the same as `RETURNING … INTO`, gives ORA-03146.
- `JSON_OBJECT(name : name)` asks for a parameter, because the second `name` is taken for one.

**A text that can't be read**

- `read_to_string` on the `Lob` of a long `CLOB` fails if one of the pieces that it reads ends in the middle of an emoji. Here `read_lob` returns the whole text. With `read_lob_part`, you choose the pieces, and they mustn't end there either.
