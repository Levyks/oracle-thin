//! The programs on the home page of the website. A test runs them and keeps what they print in
//! `recorded`.

use oracle_thin::*;

// sample: read
// title: Read rows
// note: `query` returns every row, however many there are. `get` reads a value as the type you name, and never cuts anything off.
pub async fn read(connection: &Connection) -> Result<()> {
    let sql = "SELECT id, name, reading FROM meters WHERE site = :1 ORDER BY id";
    for row in connection.query(sql, ("north",)).await? {
        let id: i64 = row.get("id")?;
        let name: String = row.get("name")?;
        let reading: Option<Number> = row.get("reading")?;
        println!("{id}  {name:<10} {reading:?}");
    }
    Ok(())
}

// sample: write
// title: Insert a list
// note: All rows are sent in one trip, and committed in the same one.
pub async fn write(connection: &Connection) -> Result<()> {
    let insert = "INSERT INTO meters (id, name, site) VALUES (:1, :2, :3)";
    let meters = (100..5100).map(|id| (id, format!("meter {id}"), "east"));
    let result = connection.execute_batch_and_commit(insert, meters).await?;
    println!("{} rows were added", result.rows_affected);

    let sql = "SELECT COUNT(*), MAX(name) FROM meters WHERE site = 'east'";
    let (count, last): (i64, String) = connection.query_one(sql, ()).await?.read()?;
    println!("{count} are there, up to {last}");
    Ok(())
}

// sample: types
// title: Your own types
// note: Say once how a row becomes your type. Parameters can have names, in any order.
pub async fn types(connection: &Connection) -> Result<()> {
    struct Meter {
        name: String,
        reading: Option<f64>,
    }
    impl FromRow for Meter {
        fn from_row(row: &Row) -> Result<Self> {
            Ok(Meter { name: row.get("name")?, reading: row.get("reading")? })
        }
    }

    let sql = "SELECT name, reading FROM meters WHERE site = :site AND id < :id ORDER BY id";
    let meters: Vec<Meter> = connection.query_as(sql, params! { id: 100, site: "south" }).await?;
    for Meter { name, reading } in meters {
        println!("{name}: {reading:?}");
    }
    Ok(())
}

// sample: procedures
// title: Procedures
// note: `out` is a place that the block fills. `in_out` sends a value too.
pub async fn procedures(connection: &Connection) -> Result<()> {
    let block = "BEGIN add_reading(:id, :used, :total); END;";
    let params = params! {
        id: 1,
        used: Value::in_out(7.25),
        total: Value::out(OracleType::Number),
    };
    let result = connection.execute(block, params).await?;
    println!("rounded to {}", result.output::<f64>(0)?);
    println!("{} in all", result.output::<Number>(1)?);
    connection.rollback().await
}

// sample: cursors
// title: Cursors
// note: A `REF CURSOR` gives you its rows like any query, one after the other.
pub async fn cursors(connection: &Connection) -> Result<()> {
    let block =
        "BEGIN OPEN :1 FOR SELECT site, COUNT(*) FROM meters GROUP BY site ORDER BY 1; END;";
    let result = connection.execute(block, (Value::out(OracleType::Cursor),)).await?;
    let mut sites = connection.fetch_cursor(result.output::<Cursor>(0)?);
    while let Some(site) = sites.next().await? {
        let (name, count) = site.read::<(String, i64)>()?;
        println!("{name}: {count}");
    }
    Ok(())
}

// sample: errors
// title: Errors
// note: You get the place of a mistake, and which row of a list failed. The connection goes on after either.
pub async fn errors(connection: &Connection) -> Result<()> {
    if let Err(Error::Oracle(e)) = connection.query("SELECT nmae FROM meters", ()).await {
        println!("byte {:?}: {}", e.position, e.message);
    }
    let meters = [(8, "Attic"), (9, "Cellar"), (1, "Main hall")];
    let insert = "INSERT INTO meters (id, name) VALUES (:1, :2)";
    if let Err(Error::Oracle(e)) = connection.execute_batch(insert, meters).await {
        println!("{} rows worked, then ORA-{:05}", e.worked, e.code);
    }
    connection.rollback().await
}
