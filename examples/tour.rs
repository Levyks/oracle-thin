//! Creates a table, uses it, and drops it. The address of the database is its argument:
//!
//! `cargo run --example tour -- oracle://system:secret@localhost:1521/FREEPDB1`

use oracle_thin::{Connection, Error, Number, OracleType, Result, Value, params};

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args().nth(1);
    let url = url.ok_or_else(|| Error::Config("it needs the URL of a database".to_owned()))?;
    let connection = Connection::connect(&url).await?;
    let table = "CREATE TABLE oracle_thin_tour (
        id NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name VARCHAR2(80), price NUMBER(12, 2))";
    connection.execute(table, ()).await?;
    let result = tour(&connection).await;
    connection.execute("DROP TABLE oracle_thin_tour PURGE", ()).await?;
    result?;
    connection.close().await
}

async fn tour(connection: &Connection) -> Result<()> {
    let insert = "INSERT INTO oracle_thin_tour (name, price) VALUES (:1, :2) RETURNING id INTO :3";
    let price: Number = "12.50".parse()?;
    let result = connection.execute(insert, ("tea", price, Value::out(OracleType::Number))).await?;
    println!("tea is number {}", result.output::<i64>(0)?);

    let more = (1..=500).map(|n| (format!("cup {n}"), n));
    let insert = "INSERT INTO oracle_thin_tour (name, price) VALUES (:1, :2)";
    let result = connection.execute_batch(insert, more).await?;
    println!("{} cups were added in one trip", result.rows_affected);
    connection.commit().await?;

    let sql = "SELECT name, price FROM oracle_thin_tour WHERE price > :least ORDER BY id";
    let mut rows = connection.rows(sql, params! { least: 10 }).await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        if count < 3 {
            println!("{} costs {}", row.get::<String>("name")?, row.get::<Number>("price")?);
        }
        count += 1;
    }
    println!("and so on, {count} in all");

    match connection.query("SELECT nope FROM oracle_thin_tour", ()).await {
        Err(Error::Oracle(e)) => println!("a mistake at byte {:?}: {}", e.position, e.message),
        other => println!("this should fail: {other:?}"),
    }
    Ok(())
}
