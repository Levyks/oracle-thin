//! Columns of Apache Arrow. Needs a server, as `server.rs` does.
#![cfg(feature = "arrow")]

mod common;

use std::sync::Arc;

use arrow_array::cast::AsArray as _;
use arrow_array::types::*;
use arrow_array::*;
use arrow_schema::{DataType, Field, IntervalUnit, Schema, TimeUnit};
use common::{config, connect, lacks, with_table};
use oracle_thin::*;

#[tokio::test]
async fn columns_of_every_type() {
    let columns =
        "id NUMBER(9), tiny NUMBER(2), small NUMBER(4), big NUMBER(18), price NUMBER(12, 2),
         huge NUMBER(38), any_ NUMBER, name VARCHAR2(80), raw_ RAW(10), day DATE, at TIMESTAMP(6),
         tz TIMESTAMP(9) WITH TIME ZONE, local TIMESTAMP(3) WITH LOCAL TIME ZONE,
         ds INTERVAL DAY TO SECOND, ym INTERVAL YEAR TO MONTH, f BINARY_FLOAT, d BINARY_DOUBLE,
         c CLOB, b BLOB";
    with_table(connect().await, columns, async |connection, table| {
        let sql = format!(
            "INSERT INTO {table} SELECT LEVEL, -MOD(LEVEL, 100), 9999, 123456789012345678,
                 LEVEL + 0.25, -12345678901234567890123456789012345678, LEVEL / 8, 'é' || LEVEL,
                 HEXTORAW('00ff'), DATE '1969-12-31', TIMESTAMP '2026-01-02 03:04:05.123456',
                 TIMESTAMP '2026-01-02 03:04:05.000000001 -03:30',
                 TIMESTAMP '2026-01-02 03:04:05.123 +00:00', INTERVAL '-1 02:00:00.5' DAY TO SECOND,
                 INTERVAL '2-3' YEAR TO MONTH, 1.5, 0.1, 'body', HEXTORAW('07')
             FROM dual CONNECT BY LEVEL <= 1000"
        );
        connection.execute(&sql, ()).await.unwrap();
        connection.execute(&format!("INSERT INTO {table} (id) VALUES (NULL)"), ()).await.unwrap();
        connection.commit().await.unwrap();
        let inline = Connection::connect_with(config().inline_lobs(true)).await.unwrap();
        let sql = format!("SELECT * FROM {table} ORDER BY id NULLS LAST");
        let batch = inline.query_arrow(&sql, ()).await.unwrap();
        assert_eq!((batch.num_rows(), batch.num_columns()), (1001, 19));
        let types: Vec<_> = batch.schema().fields().iter().map(|f| f.data_type().clone()).collect();
        let utc = || Some(Arc::from("UTC"));
        assert_eq!(
            types[..13],
            [
                DataType::Int32,
                DataType::Int8,
                DataType::Int16,
                DataType::Int64,
                DataType::Decimal128(12, 2),
                DataType::Decimal128(38, 0),
                DataType::Float64,
                DataType::Utf8,
                DataType::Binary,
                DataType::Timestamp(TimeUnit::Second, None),
                DataType::Timestamp(TimeUnit::Microsecond, None),
                DataType::Timestamp(TimeUnit::Nanosecond, utc()),
                DataType::Timestamp(TimeUnit::Millisecond, utc()),
            ]
        );
        assert_eq!(batch.schema().field(4).name(), "PRICE");
        for column in batch.columns() {
            assert!(column.is_null(1000) && column.null_count() == 1);
        }
        let column = |i: usize| batch.column(i);
        assert_eq!(column(0).as_primitive::<Int32Type>().value(999), 1000);
        assert_eq!(column(1).as_primitive::<Int8Type>().value(98), -99);
        assert_eq!(column(3).as_primitive::<Int64Type>().value(0), 123_456_789_012_345_678);
        assert_eq!(column(4).as_primitive::<Decimal128Type>().value(9), 1025);
        let huge = -12_345_678_901_234_567_890_123_456_789_012_345_678_i128;
        assert_eq!(column(5).as_primitive::<Decimal128Type>().value(9), huge);
        assert_eq!(column(6).as_primitive::<Float64Type>().value(0), 0.125);
        assert_eq!(column(7).as_string::<i32>().value(999), "é1000");
        assert_eq!(column(8).as_binary::<i32>().value(0), [0, 255]);
        assert_eq!(column(9).as_primitive::<TimestampSecondType>().value(0), -86_400);
        let at = 1_767_323_045;
        let micros = column(10).as_primitive::<TimestampMicrosecondType>().value(0);
        assert_eq!(micros, at * 1_000_000 + 123_456);
        let nanos = column(11).as_primitive::<TimestampNanosecondType>().value(0);
        assert_eq!(nanos, (at + 12_600) * 1_000_000_000 + 1);
        let millis = column(12).as_primitive::<TimestampMillisecondType>().value(0);
        assert_eq!(millis, at * 1000 + 123);
        let duration = column(13).as_primitive::<DurationNanosecondType>().value(0);
        assert_eq!(duration, -(86_400 + 7200) * 1_000_000_000 - 500_000_000);
        assert_eq!(column(14).as_primitive::<IntervalYearMonthType>().value(0), 27);
        assert_eq!(column(15).as_primitive::<Float32Type>().value(0), 1.5);
        assert_eq!(column(16).as_primitive::<Float64Type>().value(0), 0.1);
        assert_eq!(column(17).as_string::<i64>().value(0), "body");
        assert_eq!(column(18).as_binary::<i64>().value(0), [7]);

        // Back into the table, and everything is the same.
        connection.execute(&format!("DELETE FROM {table}"), ()).await.unwrap();
        let places: Vec<_> = (1..=19).map(|i| format!(":{i}")).collect();
        let insert = format!("INSERT INTO {table} VALUES ({})", places.join(", "));
        let result = connection.execute_arrow(&insert, &batch).await.unwrap();
        assert_eq!(result.rows_affected, 1001);
        connection.commit().await.unwrap();
        assert_eq!(inline.query_arrow(&sql, ()).await.unwrap(), batch);

        // Without its contents, a CLOB can't be a column.
        assert!(connection.query_arrow(&sql, ()).await.is_err());
        connection.ping().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn batches_and_other_schemas() {
    let connection = connect().await;
    let sql = "SELECT LEVEL AS id, 'n' || LEVEL AS name FROM dual CONNECT BY LEVEL <= :1";
    let field = |name: &str, ty| Field::new(name, ty, true);
    let schema = Arc::new(Schema::new(vec![
        field("key", DataType::UInt16),
        field("text", DataType::LargeUtf8),
    ]));
    for count in [0_i64, 1, 100, 101, 5000] {
        // This query has one row for 0 too.
        let sql = format!("SELECT * FROM ({sql}) WHERE id <= {count}");
        let batches = connection.arrow_batches(&sql, (count,)).await.unwrap();
        assert_eq!(batches.schema().field(0).data_type(), &DataType::Float64);
        let mut batches = batches.with_schema(Arc::clone(&schema)).unwrap();
        let (mut rows, mut number) = (0, 0);
        while let Some(batch) = batches.next().await.unwrap() {
            assert_eq!(batch.schema(), schema);
            for (i, id) in batch.column(0).as_primitive::<UInt16Type>().iter().enumerate() {
                rows += 1;
                assert_eq!(id, Some(rows as u16));
                assert_eq!(batch.column(1).as_string::<i64>().value(i), format!("n{rows}"));
            }
            number += 1;
        }
        assert_eq!(rows, count);
        assert!(number >= 1 && (count < 1000 || number > 1), "{number}");
    }
    let ask = async |sql: &str, ty: DataType| {
        let schema = Arc::new(Schema::new(vec![field("x", ty)]));
        connection.arrow_batches(sql, ()).await.unwrap().with_schema(schema).unwrap().all().await
    };
    // Nothing is cut off.
    for (value, ty) in [
        ("300", DataType::UInt8),
        ("-1", DataType::UInt64),
        ("1.5", DataType::Int64),
        ("1.005", DataType::Decimal128(10, 2)),
        ("12345", DataType::Decimal128(4, 0)),
        ("'x'", DataType::Int32),
        ("SYSTIMESTAMP + INTERVAL '0.001' SECOND(0, 3) * 0", DataType::Utf8),
        ("TIMESTAMP '2026-01-02 03:04:05.5'", DataType::Timestamp(TimeUnit::Second, None)),
        ("TIMESTAMP '2500-01-01 00:00:00'", DataType::Timestamp(TimeUnit::Nanosecond, None)),
        ("TIMESTAMP '2026-01-02 03:04:05'", DataType::Date32),
        ("1", DataType::List(Arc::new(field("x", DataType::Int8)))),
    ] {
        let sql = format!("SELECT {value} FROM dual");
        assert!(ask(&sql, ty.clone()).await.is_err(), "{value} {ty}");
    }
    let day = ask("SELECT DATE '2026-05-04' FROM dual", DataType::Date32).await.unwrap();
    assert_eq!(day.column(0).as_primitive::<Date32Type>().value(0), 20_577);
    let none = Schema::empty();
    assert!(
        connection
            .arrow_batches("SELECT 1 FROM dual", ())
            .await
            .unwrap()
            .with_schema(none.into())
            .is_err()
    );
}

#[tokio::test]
async fn columns_of_nothing() {
    let connection = connect().await;
    let columns = "n NUMBER, d DATE, t TIMESTAMP WITH TIME ZONE, r RAW(5), ym INTERVAL YEAR TO MONTH, b NUMBER";
    let booleans = !lacks(&connection, [23, 0]) && !common::is_older();
    with_table(connection, columns, async |connection, table| {
        let ym = DataType::Interval(IntervalUnit::YearMonth);
        let batch = RecordBatch::try_from_iter([
            ("n", Arc::new(Decimal128Array::from(vec![None::<i128>, None])) as ArrayRef),
            ("d", Arc::new(Date32Array::from(vec![None, Some(0)]))),
            ("t", Arc::new(TimestampSecondArray::from(vec![None, Some(0)]).with_timezone("UTC"))),
            ("r", new_null_array(&DataType::LargeBinary, 2)),
            ("ym", new_null_array(&ym, 2)),
            ("b", Arc::new(NullArray::new(2))),
        ])
        .unwrap();
        let insert = format!("INSERT INTO {table} VALUES (:1, :2, :3, :4, :5, :6)");
        connection.execute_arrow(&insert, &batch).await.unwrap();
        let sql = format!("SELECT COUNT(n), COUNT(d), COUNT(t), COUNT(r), COUNT(ym), MAX(TO_CHAR(d, 'YYYY')) FROM {table}");
        let counts = connection.query_one(&sql, ()).await.unwrap();
        let counts = counts.read::<(i64, i64, i64, i64, i64, String)>().unwrap();
        assert_eq!(counts, (0, 1, 1, 0, 0, "1970".to_owned()));
        if booleans {
            let batch = connection.query_arrow("SELECT TRUE, FALSE FROM dual", ()).await.unwrap();
            assert!(batch.column(0).as_boolean().value(0) && !batch.column(1).as_boolean().value(0));
        }
    })
    .await;
}
