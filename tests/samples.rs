//! Runs the programs on the website, and compares what they print with `docs/recorded`. To record
//! them again, set `RECORD=1`.

mod common;

use std::cell::RefCell;
use std::path::Path;

use oracle_thin::*;

thread_local!(static PRINTED: RefCell<String> = const { RefCell::new(String::new()) });

/// Keeps what the samples print.
macro_rules! println {
    ($($part:tt)*) => {{
        // A closure could not have a `?` in it.
        let line = format!($($part)*) + "\n";
        crate::PRINTED.with_borrow_mut(|printed| printed.push_str(&line));
    }};
}

#[path = "../docs/samples.rs"]
mod samples;

const SCHEMA: [&str; 4] = [
    "CREATE TABLE meters (id NUMBER PRIMARY KEY, name VARCHAR2(80), site VARCHAR2(20), reading NUMBER)",
    "INSERT INTO meters VALUES (1, 'Main hall', 'north', 1234567890123456789.25)",
    "CREATE PROCEDURE add_reading(meter NUMBER, used IN OUT NUMBER, total OUT NUMBER) IS
     BEGIN
         used := ROUND(used, 1);
         UPDATE meters SET reading = reading + used WHERE id = meter RETURNING reading INTO total;
     END;",
    "INSERT INTO meters SELECT 2, 'Kitchen', 'north', NULL FROM dual
     UNION ALL SELECT 3, 'Garage', 'south', 0.1 FROM dual
     UNION ALL SELECT 4, 'Garden', 'south', NULL FROM dual",
];

#[tokio::test]
async fn samples_print_what_was_recorded() {
    let admin = common::connect().await;
    let user = format!("thin_samples_{}", std::process::id());
    let password = "Thin_samples_1";
    for sql in [
        format!(
            "CREATE USER {user} IDENTIFIED BY {password}
             DEFAULT TABLESPACE users QUOTA UNLIMITED ON users"
        ),
        format!("GRANT CREATE SESSION, CREATE TABLE, CREATE PROCEDURE TO {user}"),
    ] {
        admin.execute(&sql, ()).await.unwrap();
    }
    let config = common::config().credentials(&user, password).session("NLS_LANGUAGE", "AMERICAN");
    // On its own, so that the user is dropped after a failure too.
    let found = tokio::spawn(run(config)).await;
    admin.execute(&format!("DROP USER {user} CASCADE"), ()).await.unwrap();

    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/recorded");
    for (name, printed) in found.unwrap() {
        let file = folder.join(format!("{name}.txt"));
        if std::env::var_os("RECORD").is_some() {
            std::fs::write(file, printed).unwrap();
        } else {
            let recorded = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
            assert_eq!(printed, recorded, "{name}");
        }
    }
}

async fn run(config: Config) -> Vec<(&'static str, String)> {
    let connection = Connection::connect_with(config).await.unwrap();
    for sql in SCHEMA {
        let result = connection.execute(sql, ()).await.unwrap();
        assert!(!result.compilation_errors);
    }
    connection.commit().await.unwrap();
    let mut found = Vec::new();
    macro_rules! run {
        ($($name:ident)*) => { $(
            samples::$name(&connection).await.unwrap();
            found.push((stringify!($name), PRINTED.take()));
        )* };
    }
    run!(read write types procedures cursors errors);
    connection.close().await.unwrap();
    found
}
