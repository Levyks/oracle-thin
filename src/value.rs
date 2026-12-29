use std::borrow::Cow;

use crate::connection::Cursor;
use crate::date::{DateTime, Interval, YearMonth};
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;
use crate::object::{Object, ObjectType};
use crate::vector::Vector;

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
    /// A type that was made with `CREATE TYPE`, and `XMLTYPE`.
    Object = 109,
    Clob = 112,
    Blob = 113,
    /// A file next to the database, which it only reads.
    Bfile = 114,
    Json = 119,
    /// Since Oracle 23.
    Vector = 127,
    Timestamp = 180,
    TimestampTz = 181,
    IntervalYm = 182,
    IntervalDs = 183,
    /// The address of a row in a table that is organized as an index.
    Urowid = 208,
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
            Object,
            Clob,
            Blob,
            Bfile,
            Json,
            Vector,
            Timestamp,
            TimestampTz,
            IntervalYm,
            IntervalDs,
            Urowid,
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
                | Object
                | Clob
                | Blob
                | Bfile
                | Vector
                | Timestamp
                | TimestampTz
                | IntervalDs
                | IntervalYm
                | Boolean
        )
    }

    /// Whether its values arrive as the address of something larger, some of them with that.
    pub fn is_lob(self) -> bool {
        use OracleType::*;
        matches!(self, Clob | Blob | Bfile | Json | Vector)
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
    /// NULL in place of an object or a collection.
    NullObject(ObjectType),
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
    YearMonth(YearMonth),
    Lob(Lob),
    Vector(Vector),
    /// An object, a record or a collection.
    Object(Object),
    /// Only as a parameter: a place that the statement fills, of a type and with the most
    /// bytes it may have. For `RETURNING ... INTO`, and for the `OUT` parameters of blocks. See
    /// [`Value::out`].
    Out(OracleType, u32),
    /// The same for an object, a record or a collection.
    OutObject(ObjectType),
    /// Only as a parameter that a block reads and fills: its value, and the most bytes that the
    /// new one may have. See [`Value::in_out`].
    InOut(Box<Value>, u32),
    /// The rows of a query that a block opened, see
    /// [`Connection::fetch_cursor`](crate::Connection::fetch_cursor).
    Cursor(Cursor),
}

/// How a parameter is declared to the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub ty: OracleType,
    pub size: u32,
    /// Its text is sent as UTF-16.
    pub wide: bool,
    pub object: Option<ObjectType>,
}

impl Declared {
    /// NULL is a text unless something else is known.
    pub const NULL: Declared = Declared::new(OracleType::Varchar, 32);

    pub const fn new(ty: OracleType, size: u32) -> Self {
        Declared { ty, size, wide: false, object: None }
    }

    /// Whether values of `other` can be sent after declaring this.
    pub fn covers(&self, other: &Declared) -> bool {
        self.ty == other.ty
            && self.wide == other.wide
            && self.size >= other.size
            && self.object == other.object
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
        matches!(self, Value::Out(..) | Value::OutObject(_) | Value::InOut(..))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null | Value::NullOf(_) | Value::NullObject(_))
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
        let object = match self {
            Value::NullObject(ty) | Value::OutObject(ty) => Some(ty),
            Value::Object(object) => Some(object.ty()),
            _ => None,
        };
        if let Some(object) = object {
            let object = Some(object.clone());
            return Some(Declared { object, ..Declared::new(OracleType::Object, 1) });
        }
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
            Value::YearMonth(_) => (OracleType::IntervalYm, 5),
            Value::Lob(lob) => (lob.ty(), 112),
            Value::Vector(_) => (OracleType::Vector, 0x10_0000),
            Value::Out(ty, size) => (*ty, fixed_size(*ty).unwrap_or(*size)),
            Value::InOut(value, most) => {
                let declared = value.declared().unwrap_or(Declared::NULL);
                if declared.object.is_some() {
                    return Some(declared);
                }
                let Declared { ty, size, .. } = declared;
                (ty, fixed_size(ty).unwrap_or(size.max(*most)))
            }
            Value::Cursor(_) => (OracleType::Cursor, 4),
            // They were dealt with before.
            Value::NullObject(_) | Value::Object(_) | Value::OutObject(_) => return None,
        };
        Some(Declared::new(ty, size))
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
        OracleType::Clob | OracleType::Blob | OracleType::Bfile => 112,
        OracleType::Vector => 0x10_0000,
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
            Some(first) if first.ty == value.ty && first.object == value.object => {
                first.size = first.size.max(value.size);
            }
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
    isize: v => Value::Integer(v as i64),
    usize: v => Value::Number((v as u64).into()),
    f32: v => Value::Float(v.into()),
    f64: v => Value::Float(v),
    bool: v => Value::Boolean(v),
    Number: v => Value::Number(v),
    Interval: v => Value::Interval(v),
    YearMonth: v => Value::YearMonth(v),
    Lob: v => Value::Lob(v),
    DateTime: v => Value::Timestamp(v),
    Object: v => Value::Object(v),
    Vector: v => Value::Vector(v),
    Vec<f32>: v => Value::Vector(Vector::Float32(v)),
    Vec<f64>: v => Value::Vector(Vector::Float64(v)),
    Vec<i8>: v => Value::Vector(Vector::Int8(v)),
    &[f32]: v => Value::Vector(Vector::Float32(v.to_vec())),
    &[f64]: v => Value::Vector(Vector::Float64(v.to_vec())),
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
    /// The domain that its values belong to, with its schema. Since Oracle 23, as the next one.
    pub domain: Option<String>,
    /// What somebody noted about it with `ANNOTATIONS`: names and values.
    pub annotations: Vec<(String, String)>,
    /// In bytes. 0 for a column that is always NULL.
    pub size: u32,
    /// Whether it is an `NVARCHAR2`, `NCHAR` or `NCLOB`, which have the same
    /// [`oracle_type`](Self::oracle_type) as a `VARCHAR2`, `CHAR` or `CLOB`.
    pub national: bool,
    /// Its text arrives in the character set for `NCHAR`, which can be asked for others too.
    pub(crate) wide: bool,
    /// A LOB that arrives with all of its contents, as a `LONG` does.
    pub(crate) whole: bool,
    pub(crate) object: Option<ColumnObject>,
}

/// What is known of the type of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ColumnObject {
    /// Its schema and name.
    Named(String, String),
    Known(ObjectType),
}

impl ColumnInfo {
    /// The name of the type of an object, with its schema.
    pub fn type_name(&self) -> Option<String> {
        self.object.as_ref().map(|object| match object {
            ColumnObject::Named(schema, name) => format!("{schema}.{name}"),
            ColumnObject::Known(ty) => ty.name().to_owned(),
        })
    }

    /// Whether its values may be of any length, and have something after them.
    pub(crate) fn is_long(&self) -> bool {
        self.whole || matches!(self.oracle_type, OracleType::Long | OracleType::LongRaw)
    }

    /// Whether its values arrive as a length and that many bytes, and nothing else.
    pub(crate) fn is_plain(&self) -> bool {
        use OracleType::*;
        let ty = self.oracle_type;
        self.size > 0
            && !self.whole
            && !ty.is_lob()
            && !matches!(
                ty,
                Long | LongRaw | Rowid | Urowid | OracleType::Object | OracleType::Cursor
            )
    }
}
