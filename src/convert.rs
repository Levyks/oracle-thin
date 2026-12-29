//! Reading values as types of Rust, and the types of other crates.

use crate::connection::Cursor;
use crate::date::{DateTime, Interval, YearMonth};
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;
use crate::object::Object;
use crate::row::{Row, ValueRef};
use crate::value::Value;
use crate::vector::Vector;

/// A type that a value can be read as, with [`Row::get`](crate::Row::get).
///
/// `'r` is how long the value is there, which only matters for a type that borrows from it, such as
/// `&str`.
///
/// ```
/// use oracle_thin::{FromValue, ValueRef};
///
/// enum Site {
///     North,
///     South,
/// }
///
/// impl FromValue<'_> for Site {
///     fn from_value(value: ValueRef<'_>) -> Option<Self> {
///         match value.as_str()? {
///             "north" => Some(Site::North),
///             "south" => Some(Site::South),
///             _ => None,
///         }
///     }
/// }
/// ```
///
/// `None` from [`from_value`](Self::from_value) means that the value isn't of this type, or
/// doesn't fit. Nothing is rounded or cut off, except when a `NUMBER` is read as `f64`.
pub trait FromValue<'r>: Sized {
    fn from_value(value: ValueRef<'r>) -> Option<Self>;

    /// What NULL is, if it can be read.
    fn null() -> Option<Self> {
        None
    }
}

impl<'r, T: FromValue<'r>> FromValue<'r> for Option<T> {
    fn from_value(value: ValueRef<'r>) -> Option<Self> {
        T::from_value(value).map(Some)
    }

    fn null() -> Option<Self> {
        Some(None)
    }
}

/// A type that a row can be read as, with [`Row::read`] and
/// [`Connection::query_as`](crate::Connection::query_as). Tuples are, with a value for each column.
///
/// ```
/// use oracle_thin::{FromRow, Result, Row};
///
/// struct Meter {
///     id: i64,
///     name: Option<String>,
/// }
///
/// impl FromRow for Meter {
///     fn from_row(row: &Row) -> Result<Self> {
///         Ok(Meter { id: row.get("id")?, name: row.get("name")? })
///     }
/// }
/// ```
pub trait FromRow: Sized {
    fn from_row(row: &Row) -> Result<Self>;
}

impl FromRow for Row {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(row.clone())
    }
}

macro_rules! tuples {
    ($($count:literal $($t:ident $i:tt)+;)*) => { $(
        impl<$($t: for<'r> FromValue<'r>),+> FromRow for ($($t,)+) {
            fn from_row(row: &Row) -> Result<Self> {
                let columns = row.columns().len();
                if columns != $count {
                    let message = format!("a row of {columns} columns isn't a tuple of {}", $count);
                    return Err(Error::Data(message));
                }
                Ok(($(row.get::<$t>($i)?,)+))
            }
        }
    )* };
}
tuples! {
    1 A 0;
    2 A 0 B 1;
    3 A 0 B 1 C 2;
    4 A 0 B 1 C 2 D 3;
    5 A 0 B 1 C 2 D 3 E 4;
    6 A 0 B 1 C 2 D 3 E 4 F 5;
    7 A 0 B 1 C 2 D 3 E 4 F 5 G 6;
    8 A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7;
    9 A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8;
    10 A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8 J 9;
    11 A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8 J 9 K 10;
    12 A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8 J 9 K 10 L 11;
}

impl FromValue<'_> for Value {
    fn from_value(value: ValueRef<'_>) -> Option<Self> {
        Some(value.to_value())
    }

    fn null() -> Option<Self> {
        Some(Value::Null)
    }
}

impl<'r> FromValue<'r> for ValueRef<'r> {
    fn from_value(value: ValueRef<'r>) -> Option<Self> {
        Some(value)
    }

    fn null() -> Option<Self> {
        Some(ValueRef::Null)
    }
}

macro_rules! read {
    ($($(#[$cfg:meta])? $t:ty: $($pattern:pat => $value:expr),+;)*) => { $(
        $(#[$cfg])?
        impl<'r> FromValue<'r> for $t {
            fn from_value(value: ValueRef<'r>) -> Option<Self> {
                match value {
                    $($pattern => $value,)+
                    _ => None,
                }
            }
        }
    )* };
}
read! {
    &'r str: ValueRef::String(text) => Some(text);
    String: ValueRef::String(text) => Some(text.to_owned());
    &'r [u8]: ValueRef::Bytes(bytes) => Some(bytes);
    Vec<u8>: ValueRef::Bytes(bytes) => Some(bytes.to_vec());
    Number: ValueRef::Number(number) => Some(number);
    f64: ValueRef::Float(number) => Some(number), ValueRef::Number(number) => Some(number.to_f64());
    // Before Oracle 23, columns can only have 0 and 1.
    bool: ValueRef::Boolean(is) => Some(is), ValueRef::Number(number) => match number.to_i64()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    DateTime: ValueRef::Date(at) | ValueRef::Timestamp(at) => Some(at);
    Interval: ValueRef::Interval(interval) => Some(interval);
    YearMonth: ValueRef::YearMonth(interval) => Some(interval);
    Lob: ValueRef::Lob(lob) => Some(lob.clone());
    Cursor: ValueRef::Cursor(cursor) => Some(cursor.clone());
    Vector: ValueRef::Vector(vector) => Some(vector.clone());
    Vec<f32>: ValueRef::Vector(vector) => vector.to_f32();
    Vec<f64>: ValueRef::Vector(vector) => vector.to_f64();
    Vec<i8>: ValueRef::Vector(Vector::Int8(values)) => Some(values.clone());
    Object: ValueRef::Object(object) => Some(object.clone());
    &'r Object: ValueRef::Object(object) => Some(object);
    #[cfg(feature = "decimal")]
    rust_decimal::Decimal: ValueRef::Number(number) => decimal(number);
    #[cfg(feature = "uuid")]
    uuid::Uuid: ValueRef::Bytes(bytes) => uuid::Uuid::from_slice(bytes).ok();
    #[cfg(feature = "json")]
    serde_json::Value: ValueRef::String(text) => serde_json::from_str(text).ok();
}

macro_rules! read_whole {
    ($($t:ty)*) => { $(
        impl FromValue<'_> for $t {
            fn from_value(value: ValueRef<'_>) -> Option<Self> {
                match value {
                    ValueRef::Number(number) => number.to_i128()?.try_into().ok(),
                    _ => None,
                }
            }
        }
    )* };
}
read_whole!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 usize);

/// Its 16 bytes, for a `RAW(16)`.
#[cfg(feature = "uuid")]
impl From<uuid::Uuid> for Value {
    fn from(value: uuid::Uuid) -> Self {
        Value::Bytes(value.as_bytes().to_vec())
    }
}

/// Its text, which the database accepts for a column of `JSON`, `VARCHAR2` or `CLOB`.
#[cfg(feature = "json")]
impl From<serde_json::Value> for Value {
    fn from(value: serde_json::Value) -> Self {
        Value::String(value.to_string())
    }
}

#[cfg(feature = "decimal")]
fn decimal(number: Number) -> Option<rust_decimal::Decimal> {
    rust_decimal::Decimal::from_str_exact(&number.to_string()).ok()
}

#[cfg(feature = "decimal")]
impl From<rust_decimal::Decimal> for Number {
    fn from(value: rust_decimal::Decimal) -> Self {
        value.to_string().parse().expect("a decimal has fewer digits than a number can have")
    }
}

#[cfg(feature = "decimal")]
impl From<rust_decimal::Decimal> for Value {
    fn from(value: rust_decimal::Decimal) -> Self {
        Value::Number(value.into())
    }
}

/// Dates before 1582 have the same year, month and day in both, although Oracle's calendar was
/// another one then.
#[cfg(feature = "chrono")]
mod with_chrono {
    use chrono::{
        Datelike as _, FixedOffset, NaiveDate, NaiveDateTime, TimeDelta, TimeZone as _,
        Timelike as _, Utc,
    };

    use super::*;
    use crate::date::Zone;

    /// Without its zone. `None` for a day that `chrono` doesn't have.
    fn naive(at: DateTime) -> Option<NaiveDateTime> {
        // Oracle has no year 0, which is the year before 1 here.
        let year = i32::from(at.year) + i32::from(at.year < 0);
        NaiveDate::from_ymd_opt(year, at.month.into(), at.day.into())?.and_hms_nano_opt(
            at.hour.into(),
            at.minute.into(),
            at.second.into(),
            at.nanosecond,
        )
    }

    fn from_naive(at: NaiveDateTime, zone: Option<Zone>) -> DateTime {
        let year = if at.year() <= 0 { at.year() - 1 } else { at.year() };
        // What doesn't fit is another year that Oracle doesn't have, so sending it is an error.
        let year = year.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        // A leap second is the last moment of its minute, as Oracle has none.
        let nanosecond = at.nanosecond().min(999_999_999);
        DateTime {
            year,
            month: at.month() as u8,
            day: at.day() as u8,
            hour: at.hour() as u8,
            minute: at.minute() as u8,
            second: at.second() as u8,
            nanosecond,
            zone,
        }
    }

    impl From<NaiveDate> for Value {
        fn from(day: NaiveDate) -> Self {
            Value::Date(from_naive(day.into(), None))
        }
    }

    impl From<NaiveDateTime> for Value {
        fn from(at: NaiveDateTime) -> Self {
            Value::Timestamp(from_naive(at, None))
        }
    }

    impl<Z: chrono::TimeZone> From<chrono::DateTime<Z>> for Value {
        /// Keeps the offset, in whole minutes.
        fn from(at: chrono::DateTime<Z>) -> Self {
            use chrono::Offset as _;
            let minutes = at.offset().fix().local_minus_utc() / 60;
            Value::Timestamp(from_naive(at.naive_utc(), Some(Zone::Offset(minutes as i16))))
        }
    }

    impl From<TimeDelta> for Value {
        fn from(time: TimeDelta) -> Self {
            let seconds = time.num_seconds() % 86_400;
            let nanoseconds = seconds * 1_000_000_000 + i64::from(time.subsec_nanos());
            // Oracle's have fewer days, so sending too many is an error.
            let days = time.num_days().clamp(i32::MIN.into(), i32::MAX.into()) as i32;
            Value::Interval(Interval { days, nanoseconds })
        }
    }

    read! {
        // Only a day, so a time other than midnight isn't dropped.
        NaiveDate: ValueRef::Date(at) | ValueRef::Timestamp(at @ DateTime { zone: None, .. }) => {
            let at = naive(at)?;
            (at.time() == chrono::NaiveTime::MIN).then_some(at.date())
        };
        NaiveDateTime: ValueRef::Date(at) | ValueRef::Timestamp(at @ DateTime { zone: None, .. }) => {
            naive(at)
        };
        // Without a zone, nobody knows which moment it is.
        chrono::DateTime<Utc>: ValueRef::Timestamp(at @ DateTime { zone: Some(_), .. }) => {
            Some(naive(at)?.and_utc())
        };
        chrono::DateTime<FixedOffset>:
            ValueRef::Timestamp(at @ DateTime { zone: Some(Zone::Offset(minutes)), .. }) => {
                let zone = FixedOffset::east_opt(i32::from(minutes) * 60)?;
                Some(zone.from_utc_datetime(&naive(at)?))
            };
        TimeDelta: ValueRef::Interval(Interval { days, nanoseconds }) => {
            TimeDelta::try_days(days.into())?.checked_add(&TimeDelta::nanoseconds(nanoseconds))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read<T: for<'r> FromValue<'r>>(value: Value) -> Option<T> {
        T::from_value((&value).into())
    }

    fn number(text: &str) -> Value {
        Value::Number(text.parse().unwrap())
    }

    #[test]
    fn numbers() {
        assert_eq!(read::<i32>(number("-7")), Some(-7));
        assert_eq!(read::<u8>(number("256")), None);
        assert_eq!(read::<u32>(number("-1")), None);
        assert_eq!(read::<i64>(number("1.5")), None);
        assert_eq!(read::<f64>(number("1.5")), Some(1.5));
        assert_eq!(read::<u64>(u64::MAX.into()), Some(u64::MAX));
        assert_eq!(read::<bool>(number("1")), Some(true));
        assert_eq!(read::<bool>(number("2")), None);
        assert_eq!(read::<i64>("7".into()), None);
        assert_eq!(Option::<i64>::null(), Some(None));
        assert_eq!(i64::null(), None);
    }

    #[cfg(feature = "decimal")]
    #[test]
    fn decimals() {
        use rust_decimal::Decimal;
        for text in
            ["0", "-12.5", "79228162514264337593543950335", "0.0000000000000000000000000001"]
        {
            let decimal: Decimal = text.parse().unwrap();
            assert_eq!(read::<Decimal>(decimal.into()), Some(decimal));
        }
        // More digits than it has would be rounded.
        assert_eq!(read::<Decimal>(number("1e30")), None);
        assert_eq!(read::<Decimal>(number("0.12345678901234567890123456789012345")), None);
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn times() {
        use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeDelta, Utc};

        for text in ["2026-03-05T23:59:00.000001-03:30", "0001-01-01T00:00:00+00:00"] {
            let at: DateTime<FixedOffset> = text.parse().unwrap();
            assert_eq!(read::<DateTime<FixedOffset>>(at.into()).unwrap().to_rfc3339(), text);
            assert_eq!(read::<DateTime<Utc>>(at.into()), Some(at.to_utc()));
            let naive = at.naive_utc();
            assert_eq!(read::<NaiveDateTime>(naive.into()), Some(naive));
            assert_eq!(read::<NaiveDate>(naive.date().into()), Some(naive.date()));
            // No moment without a zone, and no zone lost.
            assert_eq!(read::<DateTime<Utc>>(naive.into()), None);
            assert_eq!(read::<NaiveDateTime>(at.into()), None);
        }
        let noon = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(12, 0, 0).unwrap();
        assert_eq!(read::<NaiveDate>(noon.into()), None);
        let before = NaiveDate::from_ymd_opt(0, 12, 31).unwrap();
        let Value::Date(oracle) = Value::from(before) else { panic!("it is a date") };
        assert_eq!(oracle.year, -1);
        assert_eq!(read::<NaiveDate>(before.into()), Some(before));
        let Value::Date(far) = Value::from(NaiveDate::MAX) else { panic!("it is a date") };
        assert!(far.check().is_err());
        for time in [TimeDelta::milliseconds(-90_061_001), TimeDelta::zero(), TimeDelta::days(400)]
        {
            assert_eq!(read::<TimeDelta>(time.into()), Some(time));
        }
    }
}
