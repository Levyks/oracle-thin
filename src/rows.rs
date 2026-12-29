use crate::connection::{Connection, QueryResult};
use crate::error::Result;
use crate::row::Row;
use crate::value::ColumnInfo;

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
            // Many read only the first rows. Whoever comes for more will probably read them all, so
            // the ones after these are asked for too.
            self.result = self.connection.fetch_and_ask(&self.result).await?;
            self.ready = std::mem::take(&mut self.result.rows).into_iter();
        }
    }

    /// For reading all of them, as many at once as arrive together.
    pub(crate) fn pages(self) -> Pages<'a> {
        Pages { rows: self, is_first: true }
    }
}

/// See [`Rows::pages`].
pub(crate) struct Pages<'a> {
    rows: Rows<'a>,
    is_first: bool,
}

impl Pages<'_> {
    /// The next rows, or none after the last ones.
    pub async fn next(&mut self) -> Result<Vec<Row>> {
        let Rows { connection, result, ready } = &mut self.rows;
        let mut asks = std::mem::take(&mut self.is_first);
        while ready.as_slice().is_empty() && result.has_more_rows {
            *result = connection.fetch_and_ask(result).await?;
            *ready = std::mem::take(&mut result.rows).into_iter();
            asks = false;
        }
        if asks && result.has_more_rows {
            connection.ask(result).await?;
        }
        Ok(std::mem::take(ready).collect())
    }
}
