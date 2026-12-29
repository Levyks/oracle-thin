//! Reading values as types of Rust, and the types of other crates.

use crate::connection::Cursor;
use crate::date::{DateTime, Interval};
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;
use crate::value::{Row, Value};

/// A type that a value can be read as, with [`Row::get`](crate::Row::get).
///
/// `None` from [`from_value`](Self::from_value) means that the value isn't of this type, or
/// doesn't fit. Nothing is rounded or cut off, except when a `NUMBER` is read as `f64`.
pub trait FromValue: Sized {
    fn from_value(value: Value) -> Option<Self>;

    /// What NULL is, if it can be read.
    fn null() -> Option<Self> {
        None
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: Value) -> Option<Self> {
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
        impl<$($t: FromValue),+> FromRow for ($($t,)+) {
            fn from_row(row: &Row) -> Result<Self> {
                let columns = row.values().len();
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

impl FromValue for Value {
    fn from_value(value: Value) -> Option<Self> {
        Some(value)
    }

    fn null() -> Option<Self> {
        Some(Value::Null)
    }
}

macro_rules! read {
    ($($(#[$cfg:meta])? $t:ty: $($pattern:pat => $value:expr),+;)*) => { $(
        $(#[$cfg])?
        impl FromValue for $t {
            fn from_value(value: Value) -> Option<Self> {
                match value {
                    $($pattern => $value,)+
                    _ => None,
                }
            }
        }
    )* };
}
read! {
    String: Value::String(text) => Some(text);
    Vec<u8>: Value::Bytes(bytes) => Some(bytes);
    Number: Value::Number(number) => Some(number), Value::Integer(number) => Some(number.into());
    f64: Value::Float(number) => Some(number), Value::Number(number) => Some(number.to_f64());
    // Before Oracle 23, columns can only have 0 and 1.
    bool: Value::Boolean(is) => Some(is), Value::Number(number) => match number.to_i64()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    DateTime: Value::Date(at) | Value::Timestamp(at) => Some(at);
    Interval: Value::Interval(interval) => Some(interval);
    Lob: Value::Lob(lob) => Some(lob);
    Cursor: Value::Cursor(cursor) => Some(cursor);
    #[cfg(feature = "decimal")]
    rust_decimal::Decimal: Value::Number(number) => decimal(number);
    #[cfg(feature = "uuid")]
    uuid::Uuid: Value::Bytes(bytes) => uuid::Uuid::from_slice(&bytes).ok();
    #[cfg(feature = "json")]
    serde_json::Value: Value::String(text) => serde_json::from_str(&text).ok();
}

macro_rules! read_whole {
    ($($t:ty)*) => { $(
        impl FromValue for $t {
            fn from_value(value: Value) -> Option<Self> {
                match value {
                    Value::Number(number) => number.to_i128()?.try_into().ok(),
                    Value::Integer(number) => number.try_into().ok(),
                    _ => None,
                }
            }
        }
    )* };
}
read_whole!(i8 i16 i32 i64 i128 u8 u16 u32 u64);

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
        NaiveDate: Value::Date(at) | Value::Timestamp(at @ DateTime { zone: None, .. }) => {
            let at = naive(at)?;
            (at.time() == chrono::NaiveTime::MIN).then_some(at.date())
        };
        NaiveDateTime: Value::Date(at) | Value::Timestamp(at @ DateTime { zone: None, .. }) => {
            naive(at)
        };
        // Without a zone, nobody knows which moment it is.
        chrono::DateTime<Utc>: Value::Timestamp(at @ DateTime { zone: Some(_), .. }) => {
            Some(naive(at)?.and_utc())
        };
        chrono::DateTime<FixedOffset>:
            Value::Timestamp(at @ DateTime { zone: Some(Zone::Offset(minutes)), .. }) => {
                let zone = FixedOffset::east_opt(i32::from(minutes) * 60)?;
                Some(zone.from_utc_datetime(&naive(at)?))
            };
        TimeDelta: Value::Interval(Interval { days, nanoseconds }) => {
            TimeDelta::try_days(days.into())?.checked_add(&TimeDelta::nanoseconds(nanoseconds))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(text: &str) -> Value {
        Value::Number(text.parse().unwrap())
    }

    #[test]
    fn numbers() {
        assert_eq!(i32::from_value(number("-7")), Some(-7));
        assert_eq!(u8::from_value(number("256")), None);
        assert_eq!(u32::from_value(number("-1")), None);
        assert_eq!(i64::from_value(number("1.5")), None);
        assert_eq!(f64::from_value(number("1.5")), Some(1.5));
        assert_eq!(u64::from_value(u64::MAX.into()), Some(u64::MAX));
        assert_eq!(bool::from_value(number("1")), Some(true));
        assert_eq!(bool::from_value(number("2")), None);
        assert_eq!(i64::from_value("7".into()), None);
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
            assert_eq!(Decimal::from_value(decimal.into()), Some(decimal));
        }
        // More digits than it has would be rounded.
        assert_eq!(Decimal::from_value(number("1e30")), None);
        assert_eq!(Decimal::from_value(number("0.12345678901234567890123456789012345")), None);
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn times() {
        use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeDelta, Utc};

        for text in ["2026-03-05T23:59:00.000001-03:30", "0001-01-01T00:00:00+00:00"] {
            let at: DateTime<FixedOffset> = text.parse().unwrap();
            assert_eq!(DateTime::<FixedOffset>::from_value(at.into()).unwrap().to_rfc3339(), text);
            assert_eq!(DateTime::<Utc>::from_value(at.into()), Some(at.to_utc()));
            let naive = at.naive_utc();
            assert_eq!(NaiveDateTime::from_value(naive.into()), Some(naive));
            assert_eq!(NaiveDate::from_value(naive.date().into()), Some(naive.date()));
            // No moment without a zone, and no zone lost.
            assert_eq!(DateTime::<Utc>::from_value(naive.into()), None);
            assert_eq!(NaiveDateTime::from_value(at.into()), None);
        }
        let noon = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(12, 0, 0).unwrap();
        assert_eq!(NaiveDate::from_value(noon.into()), None);
        let before = NaiveDate::from_ymd_opt(0, 12, 31).unwrap();
        let Value::Date(oracle) = Value::from(before) else { panic!("it is a date") };
        assert_eq!(oracle.year, -1);
        assert_eq!(NaiveDate::from_value(before.into()), Some(before));
        let Value::Date(far) = Value::from(NaiveDate::MAX) else { panic!("it is a date") };
        assert!(far.check().is_err());
        for time in [TimeDelta::milliseconds(-90_061_001), TimeDelta::zero(), TimeDelta::days(400)]
        {
            assert_eq!(TimeDelta::from_value(time.into()), Some(time));
        }
    }
}
