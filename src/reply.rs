//! Making sense of what the server answers.

use std::ops::Range;
use std::sync::Arc;

use crate::buffer::{Input, Length, text};
use crate::capabilities::Capabilities;
use crate::error::{Error, OracleError, Result};
use crate::lob::{Lob, Operation};
use crate::object::{Image, ObjectType};
use crate::oson;
use crate::row::{Cell, Page, Row, ValueRef};
use crate::value::{ColumnInfo, ColumnObject, OracleType, Value};
use crate::vector::Vector;
use crate::wire::Response;

/// The parts that calls and answers have.
pub mod message {
    pub const PROTOCOL: u8 = 1;
    pub const DATA_TYPES: u8 = 2;
    pub const FUNCTION: u8 = 3;
    pub const ERROR: u8 = 4;
    pub const ROW_HEADER: u8 = 6;
    pub const ROW_DATA: u8 = 7;
    pub const PARAMETER: u8 = 8;
    pub const STATUS: u8 = 9;
    pub const IO_VECTOR: u8 = 11;
    pub const LOB_DATA: u8 = 14;
    pub const WARNING: u8 = 15;
    pub const DESCRIBE_INFO: u8 = 16;
    pub const PIGGYBACK: u8 = 17;
    pub const FLUSH_OUT_BINDS: u8 = 19;
    pub const BIT_VECTOR: u8 = 21;
    pub const SERVER_PIGGYBACK: u8 = 23;
    pub const NO_ANSWER: u8 = 26;
    pub const TOKEN: u8 = 33;
    pub const FAST_LOG_IN: u8 = 34;
}

/// The code at the end of a query. For everything else it is an error, such as of a trigger that
/// looked for a row.
pub const NO_MORE_ROWS: u32 = 1403;

/// What a call asked for, which decides how some parts look.
#[derive(Debug)]
pub enum Asked {
    /// Only whether it worked.
    Nothing,
    /// The names and values for logging in.
    LogIn,
    /// Rows, but not more than this.
    Rows {
        most: u32,
    },
    /// The rows that a statement changed, of which it puts something into each place.
    Returned(Vec<ColumnInfo>),
    /// What a block puts into its places. `ways` has the number of each parameter, in the order
    /// that the block has them, and which way it goes.
    Filled {
        places: Vec<ColumnInfo>,
        ways: Vec<(usize, Way)>,
    },
    Lob {
        operation: Operation,
        locator: usize,
    },
}

/// Which way a parameter of a block goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    In,
    Out,
    InOut,
}

impl Way {
    pub fn of(value: &Value) -> Self {
        match value {
            // Opening a cursor reads the variable too, to see whether it has one already. And setting
            // an attribute reads the object.
            Value::Out(OracleType::Cursor, _) | Value::OutObject(_) => Way::InOut,
            Value::Out(..) => Way::Out,
            Value::InOut(..) => Way::InOut,
            _ => Way::In,
        }
    }
}

/// How a call ended.
#[derive(Debug, Default)]
pub struct End {
    pub error: Option<OracleError>,
    /// The number the server gave to the statement.
    pub cursor: u16,
    /// How many rows were changed.
    pub rows: u64,
    pub in_transaction: bool,
    /// The statement made a procedure or the like that doesn't compile.
    pub compilation_errors: bool,
}

/// An answer, as far as it arrived.
#[derive(Debug)]
pub struct Reply {
    caps: Capabilities,
    asked: Asked,
    /// The place in a pipeline of the call that this answers.
    pub token: u32,
    /// Known from the last time the statement ran, or from this answer.
    pub columns: Arc<[ColumnInfo]>,
    /// The server was told to send some columns in another way than it describes them. This is
    /// how it described them then.
    pub described: Option<Arc<[ColumnInfo]>>,
    /// The statement ran before, so the server only describes columns that aren't the same.
    pub runs_again: bool,
    pub page: Page,
    /// How many whole rows arrived.
    pub rows: usize,
    /// The row before the first one, when these aren't the first of a query.
    pub before: Option<Row>,
    /// For each place, what was put there.
    pub outputs: Vec<Vec<Value>>,
    /// Which of them will be an object, once its type is known: the place, and which value of it.
    pub images: Vec<(usize, usize, Image)>,
    pub pairs: Vec<(String, String, u32)>,
    pub warning: Option<String>,
    pub lob_data: Vec<u8>,
    pub locator: Vec<u8>,
    /// What was asked about a LOB: how much, and whether it is so.
    pub amount: u64,
    pub is: bool,
    pub end: End,
    /// How many bytes it had.
    pub size: usize,
    /// The server waits for a sign before it goes on.
    pub flushes: bool,
    /// The columns whose value isn't the same as in the row before, a bit for each.
    changed: Option<Vec<u8>>,
    row: Option<PartialRow>,
    /// Where a long value is, as far as it arrived.
    long: Option<Range<usize>>,
    /// The LOB that is arriving.
    lob: Option<PartialLob>,
    /// The type of the object that is arriving.
    object: Option<Vec<u8>>,
    /// More of [`lob_data`](Self::lob_data) follows.
    reads_lob: bool,
    /// The server gave up after some rows.
    cut: bool,
}

/// A value that was read.
#[derive(Debug)]
enum Found {
    Null,
    /// It can stay where it is, for whoever knows its type.
    Here(Range<usize>),
    Other(Value),
    Object(Image),
}

#[derive(Clone, Debug)]
struct PartialLob {
    size: Option<u64>,
    /// Where its contents are, when all of them are here.
    data: Option<Range<usize>>,
}

/// A row, as far as it arrived.
#[derive(Debug, Default)]
struct PartialRow {
    /// How many places are done.
    places: usize,
    /// The next value was read, but not what follows it.
    value: Option<Found>,
    /// How many values a place still gets.
    left: Option<usize>,
}

impl Response for Reply {
    fn read(&mut self, input: &mut Input) -> Result<()> {
        input.small_chunks = !self.caps.large_chunks;
        loop {
            if self.row.is_some() {
                self.row(input)?;
                continue;
            }
            if self.reads_lob {
                self.lob_data(input)?;
                continue;
            }
            let kind = input.u8()?;
            let ends = self.part(kind, input)?;
            input.mark();
            if ends {
                return Ok(());
            }
        }
    }

    fn restart(&mut self) {
        (self.row, self.long, self.lob, self.changed) = (None, None, None, None);
        self.object = None;
        self.reads_lob = false;
        self.cut |= self.rows > 0;
        // What they were in is gone.
        (self.page, self.rows) = (Page::default(), 0);
    }

    fn keeps(&self) -> bool {
        matches!(self.asked, Asked::Rows { .. } | Asked::Returned(_) | Asked::Filled { .. })
    }

    fn finish(&mut self, input: Input) -> Result<()> {
        let went_well = self.end.error.as_ref().is_none_or(|e| e.code == NO_MORE_ROWS);
        if self.cut && went_well {
            return Err(Error::Protocol("the end of rows that were taken back".to_owned()));
        }
        self.page.columns = Arc::clone(&self.columns);
        if self.rows > 0 {
            self.page.data = input.into_data();
        }
        Ok(())
    }
}

impl Reply {
    pub fn new(caps: Capabilities, asked: Asked, columns: Arc<[ColumnInfo]>) -> Self {
        let places = match &asked {
            Asked::Returned(places) | Asked::Filled { places, .. } => places.len(),
            _ => 0,
        };
        Reply {
            caps,
            asked,
            token: 0,
            columns,
            described: None,
            runs_again: false,
            page: Page::default(),
            rows: 0,
            before: None,
            outputs: vec![Vec::new(); places],
            images: Vec::new(),
            pairs: Vec::new(),
            warning: None,
            lob_data: Vec::new(),
            locator: Vec::new(),
            amount: 0,
            is: false,
            end: End::default(),
            size: 0,
            flushes: false,
            changed: None,
            row: None,
            long: None,
            lob: None,
            object: None,
            reads_lob: false,
            cut: false,
        }
    }

    /// The type of an object that a statement puts into a place.
    pub fn place_type(&self, place: usize) -> Option<ObjectType> {
        let (Asked::Returned(places) | Asked::Filled { places, .. }) = &self.asked else {
            return None;
        };
        match places.get(place)?.object.as_ref()? {
            ColumnObject::Known(ty) => Some(ty.clone()),
            ColumnObject::Named(..) => None,
        }
    }

    /// Whether the call didn't work, for which the end of a query doesn't count.
    pub fn failed(&self) -> bool {
        let is_end = |code| code == NO_MORE_ROWS && matches!(self.asked, Asked::Rows { .. });
        self.end.error.as_ref().is_some_and(|e| !is_end(e.code))
    }

    /// Reads one part. Returns whether it is the last.
    fn part(&mut self, kind: u8, input: &mut Input) -> Result<bool> {
        match kind {
            message::ERROR => {
                self.end = self.error(input)?;
                return Ok(true);
            }
            message::STATUS => {
                self.end.in_transaction = in_transaction(input.number()?);
                input.skip_numbers(1)?;
                return Ok(true);
            }
            message::FLUSH_OUT_BINDS => {
                self.flushes = true;
                return Ok(true);
            }
            message::TOKEN => {
                let token = input.number()?;
                if token != u64::from(self.token) {
                    let message = format!("the answer to call {token} instead of {}", self.token);
                    return Err(Error::Protocol(message));
                }
            }
            message::PARAMETER => self.parameters(input)?,
            message::DESCRIBE_INFO => {
                input.bytes()?;
                let columns = describe(input, &self.caps)?;
                match &self.described {
                    Some(before) if **before == columns => {}
                    // The rows that follow are for the columns from before, and some of their
                    // values are missing.
                    Some(_) => return Err(Error::Outdated),
                    // Nobody told the server how to send these.
                    None if self.runs_again && columns.iter().any(|c| c.oracle_type.is_lob()) => {
                        return Err(Error::Outdated);
                    }
                    None => self.columns = columns.into(),
                }
            }
            message::ROW_HEADER => {
                input.skip(1)?;
                input.skip_numbers(4)?;
                self.changed = input.sized_bytes()?;
                input.sized_bytes()?;
            }
            message::BIT_VECTOR => {
                input.skip_numbers(1)?;
                self.changed = Some(input.take(self.columns.len().div_ceil(8))?.to_vec());
            }
            message::ROW_DATA => self.row = Some(PartialRow::default()),
            message::LOB_DATA => match input.length()? {
                None => {}
                Some(Length::Bytes(length)) => self.lob_data = input.take(length)?.to_vec(),
                Some(Length::Chunked) => self.reads_lob = true,
            },
            message::IO_VECTOR => self.io_vector(input)?,
            message::WARNING => {
                let code = input.number()?;
                let length = input.size()?;
                input.skip_numbers(1)?;
                if code > 0 && length > 0 {
                    let message = input.bytes()?.unwrap_or_default();
                    self.warning = Some(String::from_utf8_lossy(&message).trim_end().to_owned());
                }
            }
            message::SERVER_PIGGYBACK => server_piggyback(input)?,
            other => return Err(Error::Protocol(format!("a part of type {other}"))),
        }
        Ok(false)
    }

    fn parameters(&mut self, input: &mut Input) -> Result<()> {
        match &self.asked {
            Asked::LogIn => {
                let count = input.size()?;
                let mut pairs = Vec::new();
                for _ in 0..count {
                    let (name, value) = (input.sized_text()?, input.sized_text()?);
                    pairs.push((name, value, input.number()? as u32));
                }
                self.pairs = pairs;
            }
            Asked::Lob { operation, locator } => {
                let answer = operation.read(input, *locator)?;
                (self.locator, self.amount, self.is) = answer;
            }
            _ => {
                let count = input.size()?;
                input.skip_numbers(count)?;
                let length = input.size()?;
                input.skip(length)?;
                // What changed in the session, such as its schema.
                for _ in 0..input.size()? {
                    input.sized_bytes()?;
                    input.sized_bytes()?;
                    input.skip_numbers(1)?;
                }
                let length = input.size()?;
                input.skip(length)?;
            }
        }
        Ok(())
    }

    fn io_vector(&mut self, input: &mut Input) -> Result<()> {
        input.skip(1)?;
        let count = input.size()?;
        let count = input.size()?.saturating_mul(256).saturating_add(count);
        input.skip_numbers(2)?;
        for _ in 0..2 {
            let length = input.size()?;
            input.skip(length)?;
        }
        let directions = input.take(count)?;
        let Asked::Filled { ways, .. } = &self.asked else { return Ok(()) };
        if directions.len() != ways.len() {
            return Err(Error::Protocol(format!("{count} parameters of {}", ways.len())));
        }
        const INPUT: u8 = 32;
        const OUTPUT: u8 = 16;
        for (direction, (number, way)) in directions.iter().zip(ways) {
            let problem = match (*direction, way) {
                // What was sent for one that is only filled doesn't matter.
                (INPUT, Way::In) | (OUTPUT, Way::Out | Way::InOut) => continue,
                (INPUT, Way::Out) => "is read by the block, but a `Value::Out` has no value",
                (INPUT, Way::InOut) => "is only read by the block, so it can't be `Value::InOut`",
                (OUTPUT, Way::In) => "is filled by the block, which needs a `Value::Out`",
                (_, Way::InOut) => continue,
                _ => "is read and filled by the block, which needs a `Value::InOut`",
            };
            return Err(Error::Data(format!("parameter {number} {problem}")));
        }
        Ok(())
    }

    /// Goes on with the contents of a LOB. Each piece is used when it arrives, as starting over for
    /// each packet would take forever.
    fn lob_data(&mut self, input: &mut Input) -> Result<()> {
        while self.reads_lob {
            let length = input.chunk()?;
            self.lob_data.extend_from_slice(input.take(length)?);
            self.reads_lob = length > 0;
            input.mark();
        }
        Ok(())
    }

    /// The same for a long value of a row.
    fn gather(&mut self, input: &mut Input) -> Result<Range<usize>> {
        let mut value = self.long.take().unwrap_or(0..0);
        let result = input.gather(&mut value);
        if result.is_err() {
            self.long = Some(value.clone());
        }
        result.map(|()| value)
    }

    /// Reads or goes on with bytes that may be many. `None` is NULL.
    fn bytes(&mut self, input: &mut Input) -> Result<Option<Range<usize>>> {
        if self.long.is_none() {
            match input.length()? {
                None => return Ok(None),
                Some(Length::Bytes(length)) => {
                    input.skip(length)?;
                    return Ok(Some(input.at() - length..input.at()));
                }
                Some(Length::Chunked) => {
                    self.long = Some(0..0);
                    input.mark();
                }
            }
        }
        self.gather(input).map(Some)
    }

    /// Goes on with the row that is arriving.
    fn row(&mut self, input: &mut Input) -> Result<()> {
        let mut row = self.row.take().unwrap_or_default();
        let result = match self.asked {
            Asked::Returned(_) | Asked::Filled { .. } => self.output_values(&mut row, input),
            _ => self.column_values(&mut row, input),
        };
        if result.is_err() {
            self.row = Some(row);
        }
        result
    }

    fn column_values(&mut self, row: &mut PartialRow, input: &mut Input) -> Result<()> {
        let most = if let Asked::Rows { most } = self.asked { most } else { 0 };
        if self.rows >= most as usize {
            return Err(Error::Protocol(format!("more than {most} rows")));
        }
        let cell = |part: Range<usize>| {
            let cell = Cell::new(part.start, part.len());
            cell.ok_or_else(|| Error::Data("these rows have more than 4 GB together".to_owned()))
        };
        let columns = Arc::clone(&self.columns);
        let first = self.rows * columns.len();
        while let Some(column) = columns.get(self.page.cells.len() - first) {
            let index = self.page.cells.len() - first;
            let bit =
                |bits: &Vec<u8>| bits.get(index / 8).is_none_or(|b| b >> (index % 8) & 1 == 1);
            if self.changed.as_ref().is_none_or(bit) {
                // This is what nearly all values are like.
                if row.value.is_none()
                    && self.long.is_none()
                    && column.is_plain()
                    && !self.is_wide(column)
                    && let Some(value) = input.short()
                {
                    self.page.cells.push(value.map_or(Ok(Cell::NULL), cell)?);
                    input.mark();
                    continue;
                }
                if row.value.is_none() {
                    row.value = Some(self.value(column, input)?);
                    input.mark();
                }
                if column.is_long() {
                    // Its indicator and a code.
                    input.skip_numbers(2)?;
                }
                match row.value.take() {
                    Some(Found::Here(part)) => self.page.cells.push(cell(part)?),
                    Some(Found::Other(value)) => self.page.push_other(value),
                    Some(Found::Object(image)) => self.page.push_image(image),
                    Some(Found::Null) | None => self.page.cells.push(Cell::NULL),
                }
            } else if let Some(before) = self.page.cells.len().checked_sub(columns.len()) {
                self.page.cells.push(self.page.cells[before]);
            } else {
                // It is in another piece of memory.
                let before = self.before.as_ref().and_then(|row| row.values().nth(index));
                let before = before.ok_or_else(|| {
                    Error::Protocol("a value like one in the row before the first".to_owned())
                })?;
                self.page.push_other(before?.to_value());
            }
            input.mark();
        }
        self.changed = None;
        self.rows += 1;
        Ok(())
    }

    fn output_values(&mut self, row: &mut PartialRow, input: &mut Input) -> Result<()> {
        let (places, returning) = match &self.asked {
            Asked::Returned(places) => (places.clone(), true),
            Asked::Filled { places, .. } => (places.clone(), false),
            _ => return Ok(()),
        };
        while let Some(place) = places.get(row.places) {
            let mut left = match row.left {
                Some(left) => left,
                None if returning => input.size()?,
                None => 1,
            };
            row.left = Some(left);
            input.mark();
            while left > 0 {
                if row.value.is_none() {
                    row.value = Some(self.value(place, input)?);
                    input.mark();
                }
                let size = input.signed()?;
                input.mark();
                let value = row.value.take().unwrap_or(Found::Null);
                if size > 0 {
                    let most = place.size;
                    let message = format!("a value of {size} bytes doesn't fit in {most} bytes");
                    return Err(Error::Data(message));
                }
                let count = self.outputs[row.places].len();
                self.outputs[row.places].push(match value {
                    // This is how a Boolean says that it is NULL.
                    _ if size < 0 => Value::Null,
                    Found::Null => Value::Null,
                    Found::Other(value) => value,
                    Found::Object(image) => {
                        self.images.push((row.places, count, image));
                        Value::Null
                    }
                    Found::Here(part) => {
                        ValueRef::decode(place.oracle_type, input.part(part))?.to_value()
                    }
                });
                left -= 1;
                row.left = Some(left);
            }
            row.left = None;
            row.places += 1;
        }
        Ok(())
    }

    /// Whether its text is in UTF-16.
    fn is_wide(&self, column: &ColumnInfo) -> bool {
        column.wide && self.caps.national_utf16
    }

    /// Reads one value of a column, or of a place that was filled.
    fn value(&mut self, column: &ColumnInfo, input: &mut Input) -> Result<Found> {
        use OracleType::{Cursor, Object, Rowid, Urowid};

        let ty = column.oracle_type;
        if ty.is_lob() && !column.whole {
            return self.lob_value(column, input);
        }
        if ty == Object {
            return self.object_value(input);
        }
        if ty == Urowid {
            return urowid(input);
        }
        if column.size == 0 && !column.is_long() {
            return Ok(Found::Null);
        }
        if ty == Cursor {
            // Its length, which says nothing.
            input.skip(1)?;
            let columns = describe(input, &self.caps)?;
            return Ok(match input.number()? as u16 {
                0 => Found::Null,
                number => {
                    let cursor = crate::connection::Cursor::new(number, columns.into());
                    Found::Other(Value::Cursor(cursor))
                }
            });
        }
        if ty == Rowid {
            return rowid(input);
        }
        match self.bytes(input)? {
            None => Ok(Found::Null),
            Some(part) if part.start == part.end => Ok(Found::Null),
            Some(part) if self.is_wide(column) => narrow(input, part),
            Some(part) => Ok(Found::Here(part)),
        }
    }

    /// Reads or goes on with an object, which only makes sense together with its type.
    fn object_value(&mut self, input: &mut Input) -> Result<Found> {
        let id = match self.object.take() {
            Some(id) => id,
            None => {
                let id = input.sized_bytes()?.unwrap_or_default();
                // The one of this object, and a moment.
                input.sized_bytes()?;
                input.sized_bytes()?;
                input.skip_numbers(1)?;
                let size = input.size()?;
                input.skip_numbers(1)?;
                if size == 0 {
                    return Ok(Found::Null);
                }
                input.mark();
                id
            }
        };
        match self.bytes(input) {
            Ok(None) => Ok(Found::Null),
            Ok(Some(part)) => Ok(Found::Object(Image { id, bytes: input.part(part).to_vec() })),
            Err(e) => {
                self.object = Some(id);
                Err(e)
            }
        }
    }

    /// Reads or goes on with a LOB: a locator, which stands for all of it. Before that comes what is
    /// in it, for a JSON or a vector.
    fn lob_value(&mut self, column: &ColumnInfo, input: &mut Input) -> Result<Found> {
        let ty = column.oracle_type;
        let mut lob = match self.lob.take() {
            Some(lob) => lob,
            None => {
                if input.size()? == 0 {
                    return Ok(Found::Null);
                }
                let mut size = None;
                if ty != OracleType::Bfile {
                    size = Some(input.number()?);
                    input.skip_numbers(1)?;
                }
                input.mark();
                PartialLob { size, data: None }
            }
        };
        let result = self.rest_of_lob(ty, &mut lob, input);
        if result.is_err() {
            self.lob = Some(lob);
        }
        result
    }

    fn rest_of_lob(
        &mut self,
        ty: OracleType,
        lob: &mut PartialLob,
        input: &mut Input,
    ) -> Result<Found> {
        if matches!(ty, OracleType::Json | OracleType::Vector) && lob.data.is_none() {
            lob.data = Some(self.bytes(input)?.unwrap_or(0..0));
            input.mark();
        }
        let locator = input.bytes()?.unwrap_or_default();
        Ok(Found::Other(match lob.data.take() {
            Some(data) if ty == OracleType::Vector => {
                Value::Vector(Vector::from_bytes(input.part(data))?)
            }
            Some(data) => Value::String(oson::to_text(input.part(data))?),
            None => Value::Lob(Lob { locator: locator.into(), ty, size: lob.size }),
        }))
    }

    fn error(&self, input: &mut Input) -> Result<End> {
        let status = input.number()?;
        input.skip_numbers(1)?;
        // The rows and the code are here in a short form, which is all that old servers send.
        let (short_rows, short_code) = (input.number()?, input.number()?);
        // Two of a batch.
        input.skip_numbers(2)?;
        let cursor = input.number()? as u16;
        let position = input.signed()?;
        // The type of the statement, and flags.
        input.skip(5)?;
        let compilation_errors = input.u8()? & 0x20 != 0;
        // The last row that was changed.
        input.skip_numbers(2)?;
        input.skip(1)?;
        input.skip_numbers(2)?;
        // An error of the system, the numbers of the statement and the call, and padding.
        input.skip_numbers(1)?;
        input.skip(2)?;
        input.skip_numbers(1)?;
        let worked = input.size()?;
        input.sized_bytes()?;
        // Errors of a batch that goes on after them, which is never asked for.
        for _ in 0..3 {
            if input.size()? > 0 {
                return Err(Error::Protocol("a list of errors".to_owned()));
            }
        }
        let (code, rows) = if self.caps.since_12_1() {
            (input.number()? as u32, input.number()?)
        } else {
            (short_code as u32, short_rows)
        };
        if self.caps.longer_ends() {
            input.skip_numbers(2)?;
        }
        let message = if code == 0 { None } else { input.bytes()? };
        let error = (code != 0).then(|| OracleError {
            code,
            message: message
                .map(|bytes| String::from_utf8_lossy(&bytes).trim_end().to_owned())
                .unwrap_or_else(|| format!("ORA-{code:05}")),
            position: usize::try_from(position).ok(),
            worked,
            rows_affected: rows,
        });
        Ok(End { error, cursor, rows, in_transaction: in_transaction(status), compilation_errors })
    }
}

fn in_transaction(status: u64) -> bool {
    status & 2 != 0
}

/// Things the server tells without being asked.
fn server_piggyback(input: &mut Input) -> Result<()> {
    let pairs = |count: usize, input: &mut Input| {
        (0..count).try_for_each(|_| {
            input.sized_bytes()?;
            input.sized_bytes()?;
            input.skip_numbers(1)
        })
    };
    match input.u8()? {
        // A query cache isn't valid any more, and an event for tracing.
        1 | 3 => {}
        // The process of a shared server.
        2 => {
            input.sized_bytes()?;
        }
        // The session changed.
        4 => {
            input.skip_numbers(1)?;
            input.skip(1)?;
            let count = input.size()?;
            if count > 0 {
                input.skip(1)?;
                pairs(count, input)?;
            }
            input.skip_numbers(3)?;
        }
        5 => {
            input.skip_numbers(1)?;
            input.skip(1)?;
            let count = input.size()?;
            input.skip(1)?;
            pairs(count, input)?;
            input.skip_numbers(1)?;
        }
        // The name of a transaction, for asking later whether it was saved.
        7 => {
            input.sized_bytes()?;
        }
        8 => {
            input.skip_numbers(1)?;
            input.skip(1)?;
            input.skip_numbers(2)?;
            input.skip(1)?;
            input.sized_bytes()?;
        }
        9 => {
            input.skip_numbers(1)?;
            input.skip(1)?;
        }
        other => return Err(Error::Protocol(format!("a piggyback of type {other}"))),
    }
    Ok(())
}

fn describe(input: &mut Input, caps: &Capabilities) -> Result<Vec<ColumnInfo>> {
    input.skip_numbers(1)?;
    let count = input.size()?;
    if count > 0 {
        input.skip(1)?;
    }
    let mut columns = Vec::new();
    for _ in 0..count {
        columns.push(column(input, caps)?);
    }
    // The date, flags and a key for a cache.
    input.sized_bytes()?;
    input.skip_numbers(4)?;
    input.sized_bytes()?;
    Ok(columns)
}

fn column(input: &mut Input, caps: &Capabilities) -> Result<ColumnInfo> {
    let number = input.u8()?;
    input.skip(1)?;
    let (precision, scale) = (input.u8()? as i8, input.u8()? as i8);
    let size = input.number()? as u32;
    input.skip_numbers(2)?;
    input.sized_bytes()?;
    input.skip_numbers(2)?;
    let national = input.u8()? == 2;
    input.skip_numbers(1)?;
    if caps.since_12_2() {
        input.skip_numbers(1)?;
    }
    let nullable = input.u8()? != 0;
    input.skip(1)?;
    let name = input.sized_text()?;
    // The schema and name of an object type.
    let schema = input.sized_text()?;
    let type_name = input.sized_text()?;
    input.skip_numbers(2)?;
    let mut domain = None;
    if caps.domains() {
        let (schema, name) = (input.sized_text()?, input.sized_text()?);
        domain = (!name.is_empty()).then(|| format!("{schema}.{name}"));
    }
    let mut annotations = Vec::new();
    if caps.annotations() && input.number()? > 0 {
        input.skip(1)?;
        let count = input.size()?;
        input.skip(1)?;
        for _ in 0..count {
            annotations.push((input.sized_text()?, input.sized_text()?));
            input.skip_numbers(1)?;
        }
        input.skip_numbers(1)?;
    }
    if caps.vectors() {
        input.skip_numbers(1)?;
        input.skip(2)?;
    }
    // One for each row would soon be more than a server allows.
    let known = OracleType::from_number(number).filter(|ty| *ty != OracleType::Cursor);
    let oracle_type = known.ok_or_else(|| {
        let ty = match number {
            102 => "CURSOR".to_owned(),
            other => format!("number {other}"),
        };
        let message = format!(
            "column {name}: the type {ty} can't be read; convert it in SQL, for example to text"
        );
        Error::Data(message)
    })?;
    let object = match oracle_type {
        OracleType::Object => Some(ColumnObject::Named(schema, type_name)),
        _ => None,
    };
    Ok(ColumnInfo {
        name,
        oracle_type,
        precision,
        scale,
        nullable,
        domain,
        annotations,
        size,
        national,
        wide: national,
        whole: false,
        object,
    })
}

/// Turns a text in UTF-16 that arrived into UTF-8. Most are plain, and those fit where they are.
fn narrow(input: &mut Input, part: Range<usize>) -> Result<Found> {
    let bytes = input.part_mut(part.clone());
    let (units, rest) = bytes.as_chunks::<2>();
    // Without stopping early, the compiler can look at many at once.
    let plain = units.iter().fold(true, |plain, [a, b]| plain & (*a == 0) & (*b < 128));
    if !plain || !rest.is_empty() {
        return utf16(bytes).map(|text| Found::Other(Value::String(text)));
    }
    let length = bytes.len() / 2;
    for i in 0..length {
        bytes[i] = bytes[2 * i + 1];
    }
    Ok(Found::Here(part.start..part.start + length))
}

pub fn utf16(bytes: &[u8]) -> Result<String> {
    let bad = || Error::Data("a text isn't UTF-16".to_owned());
    let (units, rest) = bytes.as_chunks();
    if !rest.is_empty() {
        return Err(bad());
    }
    // Most long texts are plain, and this is much quicker for them.
    if units.iter().fold(true, |plain, [high, low]| plain & (*high == 0 && *low < 128)) {
        return text(units.iter().map(|[_, low]| *low).collect());
    }
    // The letters of most languages have two bytes in UTF-8.
    let mut text = String::with_capacity(bytes.len());
    for letter in char::decode_utf16(units.iter().map(|unit| u16::from_be_bytes(*unit))) {
        text.push(letter.map_err(|_| bad())?);
    }
    Ok(text)
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A row's address, in the 18 letters that Oracle writes it with.
fn rowid(input: &mut Input) -> Result<Found> {
    if input.length()?.is_none() {
        return Ok(Found::Null);
    }
    let object = input.number()?;
    let file = input.number()?;
    input.skip(1)?;
    let block = input.number()?;
    let slot = input.number()?;
    Ok(Found::Other(Value::String(physical(object, file, block, slot))))
}

fn physical(object: u64, file: u64, block: u64, slot: u64) -> String {
    let mut text = String::with_capacity(18);
    for (number, length) in [(object, 6), (file, 3), (block, 6), (slot, 3)] {
        for i in (0..length).rev() {
            text.push(LETTERS[(number >> (6 * i) & 63) as usize].into());
        }
    }
    text
}

/// The same for a row that is found by its key, whose address has any length.
fn urowid(input: &mut Input) -> Result<Found> {
    const PHYSICAL: u8 = 1;
    // Its length comes twice.
    if input.bytes()?.is_none() {
        return Ok(Found::Null);
    }
    let bytes = input.bytes()?.unwrap_or_default();
    let (first, rest) = bytes.split_first().ok_or(Error::Incomplete)?;
    if let ([a, b, c, d, e, f, g, h, i, j, k, l], &PHYSICAL) = (rest, first) {
        let number = |bytes: &[u8]| bytes.iter().fold(0, |sum, b| sum << 8 | u64::from(*b));
        let [object, file] = [number(&[*a, *b, *c, *d]), number(&[*e, *f])];
        let [block, slot] = [number(&[*g, *h, *i, *j]), number(&[*k, *l])];
        return Ok(Found::Other(Value::String(physical(object, file, block, slot))));
    }
    let mut text = String::with_capacity(1 + rest.len().div_ceil(3) * 4);
    text.push('*');
    for part in rest.chunks(3) {
        let bits = part.iter().fold(0, |sum, b| sum << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for i in 0..=part.len() {
            text.push(LETTERS[(bits >> (18 - 6 * i) & 63) as usize].into());
        }
    }
    Ok(Found::Other(Value::String(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_in_utf16() {
        let long = "x".repeat(5000);
        for expected in
            ["", "plain", "é", "aé€😀z", "\u{7f}\u{80}", "\u{0}a", &long, &(long.clone() + "€")]
        {
            let bytes: Vec<_> = expected.encode_utf16().flat_map(u16::to_be_bytes).collect();
            assert_eq!(utf16(&bytes).unwrap(), expected);
        }
        // Half a letter, and half a pair of units.
        assert!(utf16(&[0, 97, 0]).is_err());
        assert!(utf16(&[0xd8, 0]).is_err());
    }
}
