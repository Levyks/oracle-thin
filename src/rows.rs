use crate::connection::{Connection, QueryResult};
use crate::error::Result;
use crate::value::{ColumnInfo, Row};

/// The rows of a query, one after the other. See [`Connection::rows`].
#[derive(Debug)]
pub struct Rows<'a> {
    connection: &'a Connection,
    /// The rows in here were taken out.
    result: QueryResult,
    ready: std::vec::IntoIter<Row>,
    /// How many rows to ask for the next time.
    ask: u32,
}

/// How many rows to ask for after so many, that had this size. More each time, so that a long
/// result needs few trips, and somebody who stops early didn't ask for much in vain.
fn next_ask(rows: usize, size: usize) -> u32 {
    /// How much may arrive at once. This is more than what a network has on its way.
    const MOST: usize = 0x10_0000;
    const MOST_ROWS: usize = 20_000;
    let fit = MOST / (size / rows.max(1)).max(1);
    (rows * 8).min(fit).clamp(100, MOST_ROWS) as u32
}

impl<'a> Rows<'a> {
    pub(crate) fn new(connection: &'a Connection, mut result: QueryResult) -> Self {
        let ready = std::mem::take(&mut result.rows).into_iter();
        let ask = next_ask(ready.len(), result.size);
        Rows { connection, result, ready, ask }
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
            self.result = self.connection.fetch_more(&self.result, self.ask).await?;
            self.ready = std::mem::take(&mut self.result.rows).into_iter();
            self.ask = next_ask(self.ready.len(), self.result.size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_more_each_time() {
        assert_eq!(next_ask(128, 128 * 50), 1024);
        assert_eq!(next_ask(1024, 1024 * 50), 8192);
        assert_eq!(next_ask(8192, 8192 * 50), 20_000);
        assert_eq!(next_ask(1024, 1024 * 1000), 1048);
        assert_eq!(next_ask(100, 100 << 20), 100);
        assert_eq!(next_ask(0, 0), 100);
    }
}
