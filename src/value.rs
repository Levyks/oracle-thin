use std::borrow::Cow;
use std::sync::Arc;

use crate::connection::Cursor;
use crate::convert::{FromRow, FromValue};
use crate::date::{DateTime, Interval};
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;

/// A type of the database, by the number it has in the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum OracleType {
    Varchar = 1,
    Number = 2,
    BinaryInteger = 3,
    Long = 8,
    Rowid = 11,
    Date = 12,
    Raw = 23,
    LongRaw = 24,
    Char = 96,
    BinaryFloat = 100,
    BinaryDouble = 101,
    /// A `REF CURSOR`: the rows of a query that a block opened.
    Cursor = 102,
    Clob = 112,
    Blob = 113,
    Json = 119,
    Timestamp = 180,
    TimestampTz = 181,
    IntervalYm = 182,
    IntervalDs = 183,
    TimestampLtz = 231,
    /// Since Oracle 23.
    Boolean = 252,
}

impl OracleType {
    pub(crate) fn from_number(number: u8) -> Option<Self> {
        use OracleType::*;
        let all = [
            Varchar,
            Number,
            BinaryInteger,
            Long,
            Rowid,
            Date,
            Raw,
            LongRaw,
            Char,
            BinaryFloat,
            BinaryDouble,
            Cursor,
            Clob,
            Blob,
            Json,
            Timestamp,
            TimestampTz,
            IntervalYm,
            IntervalDs,
            TimestampLtz,
            Boolean,
        ];
        all.into_iter().find(|ty| *ty as u8 == number)
    }

    /// Whether it holds text, which has a character set.
    pub(crate) fn is_text(self) -> bool {
        use OracleType::*;
        matches!(self, Varchar | Char | Long | Clob)
    }

    /// Whether a statement can fill a place of this type.
    pub(crate) fn can_be_filled(self) -> bool {
        use OracleType::*;
        matches!(
            self,
            Varchar
                | Number
                | Date
                | Raw
                | BinaryDouble
                | Cursor
                | Clob
                | Blob
                | Timestamp
                | TimestampTz
                | IntervalDs
                | Boolean
        )
    }

    pub fn is_lob(self) -> bool {
        matches!(self, OracleType::Clob | OracleType::Blob | OracleType::Json)
    }
}

/// A value to send, or one that arrived.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Value {
    /// NULL. As a parameter it is a text, which the database turns into any other type.
    Null,
    /// NULL as a parameter of a certain type, where a text isn't accepted.
    NullOf(OracleType),
    /// The database doesn't tell an empty text from NULL.
    String(String),
    Bytes(Vec<u8>),
    /// A whole number to send. The ones that arrive are always a [`Value::Number`].
    Integer(i64),
    Number(Number),
    /// `BINARY_DOUBLE` or `BINARY_FLOAT`.
    Float(f64),
    /// Only for Oracle 23 or later.
    Boolean(bool),
    /// A `DATE`, which has no fractions of a second.
    Date(DateTime),
    /// A `TIMESTAMP`, or one `WITH TIME ZONE` if it has a zone.
    Timestamp(DateTime),
    Interval(Interval),
    Lob(Lob),
    /// Only as a parameter: a place that the statement fills, of a type and with the most
    /// bytes it may have. For `RETURNING ... INTO`, and for the `OUT` parameters of blocks. See
    /// [`Value::out`].
    Out(OracleType, u32),
    /// Only as a parameter that a block reads and fills: its value, and the most bytes that the
    /// new one may have. See [`Value::in_out`].
    InOut(Box<Value>, u32),
    /// The rows of a query that a block opened, see
    /// [`Connection::fetch_cursor`](crate::Connection::fetch_cursor).
    Cursor(Cursor),
}

/// How a parameter is declared to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declared {
    pub ty: OracleType,
    pub size: u32,
}

impl Declared {
    /// NULL is a text unless something else is known.
    pub const NULL: Declared = Declared { ty: OracleType::Varchar, size: 32 };

    /// Whether values of `other` can be sent after declaring this.
    pub fn covers(self, other: Declared) -> bool {
        self.ty == other.ty && self.size >= other.size
    }
}

impl Value {
    /// The longest text or bytes that a block can put into a parameter.
    const LONGEST: u32 = 32_767;

    /// A place that a statement fills, with room for the longest value. With a server that is set
    /// to the older limit of 4000 bytes, `RETURNING` works too.
    pub fn out(ty: OracleType) -> Self {
        Value::Out(ty, Value::LONGEST)
    }

    /// A parameter that is `IN OUT` for a block. If it is NULL, use [`Value::NullOf`] to tell of
    /// what type, unless it is a text.
    pub fn in_out(value: impl Into<Value>) -> Self {
        Value::InOut(Box::new(value.into()), Value::LONGEST)
    }

    /// Whether the statement puts something there.
    pub(crate) fn is_filled(&self) -> bool {
        matches!(self, Value::Out(..) | Value::InOut(..))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null | Value::NullOf(_))
    }

    /// `None` for NULL without a type.
    pub(crate) fn declared(&self) -> Option<Declared> {
        // Few sizes, so that a longer value seldom needs a new declaration.
        let round = |length: usize| match length {
            0..=32 => 32,
            33..=128 => 128,
            129..=2000 => 2000,
            2001..=4000 => 4000,
            4001..=32_767 => 32_767,
            _ => u32::try_from(length).unwrap_or(u32::MAX),
        };
        let (ty, size) = match self {
            Value::Null => return None,
            Value::NullOf(ty) => (*ty, fixed_size(*ty).unwrap_or(32)),
            Value::String(text) => (OracleType::Varchar, round(text.len())),
            Value::Bytes(bytes) => (OracleType::Raw, round(bytes.len())),
            Value::Integer(_) | Value::Number(_) => (OracleType::Number, 22),
            Value::Float(_) => (OracleType::BinaryDouble, 8),
            Value::Boolean(_) => (OracleType::Boolean, 4),
            Value::Date(_) => (OracleType::Date, 7),
            Value::Timestamp(DateTime { zone: None, .. }) => (OracleType::Timestamp, 11),
            Value::Timestamp(_) => (OracleType::TimestampTz, 13),
            Value::Interval(_) => (OracleType::IntervalDs, 11),
            Value::Lob(lob) => (lob.ty(), 112),
            Value::Out(ty, size) => (*ty, fixed_size(*ty).unwrap_or(*size)),
            Value::InOut(value, most) => {
                let Declared { ty, size } = value.declared().unwrap_or(Declared::NULL);
                (ty, fixed_size(ty).unwrap_or(size.max(*most)))
            }
            Value::Cursor(_) => (OracleType::Cursor, 4),
        };
        Some(Declared { ty, size })
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    /// A whole number that fits.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(number) => Some(*number),
            Value::Number(number) => number.to_i64(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(number) => Some(*number),
            Value::Integer(number) => Some(*number as f64),
            Value::Number(number) => Some(number.to_f64()),
            _ => None,
        }
    }
}

/// The size of the types that always have the same.
fn fixed_size(ty: OracleType) -> Option<u32> {
    Some(match ty {
        OracleType::Number | OracleType::BinaryInteger => 22,
        OracleType::Date => 7,
        OracleType::BinaryFloat => 4,
        OracleType::BinaryDouble => 8,
        OracleType::Timestamp | OracleType::TimestampLtz => 11,
        OracleType::IntervalDs => 11,
        OracleType::IntervalYm => 5,
        OracleType::TimestampTz => 13,
        OracleType::Clob | OracleType::Blob => 112,
        OracleType::Boolean | OracleType::Cursor => 4,
        _ => return None,
    })
}

/// Finds one declaration for the values of a parameter in every row of a batch. `None` if all of
/// them are NULL and don't say of what type.
pub fn declare(rows: &[Cow<'_, [Value]>], index: usize) -> Result<Option<Declared>> {
    let mut declared: Option<Declared> = None;
    for value in rows.iter().filter_map(|row| row.get(index)?.declared()) {
        match &mut declared {
            None => declared = Some(value),
            Some(first) if first.ty == value.ty => first.size = first.size.max(value.size),
            Some(first) => {
                let number = index + 1;
                let message = format!(
                    "parameter {number} is a {:?} in one row and a {:?} in another",
                    first.ty, value.ty
                );
                return Err(Error::Data(message));
            }
        }
    }
    Ok(declared)
}

macro_rules! from {
    ($($t:ty: $v:ident => $value:expr),* $(,)?) => { $(
        impl From<$t> for Value {
            fn from($v: $t) -> Self {
                $value
            }
        }
    )* };
}
from!(
    &str: v => Value::String(v.to_owned()),
    String: v => Value::String(v),
    &String: v => Value::String(v.clone()),
    Cow<'_, str>: v => Value::String(v.into_owned()),
    char: v => Value::String(v.into()),
    Vec<u8>: v => Value::Bytes(v),
    &[u8]: v => Value::Bytes(v.to_vec()),
    i8: v => Value::Integer(v.into()),
    i16: v => Value::Integer(v.into()),
    i32: v => Value::Integer(v.into()),
    u8: v => Value::Integer(v.into()),
    u16: v => Value::Integer(v.into()),
    u32: v => Value::Integer(v.into()),
    i64: v => Value::Integer(v),
    u64: v => Value::Number(v.into()),
    f32: v => Value::Float(v.into()),
    f64: v => Value::Float(v),
    bool: v => Value::Boolean(v),
    Number: v => Value::Number(v),
    Interval: v => Value::Interval(v),
    Lob: v => Value::Lob(v),
    DateTime: v => Value::Timestamp(v),
);
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Self {
        value.map_or(Value::Null, T::into)
    }
}

/// A column of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnInfo {
    /// In upper case, unless the statement has it in quotes.
    pub name: String,
    pub oracle_type: OracleType,
    /// The digits of a `NUMBER`, 0 if not limited.
    pub precision: i8,
    /// The digits after the point, -127 if not limited.
    pub scale: i8,
    pub nullable: bool,
    /// In bytes. 0 for a column that is always NULL.
    pub size: u32,
    /// Its text is in the character set for `NCHAR`.
    pub(crate) national: bool,
}

impl ColumnInfo {
    /// Whether its values arrive as a length and that many bytes, and nothing else.
    pub(crate) fn is_plain(&self) -> bool {
        use OracleType::*;
        let ty = self.oracle_type;
        self.size > 0
            && !matches!(ty, Long | LongRaw | Rowid | Clob | Blob | Json | OracleType::Cursor)
    }
}

/// One row of a result.
#[derive(Clone, Debug)]
pub struct Row {
    pub(crate) columns: Arc<[ColumnInfo]>,
    pub(crate) values: Vec<Value>,
}

impl Row {
    /// Reads the value of a column, which is named or counted from 0.
    ///
    /// It is an error if there is no such column, if the value isn't of this type or doesn't fit,
    /// and if it is NULL, unless `T` is an `Option`.
    ///
    /// ```
    /// # fn read(row: oracle_thin::Row) -> oracle_thin::Result<()> {
    /// let id: i64 = row.get(0)?;
    /// let name = row.get::<Option<String>>("name")?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn get<T: FromValue>(&self, column: impl ColumnIndex) -> Result<T> {
        let index = column.index(&self.columns)?;
        let value = &self.values[index];
        let read = if value.is_null() { T::null() } else { T::from_value(value.clone()) };
        read.ok_or_else(|| {
            let ColumnInfo { name, oracle_type, .. } = &self.columns[index];
            let what = std::any::type_name::<T>();
            Error::Data(if value.is_null() {
                format!("`{name}` is NULL, so it can only be read as an Option<{what}>")
            } else {
                format!("`{name}` is a {oracle_type:?}, and this value can't be read as {what}")
            })
        })
    }

    /// Reads the whole row, as a tuple or a type of your own that is [`FromRow`].
    pub fn read<T: FromRow>(&self) -> Result<T> {
        T::from_row(self)
    }

    pub fn columns(&self) -> &[ColumnInfo] {
        &self.columns
    }

    pub fn values(&self) -> &[Value] {
        &self.values
    }

    pub fn into_values(self) -> Vec<Value> {
        self.values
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

impl std::ops::Index<usize> for Row {
    type Output = Value;

    fn index(&self, index: usize) -> &Value {
        &self.values[index]
    }
}
