use std::time::Duration;

use deadpool::managed;

use crate::{Config, Connection, Error};

/// Connections that are used again and again, by [`deadpool`].
///
/// ```no_run
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// use oracle_thin::{Config, Pool};
///
/// let config: Config = "oracle://user:password@localhost/FREEPDB1".parse()?;
/// let pool: Pool = config.pool(16);
/// let connection = pool.get().await?;
/// connection.execute("DELETE FROM meters WHERE id = :1", (7,)).await?;
/// connection.commit().await?;
/// # Ok(())
/// # }
/// ```
///
/// A connection that comes back with changes that weren't committed has them undone before
/// somebody else gets it. If a call on it was cancelled, the server is told to stop. Settings that
/// were changed with `ALTER SESSION` stay, so make them with
/// [`Config::session`](crate::Config::session).
pub type Pool = managed::Pool<Manager>;

/// A connection from a [`Pool`], to which it goes back when dropped.
pub type PooledConnection = managed::Object<Manager>;

/// Opens the connections of a [`Pool`]. Use it with [`Pool::builder`] to set more than how many
/// there are.
#[derive(Debug)]
pub struct Manager(Config);

impl Manager {
    pub fn new(config: Config) -> Self {
        Manager(config)
    }
}

impl Config {
    /// Makes a pool with up to this many connections. It connects when they are needed.
    pub fn pool(self, most: usize) -> Pool {
        let builder = Pool::builder(Manager::new(self)).max_size(most);
        builder.build().expect("it has no timeouts, which would need a runtime")
    }
}

impl managed::Manager for Manager {
    type Type = Connection;
    type Error = Error;

    async fn create(&self) -> Result<Connection, Error> {
        Connection::connect_with(self.0.clone()).await
    }

    async fn recycle(
        &self,
        connection: &mut Connection,
        _: &managed::Metrics,
    ) -> managed::RecycleResult<Error> {
        /// A new connection doesn't take longer.
        const MOST: Duration = Duration::from_secs(2);
        let clean = async {
            connection.recover().await?;
            if connection.in_transaction() {
                connection.rollback().await?;
            }
            connection.release().await?;
            if connection.is_closed() { Err(Error::Closed) } else { Ok(()) }
        };
        Ok(tokio::time::timeout(MOST, clean).await.map_err(|_| Error::Timeout)??)
    }
}
