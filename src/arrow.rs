//! Results and parameters as columns of Apache Arrow.

use std::sync::Arc;

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Decimal128Builder, Float32Builder, Float64Builder,
    LargeBinaryBuilder, LargeStringBuilder, PrimitiveBuilder, StringBuilder,
};
use arrow_array::cast::AsArray as _;
use arrow_array::types::{
    Date32Type, Date64Type, Decimal128Type, DecimalType as _, DurationMicrosecondType,
    DurationMillisecondType, DurationNanosecondType, DurationSecondType, Float32Type, Float64Type,
    Int8Type, Int16Type, Int32Type, Int64Type, IntervalYearMonthType, TimestampMicrosecondType,
    TimestampMillisecondType, TimestampNanosecondType, TimestampSecondType, UInt8Type, UInt16Type,
    UInt32Type, UInt64Type,
};
use arrow_array::{Array, ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, IntervalUnit, Schema, SchemaRef, TimeUnit};

use crate::connection::{Connection, QueryResult};
use crate::date::{DateTime, Interval, YearMonth, Zone};
use crate::error::{Error, Result};
use crate::number::Number;
use crate::params::{Given, Params};
use crate::row::{Row, ValueRef};
use crate::rows::Pages;
use crate::value::{ColumnInfo, OracleType, Value};

/// How the values of a column look in Arrow, unless somebody asks for something else.
fn arrow_type(column: &ColumnInfo) -> Result<DataType> {
    let ColumnInfo { oracle_type, precision, scale, .. } = column;
    let unit = match *scale {
        0 => TimeUnit::Second,
        1..=3 => TimeUnit::Millisecond,
        4..=6 => TimeUnit::Microsecond,
        _ => TimeUnit::Nanosecond,
    };
    Ok(match oracle_type {
        OracleType::Varchar | OracleType::Char | OracleType::Rowid | OracleType::Urowid => {
            DataType::Utf8
        }
        OracleType::Clob | OracleType::Long | OracleType::Json => DataType::LargeUtf8,
        OracleType::Raw => DataType::Binary,
        OracleType::Blob | OracleType::LongRaw => DataType::LargeBinary,
        OracleType::Boolean => DataType::Boolean,
        OracleType::BinaryFloat => DataType::Float32,
        OracleType::BinaryDouble => DataType::Float64,
        OracleType::Number | OracleType::BinaryInteger => match (*precision, *scale) {
            // It can have any size and any number of digits.
            (0, _) | (_, -127) => DataType::Float64,
            (precision, 0) if precision <= 2 => DataType::Int8,
            (precision, 0) if precision <= 4 => DataType::Int16,
            (precision, 0) if precision <= 9 => DataType::Int32,
            (precision, 0) if precision <= 18 => DataType::Int64,
            (precision, scale) if scale.unsigned_abs() <= precision.unsigned_abs() => {
                DataType::Decimal128(precision.unsigned_abs(), scale)
            }
            _ => DataType::Float64,
        },
        OracleType::Date => DataType::Timestamp(TimeUnit::Second, None),
        OracleType::Timestamp => DataType::Timestamp(unit, None),
        OracleType::TimestampTz | OracleType::TimestampLtz => {
            DataType::Timestamp(unit, Some("UTC".into()))
        }
        OracleType::IntervalDs => DataType::Duration(TimeUnit::Nanosecond),
        OracleType::IntervalYm => DataType::Interval(IntervalUnit::YearMonth),
        other => {
            let message =
                format!("column {}: Arrow has nothing for the type {other:?}", column.name);
            return Err(Error::Data(message));
        }
    })
}

fn schema_of(columns: &[ColumnInfo]) -> Result<SchemaRef> {
    let field =
        |column: &ColumnInfo| Ok(Field::new(&column.name, arrow_type(column)?, column.nullable));
    let fields = columns.iter().map(field).collect::<Result<Vec<_>>>()?;
    Ok(Arc::new(Schema::new(fields)))
}

/// How many of a unit a second has.
fn per_second(unit: TimeUnit) -> i64 {
    match unit {
        TimeUnit::Second => 1,
        TimeUnit::Millisecond => 1000,
        TimeUnit::Microsecond => 1_000_000,
        TimeUnit::Nanosecond => 1_000_000_000,
    }
}

/// `None` if it doesn't fit, or would lose a part.
fn in_units(seconds: i64, nanoseconds: i64, unit: TimeUnit) -> Option<i64> {
    let count = per_second(unit);
    let each = 1_000_000_000 / count;
    if nanoseconds % each != 0 {
        return None;
    }
    seconds.checked_mul(count)?.checked_add(nanoseconds / each)
}

/// Collects the values of one column.
struct Column<'a> {
    name: &'a str,
    ty: &'a DataType,
}

impl Column<'_> {
    fn bad(&self, value: ValueRef<'_>) -> Error {
        Error::Data(format!("`{}`: {value:?} can't be a {} of Arrow", self.name, self.ty))
    }

    fn primitives<T: arrow_array::ArrowPrimitiveType>(
        &self,
        values: &mut dyn Iterator<Item = Result<ValueRef<'_>>>,
        count: usize,
        read: impl Fn(ValueRef<'_>) -> Option<T::Native>,
    ) -> Result<ArrayRef> {
        let mut builder =
            PrimitiveBuilder::<T>::with_capacity(count).with_data_type(self.ty.clone());
        for value in values {
            match value? {
                ValueRef::Null => builder.append_null(),
                value => builder.append_value(read(value).ok_or_else(|| self.bad(value))?),
            }
        }
        Ok(Arc::new(builder.finish()))
    }

    fn whole<T: arrow_array::ArrowPrimitiveType>(
        &self,
        values: &mut dyn Iterator<Item = Result<ValueRef<'_>>>,
        count: usize,
    ) -> Result<ArrayRef>
    where
        T::Native: TryFrom<i128>,
    {
        self.primitives::<T>(values, count, |value| match value {
            ValueRef::Number(number) => number.to_i128()?.try_into().ok(),
            _ => None,
        })
    }

    fn array(
        &self,
        values: &mut dyn Iterator<Item = Result<ValueRef<'_>>>,
        count: usize,
    ) -> Result<ArrayRef> {
        /// The ones that are a list of something with a length.
        macro_rules! collect {
            ($builder:expr, $pattern:pat => $value:expr) => {{
                let mut builder = $builder;
                for value in values {
                    match value? {
                        ValueRef::Null => builder.append_null(),
                        $pattern => builder.append_value($value),
                        value => return Err(self.bad(value)),
                    }
                }
                Ok(Arc::new(builder.finish()))
            }};
        }
        let time = |unit: TimeUnit| {
            move |value: ValueRef<'_>| {
                let (ValueRef::Date(at) | ValueRef::Timestamp(at)) = value else { return None };
                in_units(at.unix_seconds()?, at.nanosecond.into(), unit)
            }
        };
        let duration = |unit: TimeUnit| {
            move |value: ValueRef<'_>| {
                let ValueRef::Interval(Interval { days, nanoseconds }) = value else { return None };
                let seconds = i64::from(days) * 86_400 + nanoseconds / 1_000_000_000;
                in_units(seconds, nanoseconds % 1_000_000_000, unit)
            }
        };
        match self.ty {
            DataType::Utf8 => {
                collect!(StringBuilder::with_capacity(count, count * 16), ValueRef::String(v) => v)
            }
            DataType::LargeUtf8 => {
                collect!(LargeStringBuilder::with_capacity(count, count * 16), ValueRef::String(v) => v)
            }
            DataType::Binary => {
                collect!(BinaryBuilder::with_capacity(count, count * 16), ValueRef::Bytes(v) => v)
            }
            DataType::LargeBinary => {
                collect!(LargeBinaryBuilder::with_capacity(count, count * 16), ValueRef::Bytes(v) => v)
            }
            DataType::Boolean => {
                collect!(BooleanBuilder::with_capacity(count), ValueRef::Boolean(is) => is)
            }
            DataType::Float32 => {
                let mut builder = Float32Builder::with_capacity(count);
                for value in values {
                    let value = value?;
                    let short = value.as_f64().map(|number| number as f32);
                    match value {
                        ValueRef::Null => builder.append_null(),
                        value => builder.append_value(short.ok_or_else(|| self.bad(value))?),
                    }
                }
                Ok(Arc::new(builder.finish()))
            }
            DataType::Float64 => {
                let mut builder = Float64Builder::with_capacity(count);
                for value in values {
                    match value? {
                        ValueRef::Null => builder.append_null(),
                        value => {
                            builder.append_value(value.as_f64().ok_or_else(|| self.bad(value))?)
                        }
                    }
                }
                Ok(Arc::new(builder.finish()))
            }
            DataType::Int8 => self.whole::<Int8Type>(values, count),
            DataType::Int16 => self.whole::<Int16Type>(values, count),
            DataType::Int32 => self.whole::<Int32Type>(values, count),
            DataType::Int64 => self.whole::<Int64Type>(values, count),
            DataType::UInt8 => self.whole::<UInt8Type>(values, count),
            DataType::UInt16 => self.whole::<UInt16Type>(values, count),
            DataType::UInt32 => self.whole::<UInt32Type>(values, count),
            DataType::UInt64 => self.whole::<UInt64Type>(values, count),
            DataType::Decimal128(precision, scale) => {
                let mut builder =
                    Decimal128Builder::with_capacity(count).with_data_type(self.ty.clone());
                let fits = |number: &i128| {
                    Decimal128Type::validate_decimal_precision(*number, *precision, *scale).is_ok()
                };
                for value in values {
                    match value? {
                        ValueRef::Null => builder.append_null(),
                        ValueRef::Number(number) => {
                            let scaled = number.scaled(*scale).filter(fits);
                            let missing = || self.bad(ValueRef::Number(number));
                            builder.append_value(scaled.ok_or_else(missing)?);
                        }
                        value => return Err(self.bad(value)),
                    }
                }
                Ok(Arc::new(builder.finish()))
            }
            DataType::Timestamp(unit, _) => match unit {
                TimeUnit::Second => {
                    self.primitives::<TimestampSecondType>(values, count, time(*unit))
                }
                TimeUnit::Millisecond => {
                    self.primitives::<TimestampMillisecondType>(values, count, time(*unit))
                }
                TimeUnit::Microsecond => {
                    self.primitives::<TimestampMicrosecondType>(values, count, time(*unit))
                }
                TimeUnit::Nanosecond => {
                    self.primitives::<TimestampNanosecondType>(values, count, time(*unit))
                }
            },
            DataType::Date32 => self.primitives::<Date32Type>(values, count, |value| {
                let seconds = time(TimeUnit::Second)(value)?;
                // A time of day would be lost.
                (seconds % 86_400 == 0).then(|| (seconds / 86_400).try_into().ok())?
            }),
            DataType::Duration(unit) => match unit {
                TimeUnit::Second => {
                    self.primitives::<DurationSecondType>(values, count, duration(*unit))
                }
                TimeUnit::Millisecond => {
                    self.primitives::<DurationMillisecondType>(values, count, duration(*unit))
                }
                TimeUnit::Microsecond => {
                    self.primitives::<DurationMicrosecondType>(values, count, duration(*unit))
                }
                TimeUnit::Nanosecond => {
                    self.primitives::<DurationNanosecondType>(values, count, duration(*unit))
                }
            },
            DataType::Interval(IntervalUnit::YearMonth) => self
                .primitives::<IntervalYearMonthType>(values, count, |value| match value {
                    ValueRef::YearMonth(YearMonth { months }) => months.try_into().ok(),
                    _ => None,
                }),
            other => {
                let message = format!("`{}`: a {other} of Arrow can't be made", self.name);
                Err(Error::Data(message))
            }
        }
    }
}

fn batch_of(schema: &SchemaRef, rows: &[Row]) -> Result<RecordBatch> {
    let arrays = schema.fields().iter().enumerate().map(|(index, field)| {
        let column = Column { name: field.name(), ty: field.data_type() };
        column.array(&mut rows.iter().map(|row| row.value(index)), rows.len())
    });
    let arrays = arrays.collect::<Result<Vec<_>>>()?;
    RecordBatch::try_new(Arc::clone(schema), arrays).map_err(|e| Error::Data(e.to_string()))
}

/// The rows of a query as batches of Arrow, see [`Connection::arrow_batches`].
pub struct ArrowBatches<'a> {
    pages: Pages<'a>,
    schema: SchemaRef,
    is_first: bool,
}

impl std::fmt::Debug for ArrowBatches<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArrowBatches").field("schema", &self.schema).finish_non_exhaustive()
    }
}

impl ArrowBatches<'_> {
    pub fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }

    /// Asks for other types than the ones that the columns have by themselves, with a field for each
    /// in their order. A value that doesn't fit into its type is an error.
    pub fn with_schema(mut self, schema: SchemaRef) -> Result<Self> {
        let (asked, there) = (schema.fields().len(), self.schema.fields().len());
        if asked != there {
            let message = format!("a schema of {asked} fields is for a query of {there} columns");
            return Err(Error::Data(message));
        }
        self.schema = schema;
        Ok(self)
    }

    /// The rows that arrive together: a hundred or so at first, and then more each time, up to about
    /// a megabyte. The first batch is there for a query without rows too.
    pub async fn next(&mut self) -> Result<Option<RecordBatch>> {
        let rows = self.pages.next().await?;
        if rows.is_empty() && !std::mem::take(&mut self.is_first) {
            return Ok(None);
        }
        self.is_first = false;
        batch_of(&self.schema, &rows).map(Some)
    }

    /// All of the rows that are left in one batch.
    pub async fn all(mut self) -> Result<RecordBatch> {
        let mut all = Vec::new();
        loop {
            let mut rows = self.pages.next().await?;
            if rows.is_empty() {
                return batch_of(&self.schema, &all);
            }
            all.append(&mut rows);
        }
    }
}

/// With the feature `arrow`.
impl Connection {
    /// Runs a query and returns all of its rows as columns of Arrow.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// let batch = connection.query_arrow("SELECT id, name FROM meters", ()).await?;
    /// println!("{} rows, {}", batch.num_rows(), batch.schema());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A `NUMBER(p, s)` is an integer or a `Decimal128`, and one without a precision, such as the
    /// result of a calculation, is a `Float64`. For something else, use
    /// [`ArrowBatches::with_schema`]. A `CLOB` or `BLOB` needs
    /// [`Config::inline_lobs`](crate::Config::inline_lobs).
    pub async fn query_arrow<'a>(&self, sql: &str, params: impl Params<'a>) -> Result<RecordBatch> {
        self.arrow_batches(sql, params).await?.all().await
    }

    /// Runs a query, and gets its rows as batches of Arrow when they are needed.
    pub async fn arrow_batches<'a>(
        &self,
        sql: &str,
        params: impl Params<'a>,
    ) -> Result<ArrowBatches<'_>> {
        let rows = self.rows(sql, params).await?;
        let schema = schema_of(rows.columns())?;
        Ok(ArrowBatches { pages: rows.pages(), schema, is_first: true })
    }

    /// Runs a statement for each row of a batch, with its columns as `:1`, `:2` and so on. This is one
    /// trip, as with [`execute_batch`](Self::execute_batch).
    pub async fn execute_arrow(&self, sql: &str, batch: &RecordBatch) -> Result<QueryResult> {
        self.execute_batch(sql, lists_of(batch)?).await
    }
}

struct List(Vec<Value>);

impl<'a> Params<'a> for List {
    fn given(self) -> Given<'a> {
        self.0.given()
    }
}

/// The parameters of each row.
fn lists_of(batch: &RecordBatch) -> Result<Vec<List>> {
    let mut lists: Vec<_> =
        (0..batch.num_rows()).map(|_| List(Vec::with_capacity(batch.num_columns()))).collect();
    for (field, array) in batch.schema().fields().iter().zip(batch.columns()) {
        let values =
            values_of(array).map_err(|e| Error::Data(format!("`{}`: {e}", field.name())))?;
        for (list, value) in lists.iter_mut().zip(values) {
            list.0.push(value);
        }
    }
    Ok(lists)
}

fn values_of(array: &ArrayRef) -> Result<Vec<Value>> {
    /// `null` is what NULL is declared as, so that a column of nothing else has the right type.
    macro_rules! values {
        ($array:expr, $null:ident, $value:expr) => {
            $array
                .iter()
                .map(|value| match value {
                    Some(value) => $value(value),
                    None => Ok(Value::NullOf(OracleType::$null)),
                })
                .collect()
        };
    }
    macro_rules! whole {
        ($ty:ty) => {
            values!(array.as_primitive::<$ty>(), Number, |v| Ok(Value::from(v)))
        };
    }
    let times = |unit: TimeUnit, zoned: bool, values: Vec<Option<i64>>| -> Result<Vec<Value>> {
        let null = if zoned { OracleType::TimestampTz } else { OracleType::Timestamp };
        let count = per_second(unit);
        let value = |value: Option<i64>| {
            let Some(value) = value else { return Ok(Value::NullOf(null)) };
            let nanosecond = value.rem_euclid(count) * (1_000_000_000 / count);
            let at = DateTime::from_unix(value.div_euclid(count), nanosecond as u32);
            let bad = || Error::Data(format!("{value} isn't a time that Oracle has"));
            let at = at.ok_or_else(bad)?;
            Ok(Value::Timestamp(DateTime { zone: zoned.then_some(Zone::Offset(0)), ..at }))
        };
        values.into_iter().map(value).collect()
    };
    let durations = |unit: TimeUnit, values: Vec<Option<i64>>| -> Result<Vec<Value>> {
        let count = per_second(unit);
        let value = |value: Option<i64>| {
            let Some(value) = value else { return Ok(Value::NullOf(OracleType::IntervalDs)) };
            let days = value / (86_400 * count);
            let bad = |_| Error::Data(format!("an interval can't have {days} days"));
            let nanoseconds = value % (86_400 * count) * (1_000_000_000 / count);
            Ok(Value::Interval(Interval { days: days.try_into().map_err(bad)?, nanoseconds }))
        };
        values.into_iter().map(value).collect()
    };
    macro_rules! raw {
        ($ty:ty) => {
            array.as_primitive::<$ty>().iter().collect()
        };
    }
    match array.data_type() {
        DataType::Null => Ok(vec![Value::Null; array.len()]),
        DataType::Int8 => whole!(Int8Type),
        DataType::Int16 => whole!(Int16Type),
        DataType::Int32 => whole!(Int32Type),
        DataType::Int64 => whole!(Int64Type),
        DataType::UInt8 => whole!(UInt8Type),
        DataType::UInt16 => whole!(UInt16Type),
        DataType::UInt32 => whole!(UInt32Type),
        DataType::UInt64 => whole!(UInt64Type),
        DataType::Float32 => {
            values!(array.as_primitive::<Float32Type>(), BinaryDouble, |v| Ok(Value::from(v)))
        }
        DataType::Float64 => {
            values!(array.as_primitive::<Float64Type>(), BinaryDouble, |v| Ok(Value::from(v)))
        }
        DataType::Decimal128(precision, scale) => {
            let number = |value: i128| {
                let text = Decimal128Type::format_decimal(value, *precision, *scale);
                text.parse::<Number>().map(Value::Number)
            };
            values!(array.as_primitive::<Decimal128Type>(), Number, number)
        }
        DataType::Boolean => values!(array.as_boolean(), Boolean, |v| Ok(Value::Boolean(v))),
        DataType::Utf8 => values!(array.as_string::<i32>(), Varchar, |v: &str| Ok(v.into())),
        DataType::LargeUtf8 => values!(array.as_string::<i64>(), Varchar, |v: &str| Ok(v.into())),
        DataType::Utf8View => values!(array.as_string_view(), Varchar, |v: &str| Ok(v.into())),
        DataType::Binary => values!(array.as_binary::<i32>(), Raw, |v: &[u8]| Ok(v.into())),
        DataType::LargeBinary => values!(array.as_binary::<i64>(), Raw, |v: &[u8]| Ok(v.into())),
        DataType::BinaryView => values!(array.as_binary_view(), Raw, |v: &[u8]| Ok(v.into())),
        DataType::Timestamp(unit, zone) => {
            let values = match unit {
                TimeUnit::Second => raw!(TimestampSecondType),
                TimeUnit::Millisecond => raw!(TimestampMillisecondType),
                TimeUnit::Microsecond => raw!(TimestampMicrosecondType),
                TimeUnit::Nanosecond => raw!(TimestampNanosecondType),
            };
            times(*unit, zone.is_some(), values)
        }
        DataType::Date32 => {
            let days = array.as_primitive::<Date32Type>().iter();
            times(TimeUnit::Second, false, days.map(|d| Some(i64::from(d?) * 86_400)).collect())
        }
        DataType::Date64 => times(TimeUnit::Millisecond, false, raw!(Date64Type)),
        DataType::Duration(unit) => {
            let values = match unit {
                TimeUnit::Second => raw!(DurationSecondType),
                TimeUnit::Millisecond => raw!(DurationMillisecondType),
                TimeUnit::Microsecond => raw!(DurationMicrosecondType),
                TimeUnit::Nanosecond => raw!(DurationNanosecondType),
            };
            durations(*unit, values)
        }
        DataType::Interval(IntervalUnit::YearMonth) => {
            let value = |v: i32| Ok(Value::YearMonth(YearMonth { months: v.into() }));
            values!(array.as_primitive::<IntervalYearMonthType>(), IntervalYm, value)
        }
        other => Err(Error::Data(format!("a {other} of Arrow can't be sent"))),
    }
}
