//! Rows, which stay as they arrived until somebody reads their values.

use std::sync::Arc;

use crate::connection::Cursor;
use crate::convert::{FromRow, FromValue};
use crate::date::{DateTime, Interval, YearMonth};
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;
use crate::object::{Image, Object};
use crate::request::read_float;
use crate::value::{ColumnInfo, OracleType, Value};
use crate::vector::Vector;

/// A value that belongs to somebody else, such as to a [`Row`]. Reading one copies nothing.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum ValueRef<'r> {
    Null,
    /// The text of any type that has some. JSON too.
    String(&'r str),
    Bytes(&'r [u8]),
    Number(Number),
    /// `BINARY_DOUBLE` or `BINARY_FLOAT`.
    Float(f64),
    Boolean(bool),
    /// A `DATE`, which has no fractions of a second.
    Date(DateTime),
    /// A `TIMESTAMP`, or one `WITH TIME ZONE` if it has a zone.
    Timestamp(DateTime),
    Interval(Interval),
    YearMonth(YearMonth),
    Lob(&'r Lob),
    Vector(&'r Vector),
    Object(&'r Object),
    Cursor(&'r Cursor),
}

impl<'r> ValueRef<'r> {
    pub fn is_null(self) -> bool {
        matches!(self, ValueRef::Null)
    }

    pub fn as_str(self) -> Option<&'r str> {
        if let ValueRef::String(text) = self { Some(text) } else { None }
    }

    /// A whole number that fits.
    pub fn as_i64(self) -> Option<i64> {
        if let ValueRef::Number(number) = self { number.to_i64() } else { None }
    }

    pub fn as_f64(self) -> Option<f64> {
        match self {
            ValueRef::Float(number) => Some(number),
            ValueRef::Number(number) => Some(number.to_f64()),
            _ => None,
        }
    }

    pub fn to_value(self) -> Value {
        match self {
            ValueRef::Null => Value::Null,
            ValueRef::String(text) => Value::String(text.to_owned()),
            ValueRef::Bytes(bytes) => Value::Bytes(bytes.to_vec()),
            ValueRef::Number(number) => Value::Number(number),
            ValueRef::Float(number) => Value::Float(number),
            ValueRef::Boolean(is) => Value::Boolean(is),
            ValueRef::Date(at) => Value::Date(at),
            ValueRef::Timestamp(at) => Value::Timestamp(at),
            ValueRef::Interval(interval) => Value::Interval(interval),
            ValueRef::YearMonth(interval) => Value::YearMonth(interval),
            ValueRef::Lob(lob) => Value::Lob(lob.clone()),
            ValueRef::Vector(vector) => Value::Vector(vector.clone()),
            ValueRef::Object(object) => Value::Object(object.clone()),
            ValueRef::Cursor(cursor) => Value::Cursor(cursor.clone()),
        }
    }

    /// Reads the bytes of a value of one of the types that are [plain](ColumnInfo::is_plain).
    pub(crate) fn decode(ty: OracleType, bytes: &'r [u8]) -> Result<Self> {
        use OracleType::{
            BinaryDouble, BinaryFloat, BinaryInteger, Boolean, Char, Clob, Date, IntervalDs,
            IntervalYm, Long, Rowid, Timestamp, TimestampLtz, TimestampTz, Varchar,
        };
        Ok(match ty {
            Varchar | Char | Long | Rowid | Clob => ValueRef::String(text(bytes)?),
            OracleType::Number | BinaryInteger => ValueRef::Number(Number::from_bytes(bytes)?),
            BinaryDouble | BinaryFloat => ValueRef::Float(read_float(bytes)?),
            Date => ValueRef::Date(DateTime::from_bytes(bytes, false)?),
            Timestamp => ValueRef::Timestamp(DateTime::from_bytes(bytes, false)?),
            TimestampTz | TimestampLtz => ValueRef::Timestamp(DateTime::from_bytes(bytes, true)?),
            Boolean => ValueRef::Boolean(bytes.last() == Some(&1)),
            IntervalYm => ValueRef::YearMonth(YearMonth::from_bytes(sized(bytes)?)),
            IntervalDs => ValueRef::Interval(Interval::from_bytes(sized(bytes)?)),
            _ => ValueRef::Bytes(bytes),
        })
    }
}

fn text(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| Error::Data("a text isn't UTF-8".to_owned()))
}

fn sized<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    bytes.try_into().map_err(|_| Error::Data(format!("{bytes:?} isn't an interval")))
}

impl<'r> From<&'r Value> for ValueRef<'r> {
    /// A place for something that a statement fills is NULL.
    fn from(value: &'r Value) -> Self {
        match value {
            Value::Null
            | Value::NullOf(_)
            | Value::NullObject(_)
            | Value::Out(..)
            | Value::OutObject(_) => ValueRef::Null,
            Value::String(text) => ValueRef::String(text),
            Value::Bytes(bytes) => ValueRef::Bytes(bytes),
            Value::Integer(number) => ValueRef::Number((*number).into()),
            Value::Number(number) => ValueRef::Number(*number),
            Value::Float(number) => ValueRef::Float(*number),
            Value::Boolean(is) => ValueRef::Boolean(*is),
            Value::Date(at) => ValueRef::Date(*at),
            Value::Timestamp(at) => ValueRef::Timestamp(*at),
            Value::Interval(interval) => ValueRef::Interval(*interval),
            Value::YearMonth(interval) => ValueRef::YearMonth(*interval),
            Value::Lob(lob) => ValueRef::Lob(lob),
            Value::Vector(vector) => ValueRef::Vector(vector),
            Value::Object(object) => ValueRef::Object(object),
            Value::Cursor(cursor) => ValueRef::Cursor(cursor),
            Value::InOut(value, _) => (&**value).into(),
        }
    }
}

/// Where a value is in a [`Page`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    start: u32,
    /// Its length in bytes, or one of the two that stand for something else.
    length: u32,
}

impl Cell {
    pub const NULL: Cell = Cell { start: 0, length: u32::MAX };
    /// One of `Page::others`, and `start` is its number.
    const OTHER: u32 = u32::MAX - 1;

    /// `None` if it is too far away.
    pub fn new(start: usize, length: usize) -> Option<Self> {
        let length = u32::try_from(length).ok().filter(|length| *length < Self::OTHER)?;
        Some(Cell { start: start.try_into().ok()?, length })
    }
}

/// The rows that arrived together. All of their values are in one piece of memory, which is that of
/// the answer itself.
#[derive(Debug, Default)]
pub(crate) struct Page {
    pub columns: Arc<[ColumnInfo]>,
    pub data: Vec<u8>,
    /// Of the first row, then of the second and so on.
    pub cells: Vec<Cell>,
    /// Those that couldn't be left as they were.
    pub others: Vec<Value>,
    /// How many minutes the zone of the database is ahead of UTC. A `TIMESTAMP WITH LOCAL TIME
    /// ZONE` is in that one.
    pub zone: i16,
    /// Which of the `others` will be an object, once its type is known.
    pub images: Vec<(usize, Image)>,
}

impl Page {
    #[cfg(test)]
    pub fn shown(&self) -> String {
        let rows = (0..self.rows()).map(|row| {
            let values = (0..self.columns.len()).map(|column| self.value(row, column));
            format!("{:?}", values.collect::<Vec<_>>())
        });
        rows.collect()
    }

    /// How many whole rows it has.
    pub fn rows(&self) -> usize {
        self.cells.len() / self.columns.len().max(1)
    }

    pub fn push_other(&mut self, value: Value) {
        self.cells.push(match (value, u32::try_from(self.others.len())) {
            (Value::Null, _) | (_, Err(_)) => Cell::NULL,
            (value, Ok(start)) => {
                self.others.push(value);
                Cell { start, length: Cell::OTHER }
            }
        });
    }

    pub fn push_image(&mut self, image: Image) {
        let start = self.others.len() as u32;
        self.images.push((self.others.len(), image));
        self.others.push(Value::Null);
        self.cells.push(Cell { start, length: Cell::OTHER });
    }

    fn value(&self, row: usize, column: usize) -> Result<ValueRef<'_>> {
        let Cell { start, length } = self.cells[row * self.columns.len() + column];
        let start = start as usize;
        match length {
            u32::MAX => Ok(ValueRef::Null),
            Cell::OTHER => Ok((&self.others[start]).into()),
            length => {
                let ty = self.columns[column].oracle_type;
                let value = ValueRef::decode(ty, &self.data[start..start + length as usize])?;
                match value {
                    ValueRef::Timestamp(mut at) if ty == OracleType::TimestampLtz => {
                        at.go_back(self.zone);
                        Ok(ValueRef::Timestamp(at))
                    }
                    value => Ok(value),
                }
            }
        }
    }
}

/// One row of a result.
///
/// Its values stay in the memory in which they arrived until they are read, together with those of
/// the rows that came with it. So to keep a few rows out of many, keep the values.
#[derive(Clone)]
pub struct Row {
    page: Arc<Page>,
    index: usize,
}

impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut map = f.debug_map();
        for (column, value) in self.columns().iter().zip(self.values()) {
            match value {
                Ok(value) => map.entry(&column.name, &value),
                Err(e) => map.entry(&column.name, &e),
            };
        }
        map.finish()
    }
}

impl Row {
    /// Every row of a page.
    pub(crate) fn all(page: Page) -> Vec<Row> {
        let page = Arc::new(page);
        (0..page.rows()).map(|index| Row { page: Arc::clone(&page), index }).collect()
    }

    /// Reads the value of a column, which is named or counted from 0.
    ///
    /// It is an error if there is no such column, if the value isn't of this type or doesn't fit,
    /// and if it is NULL, unless `T` is an `Option`. A `&str` or `&[u8]` is read without a copy.
    ///
    /// ```
    /// # fn read(row: oracle_thin::Row) -> oracle_thin::Result<()> {
    /// let id: i64 = row.get(0)?;
    /// let name = row.get::<Option<String>>("name")?;
    /// let site: &str = row.get("site")?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn get<'r, T: FromValue<'r>>(&'r self, column: impl ColumnIndex) -> Result<T> {
        let index = column.index(self.columns())?;
        let value = self.page.value(self.index, index);
        let value = value.map_err(|e| Error::Data(format!("`{}`: {e}", self.name(index))))?;
        let read = if value.is_null() { T::null() } else { T::from_value(value) };
        read.ok_or_else(|| self.not_a::<T>(index, value))
    }

    fn name(&self, index: usize) -> &str {
        &self.columns()[index].name
    }

    #[cold]
    fn not_a<T>(&self, index: usize, value: ValueRef<'_>) -> Error {
        let (name, what) = (self.name(index), std::any::type_name::<T>());
        let ty = self.columns()[index].oracle_type;
        Error::Data(if value.is_null() {
            format!("`{name}` is NULL, so it can only be read as an Option<{what}>")
        } else {
            format!("`{name}` is a {ty:?}, and this value can't be read as {what}")
        })
    }

    /// Reads the whole row, as a tuple or a type of your own that is [`FromRow`].
    pub fn read<T: FromRow>(&self) -> Result<T> {
        T::from_row(self)
    }

    pub fn columns(&self) -> &[ColumnInfo] {
        &self.page.columns
    }

    #[cfg(feature = "arrow")]
    pub(crate) fn value(&self, column: usize) -> Result<ValueRef<'_>> {
        self.page.value(self.index, column)
    }

    /// Every value, for programs that don't know what the columns are.
    pub fn values(&self) -> impl ExactSizeIterator<Item = Result<ValueRef<'_>>> {
        (0..self.columns().len()).map(|column| self.page.value(self.index, column))
    }
}

/// A way to say which column is meant: its place, starting at 0, or its name, where upper and
/// lower case are the same unless there are columns for both.
pub trait ColumnIndex {
    #[doc(hidden)]
    fn index(&self, columns: &[ColumnInfo]) -> Result<usize>;
}

impl ColumnIndex for usize {
    fn index(&self, columns: &[ColumnInfo]) -> Result<usize> {
        let count = columns.len();
        let missing = || Error::Data(format!("there is no column {self}, only {count}"));
        Some(*self).filter(|index| *index < count).ok_or_else(missing)
    }
}

impl ColumnIndex for &str {
    fn index(&self, columns: &[ColumnInfo]) -> Result<usize> {
        let exact = columns.iter().position(|c| c.name == *self);
        exact
            .or_else(|| columns.iter().position(|c| c.name.eq_ignore_ascii_case(self)))
            .ok_or_else(|| Error::Data(format!("there is no column `{self}`")))
    }
}
