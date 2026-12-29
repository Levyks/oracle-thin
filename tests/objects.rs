//! Objects, collections, vectors and the other things that are more than one value. Needs a
//! server, as `server.rs` does.

mod common;

use common::{config, connect, lacks, with_table, with_table_like};
use oracle_thin::*;

/// Runs a test with types of its own, whose names begin with what it is given.
async fn with_types(name: &str, types: &[&str], test: impl AsyncFnOnce(Connection, String)) {
    let connection = connect().await;
    let prefix = format!("thin_{}_{name}", std::process::id());
    let own = |sql: &str| sql.replace("P_", &format!("{prefix}_"));
    for ty in types {
        let made = connection.execute(&own(&format!("CREATE {ty}")), ()).await.unwrap();
        assert!(!made.compilation_errors, "{ty}");
    }
    let result = tokio::spawn(futures_util::future::ready(())).await;
    result.unwrap();
    let ran = std::panic::AssertUnwindSafe(test(connection, prefix.clone()));
    let ran = futures_util::FutureExt::catch_unwind(ran).await;
    let connection = connect().await;
    for ty in types.iter().rev() {
        let mut words = ty.split_whitespace();
        let what = words.next().unwrap();
        let force = if what == "TYPE" { " FORCE" } else { "" };
        let name = words.next().unwrap();
        connection.execute(&own(&format!("DROP {what} {name}{force}")), ()).await.unwrap();
    }
    ran.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

fn at() -> DateTime {
    DateTime {
        year: 2026,
        month: 5,
        day: 4,
        hour: 3,
        minute: 2,
        second: 1,
        nanosecond: 0,
        zone: None,
    }
}

#[tokio::test]
async fn every_kind_of_attribute() {
    let types = ["TYPE P_all AS OBJECT (
        n NUMBER, i INTEGER, f FLOAT, v VARCHAR2(4000), nv NVARCHAR2(100), c CHAR(3), r RAW(2000),
        d DATE, t TIMESTAMP(9), tz TIMESTAMP(9) WITH TIME ZONE, l TIMESTAMP WITH LOCAL TIME ZONE,
        ds INTERVAL DAY(5) TO SECOND(9), ym INTERVAL YEAR(4) TO MONTH, bf BINARY_FLOAT,
        bd BINARY_DOUBLE, cl CLOB, bl BLOB)"];
    with_types("all", &types, async |connection, prefix| {
        let ty = connection.object_type(&format!("{prefix}_all")).await.unwrap();
        assert!(ty.name().ends_with(&format!(".{prefix}_all").to_uppercase()), "{}", ty.name());
        assert_eq!(ty.attributes().count(), 17);
        let zoned = DateTime { nanosecond: 5, zone: Some(Zone::Offset(-210)), ..at() };
        let clob = connection.create_lob(&"é😀".into()).await.unwrap();
        let blob = connection.create_lob(&vec![1_u8, 2, 3].into()).await.unwrap();
        let long = "é".repeat(2000);
        let full = params! {
            n: "-1234567890.05".parse::<Number>().unwrap(),
            i: 7,
            f: "1.5".parse::<Number>().unwrap(),
            v: &long,
            nv: "aé€😀",
            c: "abc",
            r: vec![0_u8; 2000],
            d: at(),
            t: DateTime { nanosecond: 123_456_789, ..at() },
            tz: zoned,
            ds: Interval { days: -3, nanoseconds: -5_000_000_000 },
            ym: YearMonth { months: 14 },
            bf: -1.5,
            bd: 0.1,
            cl: clob,
            bl: blob,
        };
        let object = ty.object(full).unwrap();
        with_table(connect().await, &format!("id NUMBER, o {prefix}_all"), async |other, table| {
            let insert = format!("INSERT INTO {table} VALUES (:1, :2)");
            let empty = ty.object(Named::default()).unwrap();
            let rows: Vec<[Value; 2]> = vec![
                [1.into(), object.clone().into()],
                [2.into(), empty.into()],
                [3.into(), Value::NullObject(ty.clone())],
            ];
            connection.execute_batch(&insert, rows).await.unwrap();
            let sql = format!(
                "UPDATE {table} t SET t.o.l = TIMESTAMP '2026-01-02 03:04:05 +00:00' WHERE id = 1"
            );
            connection.execute(&sql, ()).await.unwrap();
            connection.commit().await.unwrap();

            // As the database sees them.
            let sql = format!(
                "SELECT TO_CHAR(t.o.n), t.o.i, t.o.nv, TO_CHAR(t.o.d, 'YYYY-MM-DD HH24:MI:SS'),
                     TO_CHAR(t.o.tz, 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM'), TO_CHAR(t.o.ds),
                     TO_CHAR(t.o.ym), LENGTH(t.o.v), t.o.cl
                 FROM {table} t WHERE id = 1"
            );
            let inline = Connection::connect_with(config().inline_lobs(true)).await.unwrap();
            let row = inline.query_one(&sql, ()).await.unwrap();
            let text = |column: usize| row.get::<String>(column).unwrap();
            assert_eq!(text(0).replace(',', "."), "-1234567890.05");
            assert_eq!((text(2), text(3)), ("aé€😀".to_owned(), "2026-05-04 03:02:01".to_owned()));
            assert_eq!(text(4), "2026-05-03 23:32:01.000000005 -03:30");
            assert_eq!(text(5), "-00003 00:00:05.000000000");
            assert_eq!((text(6), text(8)), ("+0001-02".to_owned(), "é😀".to_owned()));
            assert_eq!(row.get::<i64>(7).unwrap(), 2000);

            // One that never heard of the type.
            for (round, reader) in [&other, &inline, &other].into_iter().enumerate() {
                let sql = format!("SELECT o, id FROM {table} ORDER BY id");
                let rows = reader.query(&sql, ()).await.unwrap();
                assert_eq!(rows[0].columns()[0].type_name().unwrap(), ty.name(), "{round}");
                let o: &Object = rows[0].get("o").unwrap();
                assert_eq!(o.get::<Number>("n").unwrap().to_string(), "-1234567890.05");
                assert_eq!((o.get::<i64>("i").unwrap(), o.get::<f64>("F").unwrap()), (7, 1.5));
                assert_eq!(o.get::<&str>("v").unwrap(), long);
                assert_eq!(
                    (o.get::<&str>("nv").unwrap(), o.get::<&str>("c").unwrap()),
                    ("aé€😀", "abc")
                );
                assert_eq!(o.get::<&[u8]>("r").unwrap(), [0; 2000]);
                assert_eq!(o.get::<DateTime>("d").unwrap(), at());
                assert_eq!(o.get::<DateTime>("t").unwrap().nanosecond, 123_456_789);
                assert_eq!(o.get::<DateTime>("tz").unwrap(), zoned);
                let local: DateTime = o.get("l").unwrap();
                assert_eq!((local.day, local.hour, local.minute, local.second), (2, 3, 4, 5));
                assert_eq!(o.get::<Interval>("ds").unwrap().days, -3);
                assert_eq!(o.get::<YearMonth>("ym").unwrap().months, 14);
                assert_eq!((o.get::<f64>("bf").unwrap(), o.get::<f64>("bd").unwrap()), (-1.5, 0.1));
                let clob: Lob = o.get("cl").unwrap();
                assert_eq!(clob.size(), None);
                assert_eq!(reader.lob_size(&clob).await.unwrap(), 3);
                assert_eq!(reader.read_lob(&clob).await.unwrap().as_str(), Some("é😀"));
                let blob = reader.read_lob(&o.get::<Lob>("bl").unwrap()).await.unwrap();
                assert!(matches!(blob, Value::Bytes(bytes) if bytes == [1, 2, 3]));
                let empty: Object = rows[1].get("o").unwrap();
                for name in ty.attributes() {
                    assert!(empty.get::<Value>(name).unwrap().is_null(), "{name}");
                }
                assert!(rows[2].get::<Option<Object>>("o").unwrap().is_none());
                assert!(o.get::<i64>("nope").is_err() && o.get::<i64>("v").is_err());
            }
        })
        .await;

        for (name, value) in [
            ("n", Value::from("7")),
            ("i", 1.5.into()),
            ("d", Value::Timestamp(DateTime { nanosecond: 1, ..at() })),
            ("tz", at().into()),
            ("v", vec![1_u8].into()),
            ("cl", "text".into()),
            ("nope", 1.into()),
        ] {
            assert!(ty.object([(name, value)].into_iter().collect()).is_err(), "{name}");
        }
        assert!(ty.list([1]).is_err() && ty.map([(1, 1)]).is_err());
        assert!(connection.object_type("nobody.nothing").await.is_err());
        connection.ping().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn types_in_types() {
    let types = [
        "TYPE P_place AS OBJECT (street VARCHAR2(80), number_ NUMBER)",
        "TYPE P_shape AS OBJECT (area NUMBER) NOT FINAL",
        "TYPE P_box UNDER P_shape (depth NUMBER, label VARCHAR2(9))",
        "TYPE P_shapes AS TABLE OF P_shape",
        "TYPE P_holder AS OBJECT (first NUMBER, one P_shape, many P_shapes, last NUMBER)",
        "TYPE P_phones AS VARRAY(300) OF VARCHAR2(20)",
        "TYPE P_places AS TABLE OF P_place",
        "TYPE P_grid AS TABLE OF P_phones",
        "TYPE P_person AS OBJECT (name VARCHAR2(80), home P_place, phones P_phones, more P_places, last NUMBER)",
    ];
    with_types("in", &types, async |connection, prefix| {
        let person = connection.object_type(&format!("{prefix}_person")).await.unwrap();
        let place = person.attribute_type("home").unwrap();
        let (phones, places) =
            (person.attribute_type("phones").unwrap(), person.attribute_type("more").unwrap());
        assert_eq!(places.item_type(), Some(place));
        assert!(person.attribute_type("name").is_none());
        let home =
            |number: i64| place.object(params! { street: "Main St", number_: number }).unwrap();
        // More than fit in a short length.
        let many: Vec<String> = (0..300).map(|n| format!("+1 555 {n}")).collect();
        let full = person
            .object(params! {
                name: "Ann",
                home: home(7),
                phones: phones.list(&many).unwrap(),
                more: places.list([home(8), home(9)]).unwrap(),
                last: 1,
            })
            .unwrap();
        let half = person
            .object(params! { name: "Bob", phones: phones.list([None::<&str>]).unwrap(), last: 2 })
            .unwrap();
        let none = places.list(Vec::<Value>::new()).unwrap();
        let empty = person.object(params! { more: none, last: 3 }).unwrap();

        let table =
            format!("(id NUMBER, p {prefix}_person) NESTED TABLE p.more STORE AS {prefix}_s");
        with_table_like(connect().await, &table, async |other, table| {
            let insert = format!("INSERT INTO {table} VALUES (:1, :2)");
            let rows = [(1, full.clone()), (2, half), (3, empty)];
            connection.execute_batch_and_commit(&insert, rows).await.unwrap();
            let sql = format!("SELECT p FROM {table} ORDER BY id");
            let rows = other.query_as::<(Object,)>(&sql, ()).await.unwrap();
            let [(ann,), (bob,), (empty,)] = &rows[..] else { panic!("three were added") };
            assert_eq!(ann.get::<&Object>("home").unwrap().get::<i64>("number_").unwrap(), 7);
            assert_eq!(ann.get::<&Object>("phones").unwrap().items::<String>().unwrap(), many);
            let more = ann.get::<&Object>("more").unwrap().items::<&Object>().unwrap();
            let numbers: Vec<_> = more.iter().map(|p| p.get::<i64>("number_").unwrap()).collect();
            assert_eq!(numbers, [8, 9]);
            assert!(bob.get::<Option<&Object>>("home").unwrap().is_none());
            assert!(bob.get::<Option<&Object>>("more").unwrap().is_none());
            let phones = bob.get::<&Object>("phones").unwrap();
            assert_eq!(phones.items::<Option<String>>().unwrap(), [None]);
            assert!(phones.items::<String>().is_err() && phones.get::<String>("name").is_err());
            assert!(empty.get::<&Object>("more").unwrap().items::<&Object>().unwrap().is_empty());
            for (person, last) in [(ann, 1), (bob, 2), (empty, 3)] {
                assert_eq!(person.get::<i64>("last").unwrap(), last);
            }

            // As parts of a query, and without a table.
            let numbers = connection.object_type("sys.odcinumberlist").await.unwrap();
            let sql = format!("SELECT id FROM {table} WHERE id IN (SELECT column_value FROM TABLE(:1)) ORDER BY id");
            let ids = numbers.list([3_i64, 1, 77]).unwrap();
            let found = connection.query_as::<(i64,)>(&sql, (ids,)).await.unwrap();
            assert_eq!(found, [(1,), (3,)]);
            let sql = "SELECT COUNT(*) FROM TABLE(:1) WHERE column_value LIKE '%5'";
            let list = person.attribute_type("phones").unwrap().list(&many).unwrap();
            let count = connection.query_one(sql, (list,)).await.unwrap();
            assert_eq!(count.get::<i64>(0).unwrap(), 30);
            let sql = format!(
                "SELECT {prefix}_grid({prefix}_phones('a', 'b'), NULL, {prefix}_phones()) FROM dual"
            );
            let grid: Object = other.query_one(&sql, ()).await.unwrap().get(0).unwrap();
            let rows = grid.items::<Option<&Object>>().unwrap();
            assert_eq!(rows[0].unwrap().items::<&str>().unwrap(), ["a", "b"]);
            assert!(rows[1].is_none() && rows[2].unwrap().items::<&str>().unwrap().is_empty());

            // One of a subtype has more than its column says.
            let sql = format!(
                "SELECT CASE LEVEL WHEN 1 THEN {prefix}_shape(5)
                     ELSE TREAT({prefix}_box(5, 7, 'x') AS {prefix}_shape) END AS o
                 FROM dual CONNECT BY LEVEL <= 2"
            );
            let shapes = other.query_as::<(Object,)>(&sql, ()).await.unwrap();
            assert!(shapes[0].0.get::<i64>("depth").is_err());
            assert_eq!(shapes[1].0.get::<i64>("area").unwrap(), 5);
            assert_eq!(shapes[1].0.get::<i64>("depth").unwrap(), 7);
            assert_eq!(shapes[1].0.get::<&str>("label").unwrap(), "x");
            // And as a part of others, both ways.
            let sql = format!(
                "SELECT {prefix}_holder(1, :1, {prefix}_shapes(:2, :1, NULL), 2) FROM dual"
            );
            let (plain, boxed) = (shapes[0].0.clone(), shapes[1].0.clone());
            let holder: Object =
                other.query_one(&sql, (plain, boxed)).await.unwrap().get(0).unwrap();
            for round in 0..2 {
                let holder = if round == 0 {
                    holder.clone()
                } else {
                    let block = "BEGIN :1 := :2; END;";
                    let params = (Value::OutObject(holder.ty().clone()), holder.clone());
                    other.execute(block, params).await.unwrap().output::<Object>(0).unwrap()
                };
                assert!(holder.get::<&Object>("one").unwrap().get::<i64>("depth").is_err());
                assert_eq!(holder.get::<i64>("last").unwrap(), 2);
                let all = holder.get::<&Object>("many").unwrap();
                let all = all.items::<Option<&Object>>().unwrap();
                assert_eq!(all[0].unwrap().get::<&str>("label").unwrap(), "x");
                assert_eq!(all[1].unwrap().get::<i64>("area").unwrap(), 5);
                assert!(all[2].is_none());
            }
            let ty = holder.ty();
            let none = ty.object(params! { first: 1, last: 2 }).unwrap();
            let result =
                other.execute("BEGIN :1 := :2; END;", (Value::OutObject(ty.clone()), none));
            let none = result.await.unwrap().output::<Object>(0).unwrap();
            assert!(none.get::<Option<&Object>>("one").unwrap().is_none());
            assert_eq!(none.get::<i64>("last").unwrap(), 2);
        })
        .await;

        // Stored in a table of their own, where the wrong kind of NULL makes a server hang.
        let holder = connection.object_type(&format!("{prefix}_holder")).await.unwrap();
        let (shape, shapes) = (holder.attribute_type("one"), holder.attribute_type("many"));
        let boxed = connection.object_type(&format!("{prefix}_box")).await.unwrap();
        let area = |n: i64| shape.unwrap().object(params! { area: n }).unwrap();
        let boxed = boxed.object(params! { area: 7, depth: 8 }).unwrap();
        let many = shapes.unwrap().list([area(1), boxed.clone()]).unwrap();
        let table = format!("(id NUMBER, h {prefix}_holder) NESTED TABLE h.many STORE AS {prefix}_h");
        with_table_like(connect().await, &table, async |_, table| {
            let rows = [
                (1, holder.object(params! { last: 1 }).unwrap()),
                (2, holder.object(params! { one: boxed, many: many, last: 2 }).unwrap()),
            ];
            let insert = format!("INSERT INTO {table} VALUES (:1, :2)");
            for row in rows.clone() {
                let insert = connection.execute(&insert, row);
                let limit = std::time::Duration::from_secs(20);
                tokio::time::timeout(limit, insert).await.expect("it hangs").unwrap();
            }
            connection.execute_batch_and_commit(&insert, rows).await.unwrap();
            let sql = format!("SELECT h FROM {table} ORDER BY id");
            let rows = connection.query_as::<(Object,)>(&sql, ()).await.unwrap();
            assert_eq!(rows.len(), 4);
            for (none,) in &rows[..2] {
                assert!(none.get::<Option<&Object>>("many").unwrap().is_none());
                assert_eq!(none.get::<i64>("last").unwrap(), 1);
            }
            for (full,) in &rows[2..] {
                let many = full.get::<&Object>("many").unwrap().items::<&Object>().unwrap();
                let areas: Vec<i64> = many.iter().map(|o| o.get("area").unwrap()).collect();
                assert_eq!((areas, full.get::<i64>("last").unwrap()), (vec![1, 7], 2));
                assert_eq!(many[1].get::<i64>("depth").unwrap(), 8);
            }
        })
        .await;

        // Both ways through a block, and out of a statement.
        let block = &format!(
            "DECLARE p {prefix}_person := :1;
             BEGIN p.name := UPPER(p.name); :1 := p; :2 := p.home; :3 := NULL; END;"
        );
        let params = (
            Value::in_out(full),
            Value::OutObject(place.clone()),
            Value::OutObject(person.clone()),
        );
        let result = connection.execute(block, params).await.unwrap();
        assert_eq!(result.output::<Object>(0).unwrap().get::<&str>("name").unwrap(), "ANN");
        assert_eq!(result.output::<Object>(1).unwrap().get::<i64>("number_").unwrap(), 7);
        assert!(result.output::<Option<Object>>(2).unwrap().is_none());
        assert!(place.object(params! { street: 1 }).is_err());
        assert!(
            phones.list([1]).is_err()
                && person.object(params! { home: phones.list(["x"]).unwrap() }).is_err()
        );

        // A type that changes is asked for again.
        let sql = format!("SELECT {prefix}_place('x', 1) FROM dual");
        connection.query_one(&sql, ()).await.unwrap();
        connection
            .execute(
                &format!("ALTER TYPE {prefix}_place ADD ATTRIBUTE (zip VARCHAR2(9)) CASCADE"),
                (),
            )
            .await
            .unwrap();
        let connection = connect().await;
        let sql = format!("SELECT {prefix}_place('x', 1, 'z') FROM dual");
        let place: Object = connection.query_one(&sql, ()).await.unwrap().get(0).unwrap();
        assert_eq!(place.get::<&str>("zip").unwrap(), "z");
    })
    .await;
}

/// Records and collections with keys are only in PL/SQL, whose types can be used since 12.1.
#[tokio::test]
async fn types_of_packages() {
    if lacks(&connect().await, [12, 1]) {
        return;
    }
    let types = ["PACKAGE P_pack AS
        TYPE line IS RECORD (name VARCHAR2(20), amount PLS_INTEGER, paid BOOLEAN, day DATE);
        TYPE lines IS TABLE OF line INDEX BY PLS_INTEGER;
        TYPE names IS TABLE OF VARCHAR2(20) INDEX BY BINARY_INTEGER;
        TYPE list IS TABLE OF NUMBER;
    END;"];
    with_types("pk", &types, async |connection, prefix| {
        let of = async |name: &str| connection.object_type(&format!("{prefix}_pack.{name}")).await.unwrap();
        let (lines, names, list) = (of("lines").await, of("names").await, of("list").await);
        let line = lines.item_type().unwrap();
        let tea = line.object(params! { name: "tea", amount: -3, paid: true, day: at() }).unwrap();
        let block = format!(
            "DECLARE all_ {prefix}_pack.lines := :1; k PLS_INTEGER := all_.FIRST; n {prefix}_pack.names;
             BEGIN
                 WHILE k IS NOT NULL LOOP
                     n(k * 2) := all_(k).name || all_(k).amount || CASE WHEN all_(k).paid THEN 'y' ELSE 'n' END;
                     all_(k).amount := k; all_(k).paid := NOT all_(k).paid;
                     k := all_.NEXT(k);
                 END LOOP;
                 :1 := all_; :2 := n; :3 := {prefix}_pack.list(1, NULL, 3);
             END;"
        );
        let map = lines.map([(-5, tea.clone()), (100_000, tea)]).unwrap();
        let params = (Value::in_out(map), Value::OutObject(names.clone()), Value::OutObject(list));
        let result = connection.execute(&block, params).await.unwrap();
        let back = result.output::<Object>(0).unwrap();
        let entries = back.entries::<&Object>().unwrap();
        assert_eq!([entries[0].0, entries[1].0], [-5, 100_000]);
        assert_eq!(entries[1].1.get::<i64>("amount").unwrap(), 100_000);
        assert!(!entries[1].1.get::<bool>("paid").unwrap());
        assert_eq!(entries[1].1.get::<DateTime>("day").unwrap(), at());
        let found = result.output::<Object>(1).unwrap();
        let expected = [(-10, "tea-3y".to_owned()), (200_000, "tea-3y".to_owned())];
        assert_eq!(found.entries::<String>().unwrap(), expected);
        let list = result.output::<Object>(2).unwrap();
        assert_eq!(list.items::<Option<i64>>().unwrap(), [Some(1), None, Some(3)]);
        assert!(list.entries::<i64>().is_err() && names.list(["x"]).is_err());
    })
    .await;
}

#[tokio::test]
async fn vectors() {
    if lacks(&connect().await, [23, 4]) || common::is_older() {
        return;
    }
    let columns = "(id NUMBER, a VECTOR(3, FLOAT32), b VECTOR(*, FLOAT64), c VECTOR(*, INT8), d VECTOR(16, BINARY), e VECTOR) TABLESPACE users";
    with_table_like(connect().await, columns, async |connection, table| {
        let insert = format!("INSERT INTO {table} VALUES (:1, :2, :3, :4, :5, :6)");
        let long: Vec<f64> = (0..20_000).map(|n| f64::from(n) / 8.0).collect();
        let row = |id: i64| {
            (
                id,
                vec![1.5_f32, -0.25, id as f32],
                &long[..5000 * id as usize],
                vec![-128_i8, 127],
                Vector::Binary(vec![1, 128]),
                None::<Vector>,
            )
        };
        connection.execute_batch(&insert, [row(1), row(2), row(4)]).await.unwrap();
        for _ in 0..2 {
            let sql = format!("SELECT a, b, c, d, e, id, VECTOR_DISTANCE(a, :1, EUCLIDEAN) AS far FROM {table} ORDER BY id");
            let rows = connection.query(&sql, (&[1.5_f32, -0.25, 1.0][..],)).await.unwrap();
            for (row, id) in rows.iter().zip([1_usize, 2, 4]) {
                assert_eq!(row.get::<Vec<f32>>("a").unwrap(), [1.5, -0.25, id as f32]);
                assert_eq!(row.get::<Vec<f64>>("b").unwrap(), long[..5000 * id]);
                assert_eq!(row.get::<Vec<i8>>("c").unwrap(), [-128, 127]);
                assert_eq!(row.get::<Vector>("d").unwrap(), Vector::Binary(vec![1, 128]));
                assert_eq!(row.get::<Option<Vec<f32>>>("e").unwrap(), None);
                assert_eq!(row.get::<f64>("far").unwrap(), id as f64 - 1.0);
                assert_eq!(row.get::<Vec<f64>>("a").unwrap()[0], 1.5);
                assert!(row.get::<Vec<i8>>("a").is_err());
            }
            assert_eq!(rows.len(), 3);
        }
        let block = format!("BEGIN SELECT b INTO :1 FROM {table} WHERE id = 1; END;");
        let result = connection.execute(&block, (Value::out(OracleType::Vector),)).await.unwrap();
        assert_eq!(result.output::<Vec<f64>>(0).unwrap(), long[..5000]);
    })
    .await;
    with_table_like(
        connect().await,
        "(a VECTOR(1000, FLOAT32, SPARSE)) TABLESPACE users",
        async |connection, table| {
            let sparse = Vector::Sparse {
                dimensions: 1000,
                places: vec![0, 999],
                values: Box::new(Vector::Float32(vec![2.5, -1.0])),
            };
            let insert = format!("INSERT INTO {table} VALUES (:1)");
            connection.execute(&insert, (sparse.clone(),)).await.unwrap();
            let row = connection.query_one(&format!("SELECT a FROM {table}"), ()).await.unwrap();
            assert_eq!(row.get::<Vector>(0).unwrap(), sparse);
            assert_eq!(row.get::<Vec<f32>>(0).unwrap()[999], -1.0);
        },
    )
    .await;
}

#[tokio::test]
async fn parts_of_lobs() {
    with_table(connect().await, "id NUMBER, a CLOB, b BLOB", async |connection, table| {
        let insert = format!("INSERT INTO {table} VALUES (1, :1, :2)");
        connection.execute(&insert, ("aé€😀z", vec![1_u8, 2, 3, 4])).await.unwrap();
        let sql = format!("SELECT a, b FROM {table} FOR UPDATE");
        let row = connection.query_one(&sql, ()).await.unwrap();
        let (mut a, mut b) = row.read::<(Lob, Lob)>().unwrap();
        let text = async |lob: &Lob, from, amount| {
            let part = connection.read_lob_part(lob, from, amount).await.unwrap();
            part.as_str().unwrap().to_owned()
        };
        assert_eq!(a.size(), Some(6));
        assert_eq!(
            [text(&a, 1, 2).await, text(&a, 3, 2).await, text(&a, 0, 0).await],
            ["é€", "😀", ""]
        );
        assert_eq!(connection.write_lob(&mut a, 1, "XY😀").await.unwrap(), 4);
        assert_eq!(text(&a, 0, 100).await, "aXY😀z");
        // At its end, and much of it.
        let long = "é😀".repeat(100_000);
        let end = a.size().unwrap();
        assert_eq!(connection.write_lob(&mut a, end, &long).await.unwrap(), 300_000);
        assert_eq!((a.size(), connection.lob_size(&a).await.unwrap()), (Some(300_006), 300_006));
        assert_eq!(text(&a, 5, 4).await, "zé😀");
        connection.trim_lob(&mut a, 3).await.unwrap();
        connection.write_lob(&mut b, 2, vec![9_u8]).await.unwrap();
        assert!(connection.write_lob(&mut b, 0, "text").await.is_err());
        connection.commit().await.unwrap();
        let sql = format!("SELECT a, RAWTOHEX(DBMS_LOB.SUBSTR(b, 10, 1)) FROM {table}");
        let inline = Connection::connect_with(config().inline_lobs(true)).await.unwrap();
        let row = inline.query_one(&sql, ()).await.unwrap();
        assert_eq!(
            row.read::<(String, String)>().unwrap(),
            ("aXY".to_owned(), "01020904".to_owned())
        );
        assert_eq!(connection.lob_size(&b).await.unwrap(), 4);
    })
    .await;
}

#[tokio::test]
async fn files() {
    let connection = connect().await;
    let name = format!("THIN_{}", std::process::id());
    connection.execute(&format!("CREATE DIRECTORY {name} AS '/etc'"), ()).await.unwrap();
    let test = async {
        let sql = format!(
            "SELECT BFILENAME('{name}', 'passwd'), BFILENAME('{name}', 'no'), BFILENAME(NULL, NULL) FROM dual"
        );
        for inline in [false, true] {
            let connection = Connection::connect_with(config().inline_lobs(inline)).await?;
            let row = connection.query_one(&sql, ()).await?;
            let (there, missing) = (row.get::<Lob>(0)?, row.get::<Lob>(1)?);
            assert_eq!((there.ty(), there.size()), (OracleType::Bfile, None));
            assert!(connection.file_exists(&there).await?);
            assert!(!connection.file_exists(&missing).await?);
            let Value::Bytes(all) = connection.read_lob(&there).await? else { panic!("bytes") };
            assert_eq!(connection.lob_size(&there).await?, all.len() as u64);
            assert!(all.starts_with(b"root:"));
            let part = connection.read_lob_part(&there, 1, 3).await?;
            assert!(matches!(part, Value::Bytes(bytes) if bytes == b"oot"));
            assert!(connection.read_lob(&missing).await.is_err());
            connection.ping().await?;
        }
        Ok::<_, Error>(())
    };
    let result = test.await;
    connection.execute(&format!("DROP DIRECTORY {name}"), ()).await.unwrap();
    result.unwrap();
}

#[tokio::test]
async fn addresses_and_xml() {
    let table = "(id VARCHAR2(40) PRIMARY KEY) ORGANIZATION INDEX";
    with_table_like(connect().await, table, async |connection, table| {
        for length in 1..8 {
            let insert = format!("INSERT INTO {table} (id) VALUES (:1)");
            connection.execute(&insert, ("x".repeat(length),)).await.unwrap();
        }
        let sql = format!("SELECT ROWID, id FROM {table} ORDER BY id");
        let rows = connection.query_as::<(String, String)>(&sql, ()).await.unwrap();
        // The length of the key, the key, and an end, in the letters of base 64.
        for ((address, _), end) in rows.iter().zip(["BeP4", "CeHj+", "DeHh4/g", "EeHh4eP4"]) {
            assert!(address.starts_with('*') && address.ends_with(end), "{address}");
        }
        assert_eq!(rows.len(), 7);
    })
    .await;
    let connection = connect().await;
    let sql = "SELECT CAST(ROWID AS UROWID), ROWID, CAST(NULL AS UROWID) FROM dual";
    let row = connection.query_one(sql, ()).await.unwrap();
    let (urowid, rowid, none) = row.read::<(String, String, Option<String>)>().unwrap();
    assert_eq!((urowid, none), (rowid, None));

    with_table_like(
        connect().await,
        "(id NUMBER, x XMLTYPE) TABLESPACE users",
        async |connection, table| {
            let long = format!("<a>{}</a>", "é".repeat(50_000));
            for (id, xml) in [(1, "<a>é</a>"), (2, &long)] {
                let lob = connection.create_lob(&xml.into()).await.unwrap();
                let insert = format!("INSERT INTO {table} VALUES (:1, XMLTYPE(:2))");
                connection.execute(&insert, (id, lob)).await.unwrap();
            }
            connection.execute(&format!("INSERT INTO {table} (id) VALUES (3)"), ()).await.unwrap();
            let sql = format!("SELECT x, id FROM {table} ORDER BY id");
            let rows = connection.query_as::<(Option<String>, i64)>(&sql, ()).await.unwrap();
            assert!(rows[0].0.as_ref().unwrap().contains("<a>é</a>"), "{:?}", rows[0]);
            assert!(rows[1].0.as_ref().unwrap().contains(&long));
            assert_eq!(rows[2], (None, 3));
        },
    )
    .await;
}

#[tokio::test]
async fn notes_about_columns() {
    let connection = connect().await;
    if lacks(&connection, [23, 0]) || common::is_older() {
        return;
    }
    let domain = format!("THIN_{}_D", std::process::id());
    connection.execute(&format!("CREATE DOMAIN {domain} AS NUMBER"), ()).await.unwrap();
    let columns = format!("(a NUMBER DOMAIN {domain} ANNOTATIONS (unit 'kWh', hidden), b DATE)");
    with_table_like(connect().await, &columns, async |connection, table| {
        let rows = connection.rows(&format!("SELECT a, b FROM {table}"), ()).await.unwrap();
        let [a, b] = rows.columns() else { panic!("there are two") };
        assert!(a.domain.as_ref().unwrap().ends_with(&domain), "{a:?}");
        let notes = [("UNIT", "kWh"), ("HIDDEN", "")].map(|(n, v)| (n.to_owned(), v.to_owned()));
        assert_eq!(a.annotations, notes);
        assert!(b.domain.is_none() && b.annotations.is_empty());
    })
    .await;
    connection.execute(&format!("DROP DOMAIN {domain}"), ()).await.unwrap();
}
