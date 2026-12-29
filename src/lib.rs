//! An async driver for Oracle databases, without any of Oracle's own libraries.
//!
//! Start with [`Connection`]:
//!
//! ```no_run
//! use oracle_thin::Connection;
//!
//! # async fn run() -> oracle_thin::Result<()> {
//! let connection = Connection::connect("oracle://user:password@localhost/FREEPDB1").await?;
//! let sql = "SELECT id, name FROM meters WHERE id > :1";
//! for row in connection.query(sql, (5,)).await? {
//!     println!("{}: {}", row.get::<i64>("id")?, row.get::<String>("name")?);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! [`Config`] has the settings of a connection, [`Params`] tells how to give parameters, and
//! [`Row::get`] reads what came back as any type that is [`FromValue`].
//!
//! It is tested with Oracle 11.2, 19, 21 and 23. What can be sent and read depends on the server, and
//! [`Connection::server_version`] tells which one it is.
//!
//! # Features
//!
//! - `tls`, on by default: encrypted connections.
//! - `chrono`: its dates and times as values.
//! - `decimal`: `rust_decimal::Decimal` as a value.
//! - `uuid`: `Uuid` as a value, for `RAW(16)`.
//! - `json`: `serde_json::Value` as a value.
//! - `deadpool`: a pool of connections.
//! - `arrow`: results and parameters as columns of Apache Arrow.

#[cfg(feature = "arrow")]
mod arrow;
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
mod object;
mod oson;
mod params;
#[cfg(feature = "deadpool")]
mod pool;
#[cfg(test)]
mod recorded;
mod reply;
mod request;
mod row;
mod rows;
mod session;
mod statement;
#[cfg(feature = "tls")]
mod tls;
mod types;
mod value;
mod vector;
mod wire;

#[cfg(feature = "arrow")]
pub use arrow::ArrowBatches;
pub use config::{Config, ServiceMethod};
pub use connection::{Connection, Cursor, Pipeline, PipelineError, QueryResult};
pub use convert::{FromRow, FromValue};
pub use date::{DateTime, Interval, YearMonth, Zone};
pub use error::{Error, OracleError, Result};
pub use lob::Lob;
pub use number::Number;
pub use object::{Object, ObjectType};
#[doc(hidden)]
pub use params::Given;
pub use params::{Named, Params};
#[cfg(feature = "deadpool")]
pub use pool::{Manager, Pool, PooledConnection};
pub use row::{ColumnIndex, Row, ValueRef};
pub use rows::Rows;
#[cfg(feature = "tls")]
pub use rustls;
pub use session::{Privilege, Session, Tags};
pub use statement::StatementKind;
#[cfg(feature = "tls")]
pub use tls::TlsConfig;
pub use value::{ColumnInfo, OracleType, Value};
pub use vector::Vector;

/// The examples in the guides are compiled with the tests.
#[cfg(doctest)]
mod guides {
    macro_rules! guides {
        ($($file:literal $name:ident)*) => { $(
            #[doc = include_str!(concat!("../", $file))]
            struct $name;
        )* };
    }
    guides! {
        "README.md" Readme
        "docs/getting-started.md" GettingStarted
        "docs/queries.md" Queries
        "docs/writing.md" Writing
        "docs/values.md" Values
        "docs/plsql.md" PlSql
        "docs/connections.md" Connections
        "docs/errors.md" Errors
        "docs/old-servers.md" OldServers
        "docs/objects.md" Objects
        "docs/arrow.md" Arrow
    }
}
