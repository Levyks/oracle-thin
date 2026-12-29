//! Logging in in other ways, and what a session tells and is told. Needs a server, as `server.rs`
//! does, and that its `SYS` has the same password as the user of the tests.

mod common;

use common::{config, connect, lacks};
use oracle_thin::*;

/// Runs a test with users of its own, whose names begin with what it is given.
async fn with_users(name: &str, count: usize, test: impl AsyncFnOnce(Connection, Vec<String>)) {
    let admin = connect().await;
    let users: Vec<_> = (0..count)
        .map(|i| format!("THIN_{}_{name}{i}", std::process::id()).to_uppercase())
        .collect();
    for user in &users {
        let sql = format!("CREATE USER {user} IDENTIFIED BY \"First-1é\"");
        admin.execute(&sql, ()).await.unwrap();
        admin.execute(&format!("GRANT CREATE SESSION TO {user}"), ()).await.unwrap();
    }
    let ran = std::panic::AssertUnwindSafe(test(admin, users.clone()));
    let ran = futures_util::FutureExt::catch_unwind(ran).await;
    let admin = connect().await;
    for user in users {
        // A session that has just ended may still be there for a moment.
        for _ in 0..50 {
            match admin.execute(&format!("DROP USER {user}"), ()).await {
                Err(e) if e.code() == Some(1940) => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                result => {
                    result.unwrap();
                    break;
                }
            }
        }
    }
    ran.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

async fn context(connection: &Connection, name: &str) -> String {
    let sql = "SELECT SYS_CONTEXT('USERENV', :1) FROM dual";
    let found = connection.query_one(sql, (name,)).await.unwrap();
    found.get::<Option<String>>(0).unwrap().unwrap_or_default()
}

#[tokio::test]
async fn sessions() {
    let connection = connect().await;
    let session = connection.session();
    let sql = "SELECT serial#, service_name FROM v$session WHERE sid = :1";
    let (serial, service) =
        connection.query_one(sql, (session.id,)).await.unwrap().read::<(u32, String)>().unwrap();
    assert_eq!(serial, session.serial);
    assert!(service.eq_ignore_ascii_case(&session.service), "{service} {session:?}");
    let instance = context(&connection, "INSTANCE_NAME").await;
    assert!(instance.eq_ignore_ascii_case(&session.instance), "{instance} {session:?}");
    assert!(!session.database.is_empty());
    assert_eq!(session.warning, None);

    let other = connect().await;
    let seen = async || {
        let sql = "SELECT module, action, client_identifier, client_info FROM v$session
                   WHERE sid = :1 AND serial# = :2";
        let row = other.query_one(sql, (session.id, session.serial)).await.unwrap();
        type Seen = (Option<String>, Option<String>, Option<String>, Option<String>);
        row.read::<Seen>().unwrap()
    };
    let some = |text: &str| Some(text.to_owned());
    let tags = Tags::default().module("billing").action("é").client_id("ann").client_info("x");
    connection.tag(tags).await.unwrap();
    connection.tag(Tags::default().action("send").operation("invoices")).await.unwrap();
    // Nothing of this is sent, so the server has to be told with the next one.
    assert!(connection.execute("SELECT :1 FROM dual", ()).await.is_err());
    connection.ping().await.unwrap();
    assert_eq!(seen().await, (some("billing"), some("send"), some("ann"), some("x")));
    connection.tag(Tags::default().client_id("").client_info("y")).await.unwrap();
    // Together with a pipeline.
    connection.pipeline().add("SELECT 1 FROM dual", ()).run().await.unwrap();
    assert_eq!(seen().await, (some("billing"), some("send"), None, some("y")));
    connection.tag(Tags::default().module("other")).await.unwrap();
    connection.query("SELECT 1 FROM dual", ()).await.unwrap();
    assert_eq!(seen().await.0, some("other"));
}

fn sys() -> Config {
    let url = std::env::var("ORACLE_THIN_URL").unwrap();
    let password = url.split(':').nth(2).unwrap().split('@').next().unwrap();
    config().credentials("sys", password)
}

#[tokio::test]
async fn administrators() {
    let sys = sys();
    let connection =
        Connection::connect_with(sys.clone().privilege(Privilege::SysDba)).await.unwrap();
    assert_eq!(context(&connection, "ISDBA").await, "TRUE");
    assert_eq!(context(&connection, "SESSION_USER").await, "SYS");
    let operator =
        Connection::connect_with(sys.clone().privilege(Privilege::SysOper)).await.unwrap();
    assert_eq!(context(&operator, "SESSION_USER").await, "PUBLIC");
    // Without asking for the right, it isn't given.
    assert_eq!(Connection::connect_with(sys).await.unwrap_err().code(), Some(28_009));
}

#[tokio::test]
async fn proxies() {
    with_users("PROXY", 2, async |admin, users| {
        let [app, proxy] = &users[..] else { panic!("there are two") };
        let config = config().credentials(proxy, "First-1é").act_for(app);
        assert!(Connection::connect_with(config.clone()).await.is_err());
        let sql = format!("ALTER USER {app} GRANT CONNECT THROUGH {proxy}");
        admin.execute(&sql, ()).await.unwrap();
        let connection = Connection::connect_with(config).await.unwrap();
        assert_eq!(context(&connection, "SESSION_USER").await, *app);
        assert_eq!(context(&connection, "PROXY_USER").await, *proxy);
        connection.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn passwords() {
    with_users("PASS", 1, async |admin, users| {
        let user = &users[0];
        let with = |password: &str| config().credentials(user, password);
        let connection = Connection::connect_with(with("First-1é")).await.unwrap();
        let wrong = connection.change_password("wrong", "Second-2é").await.unwrap_err();
        assert!(matches!(wrong.code(), Some(1017 | 28_008)), "{wrong}");
        connection.change_password("First-1é", "Second-2é").await.unwrap();
        assert_eq!(context(&connection, "SESSION_USER").await, *user);
        connection.close().await.unwrap();
        assert_eq!(
            Connection::connect_with(with("First-1é")).await.unwrap_err().code(),
            Some(1017)
        );

        admin.execute(&format!("ALTER USER {user} PASSWORD EXPIRE"), ()).await.unwrap();
        let expired = Connection::connect_with(with("Second-2é")).await.unwrap_err();
        assert_eq!(expired.code(), Some(28_001));
        let config = with("Second-2é").new_password("Third-3é");
        if lacks(&admin, [12, 1]) {
            assert_eq!(
                Connection::connect_with(config.clone()).await.unwrap_err().code(),
                Some(28_001)
            );
            let again = format!("ALTER USER {user} IDENTIFIED BY \"Second-2é\"");
            admin.execute(&again, ()).await.unwrap();
        }
        let connection = Connection::connect_with(config).await.unwrap();
        assert_eq!(context(&connection, "SESSION_USER").await, *user);
        connection.close().await.unwrap();
        Connection::connect_with(with("Third-3é")).await.unwrap().close().await.unwrap();
    })
    .await;
}

/// Processes of the server's own pool, which the administrator of the whole database starts.
#[tokio::test]
async fn shared_processes() {
    let user = connect().await;
    let mut root = sys().privilege(Privilege::SysDba);
    if !lacks(&user, [12, 1]) {
        root.service = ServiceMethod::ServiceName(context(&user, "CDB_NAME").await);
    }
    let root = Connection::connect_with(root).await.unwrap();
    let start = "BEGIN DBMS_CONNECTION_POOL.START_POOL(); END;";
    // Another run may have started it.
    if let Err(e) = root.execute(start, ()).await {
        assert!(e.to_string().contains("ORA-56501") || e.code() == Some(56_501), "{e}");
    }
    let class = format!("thin_{}", std::process::id());
    let config = config().shared(&class);
    let process = "SELECT p.server, SYS_CONTEXT('USERENV', 'SID') FROM v$session p
                   WHERE p.sid = SYS_CONTEXT('USERENV', 'SID')";
    let mut connection = None;
    for _ in 0..50 {
        match Connection::connect_with(config.clone()).await {
            Ok(found) => {
                connection = Some(found);
                break;
            }
            // It takes a moment to start.
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    }
    let connection = connection.unwrap();
    let server =
        async |c: &Connection| c.query_one(process, ()).await.unwrap().get::<String>(0).unwrap();
    assert_eq!(server(&connection).await, "POOLED");
    let sql = "SELECT LEVEL FROM dual CONNECT BY LEVEL <= 9000";
    for round in 0..3 {
        let mut rows = connection.rows(sql, ()).await.unwrap();
        for i in 1..=200 {
            assert_eq!(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(), i, "{round}");
        }
        connection.release().await.unwrap();
        assert!(!connection.is_closed());
        // These rows belong to a session that somebody else may have now.
        while let Ok(row) = rows.next().await {
            assert!(row.is_some(), "the rows ended without an error");
        }
        // One that uses the process in between.
        let other = Connection::connect_with(config.clone()).await.unwrap();
        assert_eq!(server(&other).await, "POOLED");
        assert_eq!(connection.query(sql, ()).await.unwrap().len(), 9000);
        other.close().await.unwrap();
    }
    connection.close().await.unwrap();
    #[cfg(feature = "deadpool")]
    {
        let pool = config.pool(2);
        for _ in 0..5 {
            let (a, b) = (pool.get().await.unwrap(), pool.get().await.unwrap());
            assert_eq!(a.query(sql, ()).await.unwrap().len(), 9000);
            assert_eq!(server(&b).await, "POOLED");
        }
    }
}
