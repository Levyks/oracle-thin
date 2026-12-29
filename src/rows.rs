use crate::connection::{Connection, QueryResult};
use crate::error::Result;
use crate::value::{ColumnInfo, Row};

/// How many rows to ask for at once, after the first ones.
const AT_ONCE: u32 = 1000;

/// The rows of a query, one after the other. See [`Connection::rows`].
#[derive(Debug)]
pub struct Rows<'a> {
    connection: &'a Connection,
    /// The rows in here were taken out.
    result: QueryResult,
    ready: std::vec::IntoIter<Row>,
}

impl<'a> Rows<'a> {
    pub(crate) fn new(connection: &'a Connection, mut result: QueryResult) -> Self {
        let ready = std::mem::take(&mut result.rows).into_iter();
        Rows { connection, result, ready }
    }

    pub fn columns(&self) -> &[ColumnInfo] {
        &self.result.columns
    }

    /// The next row, or `None` after the last one. Most of the time it is here already.
    pub async fn next(&mut self) -> Result<Option<Row>> {
        loop {
            if let Some(row) = self.ready.next() {
                return Ok(Some(row));
            }
            if !self.result.has_more_rows {
                return Ok(None);
            }
            self.result = self.connection.fetch_more(&self.result, AT_ONCE).await?;
            self.ready = std::mem::take(&mut self.result.rows).into_iter();
        }
    }
}
