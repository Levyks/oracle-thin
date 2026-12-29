//! What makes the driver comfortable: parameters, rows as types, procedures and pools. Needs a
//! server, as `server.rs` does.

mod common;

use common::{connect, with_table};
use oracle_thin::*;

#[tokio::test]
async fn parameters() {
    let connection = connect().await;
    let sql = "SELECT :a || '-' || :b || '-' || :a FROM dual";
    for params in [params! { a: "x", b: "y" }, [("B", "y"), (":a", "x")].into_iter().collect()] {
        let row = connection.query_one(sql, params).await.unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "x-y-x");
    }
    let none: Option<&str> = None;
    let row = connection.query_one(sql, (none, String::from("é"))).await.unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), "-é-");
    let error = connection.query(sql, params! { a: 1 }).await.unwrap_err();
    assert!(error.to_string().contains("`:B` has no value"), "{error}");
    let error = connection.query(sql, (1,)).await.unwrap_err();
    assert!(error.to_string().contains("has 2 parameters, not 1"), "{error}");
    // Nothing of it was sent, and what was known of the statement stays.
    assert_eq!(connection.query(sql, params![1, 2]).await.unwrap().len(), 1);
    let sql = "SELECT :1, :2, :3, :4, :5, :6 FROM dual";
    let values = (1_i8, 'c', 2.5_f32, 7_u16, &String::from("s"), &[1_u8, 2][..]);
    let row = connection.query_one(sql, values).await.unwrap();
    type Read = (i8, String, f64, u16, String, Vec<u8>);
    let read = row.read::<Read>().unwrap();
    assert_eq!(read, (1, "c".to_owned(), 2.5, 7, "s".to_owned(), vec![1, 2]));
}

#[derive(Debug, PartialEq)]
struct Meter {
    id: i64,
    name: Option<String>,
}

impl FromRow for Meter {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Meter { id: row.get("id")?, name: row.get("name")? })
    }
}

#[tokio::test]
async fn rows_as_types() {
    with_table(connect().await, "id NUMBER, name VARCHAR2(9)", async |connection, table| {
        let insert = format!("INSERT INTO {table} VALUES (:id, :name)");
        let some = (0..250).map(|id| (id, format!("n{id}")));
        assert_eq!(connection.execute_batch(&insert, some).await.unwrap().rows_affected, 250);
        let named = (250..260).map(|id| params! { name: None::<&str>, id: id });
        assert_eq!(connection.execute_batch(&insert, named).await.unwrap().rows_affected, 10);

        let sql = format!("SELECT id, name FROM {table} WHERE id >= :1 ORDER BY id");
        let meters: Vec<Meter> = connection.query_as(&sql, (0,)).await.unwrap();
        assert_eq!(meters.len(), 260);
        assert_eq!(meters[7], Meter { id: 7, name: Some("n7".to_owned()) });
        assert_eq!(meters[259], Meter { id: 259, name: None });
        let pairs = connection.query_as::<(u8, Option<String>)>(&sql, (258,)).await;
        // It doesn't fit.
        assert!(pairs.is_err());
        let pairs = connection.query_as::<(u16, Option<String>)>(&sql, (258,)).await.unwrap();
        assert_eq!(pairs, [(258, None), (259, None)]);
        let error = connection.query_as::<(i64,)>(&sql, (258,)).await.unwrap_err();
        assert!(error.to_string().contains("2 columns"), "{error}");

        let row = connection.query_opt(&sql, (259,)).await.unwrap().unwrap();
        assert_eq!(row.read::<Meter>().unwrap(), meters[259]);
        assert!(connection.query_opt(&sql, (260,)).await.unwrap().is_none());
        assert!(connection.query_opt(&sql, (258,)).await.is_err());
        assert!(connection.query_one(&sql, (260,)).await.is_err());
        assert!(connection.query_one(&sql, (0,)).await.is_err());

        let update = format!("UPDATE {table} SET id = -id WHERE id > :1 RETURNING id INTO :2");
        let out = || Value::out(OracleType::Number);
        let result = connection.execute(&update, (257, out())).await.unwrap();
        let mut returned = result.returned::<i64>(0).unwrap();
        returned.sort_unstable();
        assert_eq!(returned, [-259, -258]);
        assert!(result.output::<i64>(0).is_err());
        assert!(result.output::<i64>(1).is_err());
        let result = connection.execute(&update, (256, out())).await.unwrap();
        assert_eq!(result.output::<i64>(0).unwrap(), -257);
        let result = connection.execute(&update, (1000, out())).await.unwrap();
        assert!(result.returned::<i64>(0).unwrap().is_empty());
        assert!(result.output::<i64>(0).is_err());
    })
    .await;
}

/// Values can be borrowed from their row, which outlives everything it came with.
#[tokio::test]
async fn borrowed_values() {
    let sql =
        "SELECT 'n' || LEVEL AS name, RPAD('é', 900, 'x') AS longer, HEXTORAW('00ff') AS bytes,
                   NULL AS nothing, TO_CLOB(LEVEL) AS body FROM dual CONNECT BY LEVEL <= 700";
    let inline = Connection::connect_with(common::config().inline_lobs(true)).await.unwrap();
    let mut rows = inline.query(sql, ()).await.unwrap();
    inline.close().await.unwrap();
    let last = rows.pop().unwrap();
    drop(rows);
    assert_eq!(last.get::<&str>("name").unwrap(), "n700");
    assert_eq!(last.get::<&str>("longer").unwrap().len(), 901);
    assert_eq!(last.get::<&[u8]>("bytes").unwrap(), [0, 255]);
    assert_eq!(last.get::<Option<&str>>("nothing").unwrap(), None);
    assert_eq!(last.get::<&str>("body").unwrap(), "700");
    assert!(last.get::<&str>("bytes").is_err());
    let names: Vec<_> = last.values().map(|value| value.unwrap().is_null()).collect();
    assert_eq!(names, [false, false, false, true, false]);
    assert!(format!("{last:?}").starts_with(r#"{"NAME": String("n700"), "#), "{last:?}");
}

/// The next rows are on their way while others are read, which must not show.
#[tokio::test]
async fn rows_that_arrive_early() {
    use std::time::Duration;

    let connection = connect().await;
    let sql =
        "SELECT LEVEL, FLOOR(LEVEL / 1500), RPAD('x', 300, 'y') FROM dual CONNECT BY LEVEL <= 9000";
    let other = "SELECT LEVEL + :1 FROM dual CONNECT BY LEVEL <= 4000";
    let mut rows = connection.rows(sql, ()).await.unwrap();
    let mut others = connection.rows(other, (0,)).await.unwrap();
    for i in 1..=9000_i64 {
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(
            row.read::<(i64, i64, String)>().unwrap(),
            (i, i / 1500, "x".to_owned() + &"y".repeat(299))
        );
        assert!(!connection.is_closed());
        if i % 700 == 0 {
            assert_eq!(
                connection.query_one("SELECT 7 FROM dual", ()).await.unwrap().get::<u8>(0).unwrap(),
                7
            );
        }
        if i <= 4000 {
            assert_eq!(others.next().await.unwrap().unwrap().get::<i64>(0).unwrap(), i);
        }
        if i == 2500 {
            // The same statement, with rows of its own.
            assert_eq!(connection.query(other, (5,)).await.unwrap().len(), 4000);
        }
    }
    assert!(rows.next().await.unwrap().is_none());
    assert!(others.next().await.unwrap().is_none());

    // Nobody needs the rest, which the server would look for without end.
    let slow = "SELECT LEVEL FROM dual CONNECT BY LEVEL <= 1200 UNION ALL
                SELECT 0 FROM all_objects a, all_objects b, all_objects c WHERE a.object_id + b.object_id < 0";
    for round in 0..3 {
        let mut rows = connection.rows(slow, ()).await.unwrap();
        for i in 1..=101_i64 {
            assert_eq!(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(), i);
        }
        drop(rows);
        let next = async {
            match round {
                0 => connection.ping().await,
                1 => connection.recover().await,
                _ => connection.query("SELECT 7 FROM dual", ()).await.map(drop),
            }
        };
        tokio::time::timeout(Duration::from_secs(20), next).await.expect("it waits").unwrap();
        assert!(!connection.is_closed());
    }

    // An error belongs to its place among the rows, whoever hears of it first.
    let fails = "SELECT 10 / (2000 - LEVEL) FROM dual CONNECT BY LEVEL <= 5000";
    for between in [false, true] {
        let mut rows = connection.rows(fails, ()).await.unwrap();
        let mut count = 0;
        let error = loop {
            match rows.next().await {
                Ok(row) => count += u32::from(row.is_some()),
                Err(e) => break e,
            }
            if between && count % 90 == 0 {
                connection.query("SELECT 7 FROM dual", ()).await.unwrap();
            }
        };
        assert_eq!(error.code(), Some(1476));
        assert!((900..2000).contains(&count), "{count}");
        connection.ping().await.unwrap();
    }

    // Given up while they are arriving.
    for micros in (0..40).map(|i| i * 60) {
        let mut rows = connection.rows(sql, ()).await.unwrap();
        for _ in 0..101 {
            rows.next().await.unwrap().unwrap();
        }
        let ping = tokio::time::timeout(Duration::from_micros(micros), connection.ping()).await;
        if ping.is_err() {
            connection.recover().await.unwrap();
        }
        let mut expected = 102;
        while let Ok(Some(row)) = rows.next().await {
            assert_eq!(row.get::<i64>(0).unwrap(), expected);
            expected += 1;
        }
        // Either none is missing, or it was an error.
        assert!(ping.is_err() || expected == 9001, "{expected}");
    }

    // The end of a connection doesn't wait for them.
    for closes in [true, false] {
        let connection = connect().await;
        let mut rows = connection.rows(slow, ()).await.unwrap();
        for _ in 0..101 {
            rows.next().await.unwrap().unwrap();
        }
        let ends = async {
            if closes { connection.close().await.unwrap() } else { connection.abort().await }
        };
        tokio::time::timeout(Duration::from_secs(20), ends).await.expect("it waits");
    }
}

#[tokio::test]
async fn both_ways() {
    let connection = connect().await;
    let block = "DECLARE
                     PROCEDURE p(a IN OUT NUMBER, b IN OUT VARCHAR2, c OUT DATE, d IN NUMBER,
                                 e IN OUT RAW, f IN OUT TIMESTAMP) IS
                     BEGIN
                         a := a * d; b := b || b; c := DATE '2026-01-02';
                         e := NVL(e, HEXTORAW('AB')); f := f + INTERVAL '1' DAY;
                     END;
                 BEGIN p(:a, :b, :c, :d, :e, :f); END;";
    let at = DateTime {
        year: 2026,
        month: 1,
        day: 31,
        hour: 1,
        minute: 2,
        second: 3,
        nanosecond: 4000,
        zone: None,
    };
    for i in 1..4_i64 {
        let text = "é".repeat(100 * i as usize);
        let params = params! {
            a: Value::in_out(i),
            b: Value::in_out(&text),
            c: Value::out(OracleType::Date),
            d: 10,
            e: Value::in_out(Value::NullOf(OracleType::Raw)),
            f: Value::in_out(at),
        };
        let result = connection.execute(block, params).await.unwrap();
        assert_eq!(result.output::<i64>(0).unwrap(), i * 10);
        assert_eq!(result.output::<String>(1).unwrap(), text.repeat(2));
        assert_eq!(result.output::<DateTime>(2).unwrap().day, 2);
        assert_eq!(result.output::<Vec<u8>>(3).unwrap(), [0xab]);
        assert_eq!(result.output::<DateTime>(4).unwrap(), DateTime { month: 2, day: 1, ..at });
    }
    // One for each list of a batch.
    let double = "BEGIN :1 := :1 * 2; END;";
    let rows = (1..4).map(|i| (Value::in_out(i),));
    let result = connection.execute_batch(double, rows).await.unwrap();
    assert_eq!(result.returned::<i64>(0).unwrap(), [2, 4, 6]);
    let result = connection.execute(double, (Value::in_out(None::<i64>),)).await.unwrap();
    assert_eq!(result.output::<Option<String>>(0).unwrap(), None);

    for (sql, value, says) in [
        ("BEGIN :1 := :1 * 2; END;", Value::out(OracleType::Number), "read and filled"),
        ("DECLARE x NUMBER; BEGIN x := :1; END;", Value::in_out(1), "only read"),
        ("DECLARE x NUMBER; BEGIN x := :1; END;", Value::out(OracleType::Number), "is read by"),
        ("BEGIN :1 := 1; END;", Value::from(1), "is filled by"),
    ] {
        let error = connect().await.execute(sql, (value,)).await.unwrap_err().to_string();
        assert!(error.contains(says), "{sql}: {error}");
    }
    let sql = "SELECT :1 FROM dual";
    assert!(connection.execute(sql, (Value::in_out(1),)).await.is_err());
    connection.query(sql, (1,)).await.unwrap();
}

#[tokio::test]
async fn cursors() {
    let connection = connect().await;
    let cursor = || Value::out(OracleType::Cursor);
    let block = "BEGIN
                     OPEN :a FOR SELECT LEVEL AS id, 'n' || LEVEL AS name FROM dual
                         CONNECT BY LEVEL <= :n;
                     OPEN :b FOR SELECT TO_CLOB(RPAD('é', 3000, 'x')) AS body, 1 AS id FROM dual
                         CONNECT BY LEVEL <= 120;
                     OPEN :c FOR SELECT 1 AS id FROM dual WHERE 1 = 0;
                 END;";
    // More often than statements may be open, so they have to be closed.
    for round in 0..120 {
        let n = 1500 * i64::from(round % 30 == 0) + 1;
        let result = connection.execute(block, params![cursor(), n, cursor(), cursor()]).await;
        let result = result.unwrap_or_else(|e| panic!("round {round}: {e}"));
        let [a, b, c] = [0, 1, 2].map(|i| result.output::<Cursor>(i).unwrap());
        assert_eq!(a.columns()[1].name, "NAME");
        drop(result);
        if round % 30 != 0 {
            continue;
        }
        let again = a.clone();
        let (mut a, mut b, mut c) =
            (connection.fetch_cursor(a), connection.fetch_cursor(b), connection.fetch_cursor(c));
        assert!(c.next().await.unwrap().is_none());
        for i in 1..=n {
            let row = a.next().await.unwrap().unwrap();
            assert_eq!(row.read::<(i64, String)>().unwrap(), (i, format!("n{i}")));
            if i <= 120 {
                // Both at the same time.
                let row = b.next().await.unwrap().unwrap();
                let lob = row.get::<Lob>("body").unwrap();
                assert_eq!((lob.size(), row.get::<i64>("id").unwrap()), (Some(3000), 1));
                if i == 120 {
                    let text = connection.read_lob(&lob).await.unwrap();
                    assert_eq!(text.as_str().unwrap().chars().count(), 3000);
                }
            }
        }
        assert!(a.next().await.unwrap().is_none());
        assert!(b.next().await.unwrap().is_none());
        // The rows are gone.
        assert!(connection.fetch_cursor(again).next().await.is_err());
    }

    let inline = Connection::connect_with(common::config().inline_lobs(true)).await.unwrap();
    let result = inline.execute(block, params![cursor(), 1, cursor(), cursor()]).await.unwrap();
    let mut rows = inline.fetch_cursor(result.output::<Cursor>(1).unwrap());
    let long = rows.next().await.unwrap().unwrap().get::<String>("body").unwrap();
    assert_eq!(long.chars().count(), 3000);

    // With a NULL in it, which some servers don't expect.
    let nulls =
        "BEGIN OPEN :1 FOR SELECT CASE WHEN MOD(LEVEL, 3) = 0 THEN LEVEL END AS id, NULL AS a,
                     CAST(NULL AS DATE) AS b FROM dual CONNECT BY LEVEL <= 300; END;";
    let result = connection.execute(nulls, (cursor(),)).await.unwrap();
    let mut rows = connection.fetch_cursor(result.output::<Cursor>(0).unwrap());
    for i in 1..=300 {
        let row = rows.next().await.unwrap().unwrap();
        let expected = (i % 3 == 0).then_some(i);
        assert_eq!(
            row.read::<(Option<i64>, Option<String>, Option<DateTime>)>().unwrap(),
            (expected, None, None)
        );
    }
    assert!(rows.next().await.unwrap().is_none());

    // One that nobody opened, one from elsewhere, and one in a query.
    let result = connection.execute("BEGIN :1 := NULL; END;", (cursor(),)).await;
    if let Ok(result) = result {
        assert!(result.output::<Option<Cursor>>(0).unwrap().is_none());
    }
    let open = "BEGIN OPEN :1 FOR SELECT 1 FROM dual; END;";
    let result = connection.execute(open, (cursor(),)).await.unwrap();
    let elsewhere = inline.fetch_cursor(result.output::<Cursor>(0).unwrap()).next().await;
    assert!(elsewhere.is_err());
    let nested = connection.query("SELECT CURSOR(SELECT 1 FROM dual) AS c FROM dual", ()).await;
    assert!(nested.unwrap_err().to_string().contains("column C: the type CURSOR"));
    connection.query("SELECT 1 FROM dual", ()).await.unwrap();
}

#[tokio::test]
async fn commits_at_once() {
    with_table(connect().await, "id NUMBER PRIMARY KEY", async |connection, table| {
        let other = connect().await;
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let count = async || other.query_one(&sql, ()).await.unwrap().get::<i64>(0).unwrap();
        let insert = format!("INSERT INTO {table} VALUES (:1)");
        connection.execute(&insert, (0,)).await.unwrap();
        assert_eq!(count().await, 0);
        // The first time it is parsed, and afterwards it runs again in another way.
        for i in 1..5 {
            connection.execute_and_commit(&insert, (i,)).await.unwrap();
            assert!(!connection.in_transaction());
            assert_eq!(count().await, i + 1);
        }
        connection.execute(&insert, (5,)).await.unwrap();
        assert!(connection.in_transaction());
        // What fails commits nothing, neither what was there before nor what worked.
        let error = connection.execute_and_commit(&insert, (1,)).await.unwrap_err();
        assert_eq!(error.code(), Some(1));
        let rows = [(6,), (7,), (1,), (8,)];
        let Err(Error::Oracle(e)) = connection.execute_batch_and_commit(&insert, rows).await else {
            panic!("the third is there already");
        };
        assert_eq!(e.worked, 2);
        assert_eq!(count().await, 5);
        assert!(connection.in_transaction());
        connection.execute_batch_and_commit(&insert, [(9,), (10,)]).await.unwrap();
        assert_eq!(count().await, 10);
        let block = format!("BEGIN DELETE FROM {table} WHERE id = :1; :2 := SQL%ROWCOUNT; END;");
        let rows = [9, 10].map(|id| (id, Value::out(OracleType::Number)));
        let result = connection.execute_batch_and_commit(&block, rows).await.unwrap();
        assert_eq!(result.returned::<i64>(0).unwrap(), [1, 1]);
        assert_eq!(count().await, 8);
        assert!(connection.execute_and_commit(&sql, ()).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn how_much_of_a_list_worked() {
    let columns = "id NUMBER PRIMARY KEY, small NUMBER(3)";
    with_table(connect().await, columns, async |connection, table| {
        let list = |values: &[i64]| values.iter().map(|v| (*v,)).collect::<Vec<_>>();
        for (sql, values, worked, rows) in [
            ("INSERT INTO t VALUES (:1, 1)", &[1, 2, 1, 4, 5][..], 2, 2),
            ("INSERT INTO t VALUES (:1, 1)", &[1, 1], 1, 1),
            ("INSERT INTO t VALUES (1 / :1, 1)", &[0, 1], 0, 0),
            ("INSERT INTO t VALUES (:1, :1)", &[1, 2, 5000, 4], 2, 2),
            (
                "INSERT INTO t SELECT :1 * 10 + LEVEL, 1 FROM dual CONNECT BY LEVEL <= 3",
                &[1, 2, 1, 4],
                2,
                6,
            ),
            ("BEGIN INSERT INTO t VALUES (:1, 1); END;", &[1, 2, 1, 4], 2, 2),
            ("DELETE FROM t WHERE id = 1 / :1", &[1, 2, 0], 2, 0),
        ] {
            let sql = sql.replace(" t ", &format!(" {table} "));
            let Err(Error::Oracle(e)) = connection.execute_batch(&sql, list(values)).await else {
                panic!("one of them can't work: {sql}");
            };
            let count = connection.query_one(&format!("SELECT COUNT(*) FROM {table}"), ()).await;
            let count = count.unwrap().get::<u64>(0).unwrap();
            assert_eq!((e.worked, count), (worked, rows), "{sql}");
            if !sql.starts_with("BEGIN") {
                assert_eq!(e.rows_affected, rows, "{sql}");
            }
            connection.rollback().await.unwrap();
        }
        // It writes everything at once, or nothing.
        let sql = format!("INSERT /*+ APPEND_VALUES */ INTO {table} VALUES (:1, 1)");
        let error = connection.execute_batch(&sql, list(&[1, 2, 1, 4])).await.unwrap_err();
        assert_eq!(error.code(), Some(1));
        let Error::Oracle(e) = error else { panic!("it is from the server") };
        connection.rollback().await.unwrap();
        assert!(e.worked < 4, "{e:?}");
    })
    .await;
}

/// The same on every server, although only new ones take them in one trip.
#[tokio::test]
async fn pipelines() {
    let columns = "id NUMBER PRIMARY KEY, name VARCHAR2(4000), body CLOB";
    with_table(connect().await, columns, async |connection, table| {
        let other = connect().await;
        let count = format!("SELECT COUNT(*) FROM {table}");
        let saved = async || other.query_one(&count, ()).await.unwrap().get::<i64>(0).unwrap();
        let insert = format!("INSERT INTO {table} (id, name, body) VALUES (:1, :2, :3)");
        let select = format!("SELECT id, name, body FROM {table} WHERE id >= :1 ORDER BY id");
        let returning =
            format!("UPDATE {table} SET id = id + 1000 WHERE id = :id RETURNING id INTO :new");
        let block = format!("BEGIN DELETE FROM {table} WHERE id = :1; :2 := SQL%ROWCOUNT; END;");
        let quiet = format!("BEGIN UPDATE {table} SET name = 'n' WHERE id = :1; END;");
        let out = || Value::out(OracleType::Number);
        for round in 0..3_i64 {
            let base = round * 10_000;
            let mut pipeline = connection.pipeline();
            assert!(pipeline.run().await.unwrap().is_empty());
            pipeline
                .add(&insert, (base, "first", "é"))
                .add(&count, ())
                .add_batch(&insert, (1..=300).map(|id| (base + id, format!("n{id}"), "body")))
                .add(&select, (base,))
                .add(&select, (base + 250,))
                .add(&returning, params! { new: out(), id: base + 300 })
                .add(&block, (base + 299, out()))
                .add(&quiet, (base + 298,))
                .add(&insert, (base + 5000, "last", None::<&str>));
            let results = pipeline.run_and_commit().await.unwrap();
            assert!(!connection.in_transaction());
            let changed: Vec<_> = results.iter().map(|result| result.rows_affected).collect();
            assert_eq!(changed[..6], [1, 0, 300, 0, 0, 1]);
            assert_eq!(changed[8], 1);
            assert_eq!(results[1].rows[0].get::<i64>(0).unwrap(), round * 301 + 1);
            assert_eq!(results[5].output::<i64>(0).unwrap(), base + 1300);
            assert_eq!(results[6].output::<i64>(0).unwrap(), 1);
            assert_eq!(saved().await, (round + 1) * 301);
            // Rows that are left can be read later, and are what they were when the query ran.
            let mut results = results.into_iter().skip(3);
            for from in [0, 250] {
                let mut rows = results.next().unwrap().into_rows(&connection);
                for id in from..=300 {
                    let row = rows.next().await.unwrap().unwrap();
                    assert_eq!(row.get::<i64>(0).unwrap(), base + id);
                    let body = connection.read_lob(&row.get::<Lob>(2).unwrap()).await.unwrap();
                    assert_eq!(body.as_str(), Some(if id == 0 { "é" } else { "body" }));
                }
                assert!(rows.next().await.unwrap().is_none());
            }
        }

        // One that fails stops everything after it, and nothing is saved.
        let before = saved().await;
        for commits in [false, true] {
            let mut pipeline = connection.pipeline();
            pipeline
                .add(&insert, (-1, "a", "b"))
                .add("SELECT 1 FROM dual WHERE 1 = 0", ())
                .add_batch(&insert, [(-2, "a", "b"), (-1, "a", "b"), (-3, "a", "b")])
                .add(&insert, (-4, "a", "b"));
            let ended =
                if commits { pipeline.run_and_commit().await } else { pipeline.run().await };
            let PipelineError { at, error, results } = ended.unwrap_err();
            assert_eq!((at, error.code(), results.len()), (2, Some(1), 2));
            let Error::Oracle(e) = error else { panic!("it is from the server") };
            assert_eq!(e.worked, 1);
            assert!(connection.in_transaction());
            assert_eq!(saved().await, before);
            let own = connection.query_one(&count, ()).await.unwrap().get::<i64>(0).unwrap();
            assert_eq!(own, before + 2);
            connection.rollback().await.unwrap();
        }
        // What can't be sent is found before that, and the ones before it still run.
        let mut pipeline = connection.pipeline();
        pipeline.add(&insert, (-1, "a", "b")).add(&insert, (-2,)).add(&insert, (-3, "a", "b"));
        let error = pipeline.run().await.unwrap_err();
        assert_eq!((error.at, error.results.len()), (1, 1));
        assert!(error.to_string().starts_with("statement 2 of a pipeline: the statement has 3"));
        let own = connection.query_one(&count, ()).await.unwrap().get::<i64>(0).unwrap();
        assert_eq!(own, before + 1);
        connection.rollback().await.unwrap();

        // Many, long ones, and more statements than a server allows to be open.
        let long = "x".repeat(3000);
        let texts: Vec<_> = (0..700).map(|i| format!("SELECT {i}, :1 FROM dual")).collect();
        let mut pipeline = connection.pipeline();
        for (i, sql) in texts.iter().enumerate() {
            pipeline.add(sql, (&long[..i * 4],));
            pipeline.add(&insert, (-(i as i64) - 1, &long, "b"));
        }
        let results = pipeline.run().await.unwrap();
        assert_eq!(results.len(), 1400);
        for (i, result) in results.iter().step_by(2).enumerate() {
            let (id, text) = result.rows[0].read::<(usize, Option<String>)>().unwrap();
            assert_eq!((id, text.unwrap_or_default().len()), (i, i * 4));
        }
        connection.rollback().await.unwrap();

        // Answers that are larger than what fits on the way.
        let wide = "SELECT RPAD('x', 4000, 'y') FROM dual CONNECT BY LEVEL <= 100";
        let mut pipeline = connection.pipeline();
        for _ in 0..100 {
            pipeline.add(wide, ());
        }
        let results = pipeline.run().await.unwrap();
        assert!(results.iter().all(|result| result.rows.len() == 100));

        // The table changes between two runs, so the columns are others.
        let all = format!("SELECT * FROM {table} WHERE id = -1");
        connection.execute(&insert, (-1, "5", "b")).await.unwrap();
        for change in [
            "",
            "DROP COLUMN body",
            "MODIFY name VARCHAR2(100)",
            "ADD at DATE DEFAULT DATE '2026-01-02'",
        ] {
            if !change.is_empty() {
                connection.execute(&format!("ALTER TABLE {table} {change}"), ()).await.unwrap();
            }
            for _ in 0..2 {
                let mut pipeline = connection.pipeline();
                pipeline.add("SELECT 1 FROM dual", ()).add(&all, ()).add("SELECT 2 FROM dual", ());
                let results = pipeline.run().await.unwrap();
                assert_eq!(results[1].rows[0].get::<&str>("name").unwrap(), "5", "{change}");
                assert_eq!(results[2].rows[0].get::<i64>(0).unwrap(), 2);
            }
        }
    })
    .await;
}

/// The ways of `docs/old-servers.md`, which work everywhere.
#[tokio::test]
async fn sql_that_every_version_has() {
    with_table(connect().await, "id NUMBER, name VARCHAR2(80)", async |connection, table| {
        let numbers = format!("{table}_n");
        connection.execute(&format!("CREATE SEQUENCE {numbers}"), ()).await.unwrap();
        let insert =
            format!("INSERT INTO {table} VALUES ({numbers}.NEXTVAL, :1) RETURNING id INTO :2");
        let mut ids = Vec::new();
        for i in 0..100 {
            let params = (format!("n{i:03}"), Value::out(OracleType::Number));
            let result = connection.execute(&insert, params).await.unwrap();
            ids.push(result.output::<i64>(0).unwrap());
        }
        connection.commit().await.unwrap();
        let page = format!(
            "SELECT id, name FROM (
                 SELECT q.*, ROWNUM AS place FROM (
                     SELECT id, name FROM {table} ORDER BY name
                 ) q WHERE ROWNUM <= :last
             ) WHERE place > :skip"
        );
        let rows = connection.query_as::<(i64, String)>(&page, params! { skip: 40, last: 60 });
        let expected = (40..60).map(|i| (ids[i], format!("n{i:03}"))).collect::<Vec<_>>();
        assert_eq!(rows.await.unwrap(), expected);
        connection.execute(&format!("DROP SEQUENCE {numbers}"), ()).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn first_rows() {
    let sql = "SELECT LEVEL FROM dual CONNECT BY LEVEL <= 1000";
    for first in [1, 7, 1000, 5000] {
        let connection =
            Connection::connect_with(common::config().first_rows(first)).await.unwrap();
        for _ in 0..2 {
            let result = connection.execute(sql, ()).await.unwrap();
            assert_eq!(result.rows.len(), first.min(1000) as usize);
            assert_eq!(connection.query(sql, ()).await.unwrap().len(), 1000);
        }
    }
    // Unless it was told, the connection learns how many are worth asking for.
    let config: Config = std::env::var("ORACLE_THIN_URL").unwrap().parse().unwrap();
    let connection = Connection::connect_with(config).await.unwrap();
    let sql = "SELECT LEVEL, RPAD('x', :1, 'x') FROM dual CONNECT BY LEVEL <= :2";
    for (length, rows, expected) in [
        (1, 1000, 128),
        (1, 1000, 1000),
        // One that grew needs another trip again.
        (1, 1200, 1126),
        (1, 1200, 1200),
        (1, 3, 3),
        // Too much for one answer, so the number stays.
        (1000, 4000, 1351),
        (1, 1300, 1300),
    ] {
        let result = connection.execute(sql, (length, rows)).await.unwrap();
        assert_eq!((result.rows.len(), result.has_more_rows), (expected, expected < rows));
        let mut all = result.into_rows(&connection);
        let mut count = 0;
        while all.next().await.unwrap().is_some() {
            count += 1;
        }
        assert_eq!(count, rows);
    }
}

#[cfg(feature = "deadpool")]
#[tokio::test]
async fn pools() {
    use std::time::Duration;

    let columns = "id NUMBER";
    with_table(connect().await, columns, async |_, table| {
        let pool: Pool = common::config().pool(1);
        let sid = "SELECT SYS_CONTEXT('USERENV', 'SID') FROM dual";
        let insert = format!("INSERT INTO {table} VALUES (1)");
        let first = {
            let connection = pool.get().await.unwrap();
            connection.execute(&insert, ()).await.unwrap();
            connection.query_one(sid, ()).await.unwrap().get::<String>(0).unwrap()
        };
        {
            // The same one, without what wasn't saved.
            let connection = pool.get().await.unwrap();
            let again = connection.query_one(sid, ()).await.unwrap().get::<String>(0).unwrap();
            assert_eq!(first, again);
            let count = format!("SELECT COUNT(*) FROM {table}");
            let count = connection.query_one(&count, ()).await.unwrap();
            assert_eq!(count.get::<i64>(0).unwrap(), 0);
            let endless = "SELECT COUNT(*) FROM all_objects a, all_objects b, all_objects c";
            let call = connection.query(endless, ());
            assert!(tokio::time::timeout(Duration::from_millis(300), call).await.is_err());
        }
        // The one that was cancelled can be used again.
        let connection = pool.get().await.unwrap();
        let again = connection.query_one(sid, ()).await.unwrap().get::<String>(0).unwrap();
        assert_eq!(first, again);
        connection.execute("ALTER SESSION SET nls_date_format = 'YYYY'", ()).await.unwrap();
    })
    .await;
}

#[cfg(feature = "uuid")]
#[tokio::test]
async fn uuids() {
    with_table(connect().await, "id RAW(16)", async |connection, table| {
        let id = uuid::Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        connection.execute(&format!("INSERT INTO {table} VALUES (:1)"), (id,)).await.unwrap();
        let sql = format!("SELECT id, RAWTOHEX(id) FROM {table} WHERE id = :1");
        let row = connection.query_one(&sql, (id,)).await.unwrap();
        let text = id.simple().to_string().to_uppercase();
        assert_eq!(row.read::<(uuid::Uuid, String)>().unwrap(), (id, text));
    })
    .await;
}

#[cfg(feature = "json")]
#[tokio::test]
async fn json() {
    let connection = connect().await;
    let check = if common::lacks(&connection, [12, 1]) { "" } else { "CHECK (data IS JSON)" };
    with_table(connection, &format!("data CLOB {check}"), async |_, table| {
        let connection = Connection::connect_with(common::config().inline_lobs(true));
        let connection = connection.await.unwrap();
        let data = serde_json::json!({ "a": [1, 2.5, null], "é": "x" });
        let insert = format!("INSERT INTO {table} VALUES (:1)");
        connection.execute(&insert, (data.clone(),)).await.unwrap();
        let row = connection.query_one(&format!("SELECT data FROM {table}"), ()).await.unwrap();
        assert_eq!(row.get::<serde_json::Value>(0).unwrap(), data);
    })
    .await;
}

#[tokio::test]
async fn unusual_calls() {
    with_table(connect().await, "id NUMBER, name VARCHAR2(9)", async |connection, table| {
        // The shorter way to write `RETURNING`.
        let insert = format!("INSERT INTO {table} VALUES (1, 'a') RETURN id INTO :1");
        let result = connection.execute(&insert, (Value::out(OracleType::Number),)).await.unwrap();
        assert_eq!(result.returned::<i64>(0).unwrap(), [1]);

        let nothing: [(i64, &str); 0] = [];
        let insert = format!("INSERT INTO {table} VALUES (:1, :2)");
        assert!(connection.execute_batch(&insert, nothing).await.is_err());

        // A colon that isn't the start of a parameter.
        if connection.server_version()[0] >= 19 {
            let sql = format!(
                "SELECT JSON_OBJECT('id':id, name : name, 'given' : :1, 'more'::2) FROM {table}"
            );
            let json: String = connection.query_one(&sql, (5, "b")).await.unwrap().get(0).unwrap();
            assert_eq!(json, r#"{"id":1,"a":"a","given":5,"more":"b"}"#);
        }
    })
    .await;
}

#[tokio::test]
async fn national_columns() {
    let columns = "a VARCHAR2(5), b NVARCHAR2(5), c CHAR(5), d NCHAR(5), e CLOB, f NCLOB";
    for inline in [false, true] {
        let connection = Connection::connect_with(common::config().inline_lobs(inline)).await;
        with_table(connection.unwrap(), columns, async |connection, table| {
            let insert = format!("INSERT INTO {table} VALUES ('a', 'a', 'a', 'a', 'a', 'a')");
            connection.execute(&insert, ()).await.unwrap();
            // The second time, the statement is known already.
            for _ in 0..2 {
                let sql = format!("SELECT * FROM {table}");
                let row = connection.query_one(&sql, ()).await.unwrap();
                let national: Vec<_> = row.columns().iter().map(|c| c.national).collect();
                assert_eq!(national, [false, true, false, true, false, true]);
                let types: Vec<_> = row.columns().iter().map(|c| c.oracle_type).collect();
                assert_eq!([types[0], types[2], types[4]], [types[1], types[3], types[5]]);
            }
            connection.commit().await.unwrap();
        })
        .await;
    }
}
