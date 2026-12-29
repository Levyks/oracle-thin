//! Creates a table, uses it, and drops it. The address, user and password are arguments:
//!
//! `cargo run --example tour -- localhost:1521/FREEPDB1 system secret`

use oracle_thin::{Connection, Error, Number, OracleType, Result, Value, params};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [address, user, password] = &args[..] else {
        return Err(Error::Config("it needs an address, a user and a password".to_owned()));
    };
    let connection = Connection::connect(address, user, password).await?;
    let table = "CREATE TABLE oracle_thin_tour (
        id NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name VARCHAR2(80), price NUMBER(12, 2))";
    connection.execute(table, &[]).await?;
    let result = tour(&connection).await;
    connection.execute("DROP TABLE oracle_thin_tour PURGE", &[]).await?;
    result?;
    connection.close().await
}

async fn tour(connection: &Connection) -> Result<()> {
    let insert = "INSERT INTO oracle_thin_tour (name, price) VALUES (:1, :2) RETURNING id INTO :3";
    let price: Number = "12.50".parse()?;
    let id = Value::Out(OracleType::Number, 22);
    let result = connection.execute(insert, params!["tea", price, id]).await?;
    println!("tea is number {:?}", result.outputs[0][0]);

    let more: Vec<_> =
        (1..=500).map(|n| params![format!("cup {n}"), Number::from(n)].to_vec()).collect();
    let insert = "INSERT INTO oracle_thin_tour (name, price) VALUES (:1, :2)";
    let result = connection.execute_batch(insert, &more).await?;
    println!("{} cups were added in one trip", result.rows_affected);
    connection.commit().await?;

    let sql = "SELECT name, price FROM oracle_thin_tour WHERE price > :1 ORDER BY id";
    let mut rows = connection.rows(sql, params![10]).await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        if count < 3 {
            println!("{} costs {}", row.get::<String>("name")?, row.get::<Number>("price")?);
        }
        count += 1;
    }
    println!("and so on, {count} in all");

    match connection.query("SELECT nope FROM oracle_thin_tour", &[]).await {
        Err(Error::Oracle(e)) => println!("a mistake at byte {:?}: {}", e.position, e.message),
        other => println!("this should fail: {other:?}"),
    }
    Ok(())
}
