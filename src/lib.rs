//! An async driver for Oracle databases, without any of Oracle's own libraries.
//!
//! Start with [`Connection`]:
//!
//! ```no_run
//! use oracle_thin::{Connection, params};
//!
//! # async fn run() -> oracle_thin::Result<()> {
//! let connection = Connection::connect("localhost:1521/FREEPDB1", "user", "password").await?;
//! let sql = "SELECT id, name FROM meters WHERE id > :1";
//! for row in connection.query(sql, params![5]).await? {
//!     println!("{}: {}", row.get::<i64>("id")?, row.get::<String>("name")?);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! [`Config`] has the settings of a connection, [`params!`] makes parameters, and [`Row::get`]
//! reads what came back as any type that is [`FromValue`].
//!
//! It is tested with Oracle 21 and 23. The protocol it speaks exists since 12.1.
//!
//! # Features
//!
//! - `tls`, on by default: encrypted connections.
//! - `chrono`: its dates and times as values.
//! - `decimal`: `rust_decimal::Decimal` as a value.

mod buffer;
mod capabilities;
mod config;
mod connection;
mod convert;
mod crypto;
mod date;
mod error;
mod handshake;
mod lob;
mod number;
mod oson;
#[cfg(test)]
mod recorded;
mod reply;
mod request;
mod rows;
mod statement;
#[cfg(feature = "tls")]
mod tls;
mod types;
mod value;
mod wire;

pub use config::{Config, ServiceMethod};
pub use connection::{Connection, QueryResult};
pub use convert::FromValue;
pub use date::{DateTime, Interval, Zone};
pub use error::{Error, OracleError, Result};
pub use lob::Lob;
pub use number::Number;
pub use rows::Rows;
#[cfg(feature = "tls")]
pub use rustls;
pub use statement::StatementKind;
#[cfg(feature = "tls")]
pub use tls::TlsConfig;
pub use value::{ColumnIndex, ColumnInfo, OracleType, Row, Value};

/// Its examples are compiled with the tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
