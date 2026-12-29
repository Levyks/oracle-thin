# Which driver?

Rust has several drivers for Oracle. This is how they differ, as of December 2026:

| | oracle-thin | [`oracledb`](https://crates.io/crates/oracledb) | [`oracle-rs`](https://crates.io/crates/oracle-rs) | [`oracle`](https://crates.io/crates/oracle) |
| --- | --- | --- | --- | --- |
| Made by | Queria's author | Oracle | Stian Grytøyr | Kubo Takehiro |
| Calls | async, on tokio | block the thread | async, on tokio | block the thread |
| Needs Oracle's client | no | no | no | yes |
| Oldest server | **11g** | 12.1 | 12.1 | depends on the client |
| Several statements in one trip | **yes** | no | no | no |
| Objects, collections, vectors | yes | yes | yes | yes |
| Apache Arrow | yes | yes | no | no |
| Wallets, Oracle Cloud | no | yes | yes | yes |
| State | experimental | beta | 0.1 | stable |

**Take this one** if your program is async, if you have a server of version 11, or if your database is far away and trips take time.

**Take Oracle's own** if your database is in Oracle's cloud or needs a wallet, or if you want somebody at Oracle to answer. In an async program, its calls have to run in `spawn_blocking`. Check your long texts if the server is older than 23: with 19c and 21c, version 26.0.0-beta.7 gave us a `CLOB` in which some emoji were replaced by `�`.

**Take `oracle`** if you already have Oracle's client and want something that has been used for years.

[Speed](https://levyks.github.io/oracle-thin/performance/) compares the first three. If you use `oracle-rs` now, there is [a page about changing](from-oracle-rs.md).
