use std::str::FromStr;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::session::Privilege;
#[cfg(feature = "tls")]
use crate::tls::TlsConfig;

/// How the server knows the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceMethod {
    ServiceName(String),
    /// The older way.
    Sid(String),
}

/// Where a server is, and how to use it.
///
/// ```
/// use oracle_thin::Config;
///
/// let config = Config::new("localhost", 1521, "FREEPDB1", "user", "password");
/// let same: Config = "oracle://user:password@localhost:1521/FREEPDB1".parse()?;
/// // As other programs write it.
/// let same_again: Config = "localhost:1521/FREEPDB1".parse()?;
/// let same_again = same_again.credentials("user", "password");
/// # assert_eq!((&config.host, &config.username), (&same.host, &same.username));
/// # assert_eq!((&config.host, &config.username), (&same_again.host, &same_again.username));
/// # Ok::<_, oracle_thin::Error>(())
/// ```
#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub service: ServiceMethod,
    pub username: String,
    pub(crate) password: String,
    pub(crate) connect_timeout: Duration,
    pub(crate) packet_size: u32,
    pub(crate) statement_cache_size: usize,
    pub(crate) inline_lobs: bool,
    pub(crate) first_rows: Option<u32>,
    pub(crate) session: Vec<(String, String)>,
    pub(crate) new_password: Option<String>,
    pub(crate) acts_for: Option<String>,
    pub(crate) privilege: Option<Privilege>,
    pub(crate) shared: Option<String>,
    pub(crate) newest_field_version: u8,
    #[cfg(feature = "tls")]
    pub(crate) tls: Option<TlsConfig>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("service", &self.service)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub fn new(
        host: impl Into<String>,
        port: u16,
        service_name: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Config {
            host: host.into(),
            port,
            service: ServiceMethod::ServiceName(service_name.into()),
            username: username.into(),
            password: password.into(),
            connect_timeout: Duration::from_secs(10),
            packet_size: 65_535,
            statement_cache_size: 20,
            inline_lobs: false,
            first_rows: None,
            session: Vec::new(),
            new_password: None,
            acts_for: None,
            privilege: None,
            shared: None,
            newest_field_version: u8::MAX,
            #[cfg(feature = "tls")]
            tls: None,
        }
    }

    pub fn credentials(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.username = username.into();
        self.password = password.into();
        self
    }

    /// How long connecting and logging in may take. 10 seconds unless set.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// The largest packet to ask for, the SDU. The server may choose a smaller one.
    pub fn sdu(mut self, bytes: u32) -> Self {
        self.packet_size = bytes.clamp(512, 2_097_152);
        self
    }

    /// How many statements the connection keeps open on the server, to run them again
    /// without parsing them. 20 unless set.
    pub fn statement_cache_size(mut self, size: usize) -> Self {
        self.statement_cache_size = size;
        self
    }

    /// Returns `CLOB` and `BLOB` columns as texts and bytes, sent together with their rows.
    /// Otherwise they are locators, and each needs another trip to the server.
    ///
    /// An empty one is NULL then, as empty texts always are in Oracle. And as many as arrive together
    /// have to fit in memory, see [`first_rows`](Self::first_rows).
    pub fn inline_lobs(mut self, inline: bool) -> Self {
        self.inline_lobs = inline;
        self
    }

    /// How many rows of a query come together with its first answer.
    ///
    /// Unless set, these are 128, and as many as the query had the last time if the program read all
    /// of them and they are less than a megabyte.
    pub fn first_rows(mut self, rows: u32) -> Self {
        self.first_rows = Some(rows.max(1));
        self
    }

    /// Sets a parameter of the session while logging in, which saves an `ALTER SESSION`:
    /// `.session("TIME_ZONE", "+00:00")`.
    pub fn session(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.session.push((name.into(), value.into()));
        self
    }

    /// Asks for a right of an administrator, which `SYS` has to. `?privilege=sysdba` in a URL.
    pub fn privilege(mut self, privilege: Privilege) -> Self {
        self.privilege = Some(privilege);
        self
    }

    /// Makes the session one of another user, with the password of the one who logs in. The other has
    /// to allow it: `ALTER USER app GRANT CONNECT THROUGH proxy`.
    pub fn act_for(mut self, user: impl Into<String>) -> Self {
        self.acts_for = Some(user.into());
        self
    }

    /// Sets another password while logging in. Since 12.1, this works when the old one has expired.
    pub fn new_password(mut self, password: impl Into<String>) -> Self {
        self.new_password = Some(password.into());
        self
    }

    /// Uses a process of the server's own pool, which Oracle calls DRCP. Good for many programs that
    /// each have few connections, as they share the processes. Only those with the same `class` get
    /// a session that was used before. `?shared=…` in a URL.
    ///
    /// A connection keeps its process until [`Connection::release`](crate::Connection::release), or
    /// until it goes back to a [`Pool`](crate::Pool). The administrator has to start the server's
    /// pool first: `EXECUTE DBMS_CONNECTION_POOL.START_POOL()`.
    pub fn shared(mut self, class: impl Into<String>) -> Self {
        self.shared = Some(class.into());
        self
    }

    /// Speaks as drivers of an older version did: 12 is Oracle 19, 14 is 20 and 24 is 23.4. The
    /// server answers in the same way, which lets the tests try it without such a server.
    #[doc(hidden)]
    pub fn newest_field_version(mut self, version: u8) -> Self {
        self.newest_field_version = version;
        self
    }

    /// Encrypts the connection, which Oracle calls TCPS.
    #[cfg(feature = "tls")]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = Some(tls);
        self
    }

    /// What the server's listener reads first.
    pub(crate) fn descriptor(&self) -> String {
        #[cfg(feature = "tls")]
        let protocol = if self.tls.is_some() { "TCPS" } else { "TCP" };
        #[cfg(not(feature = "tls"))]
        let protocol = "TCP";
        let (host, port) = (&self.host, self.port);
        let service = match &self.service {
            ServiceMethod::ServiceName(name) => format!("SERVICE_NAME={name}"),
            ServiceMethod::Sid(sid) => format!("SID={sid}"),
        };
        let shared = if self.shared.is_some() { "(SERVER=POOLED)" } else { "" };
        format!(
            "(DESCRIPTION=(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT={port}))\
             (CONNECT_DATA={shared}({service})))"
        )
    }
}

/// Reads the part of a URL before it, where `%40` stands for `@` and so on.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        if *first == b'%' {
            let (digits, after) = rest.split_first_chunk::<2>()?;
            let digits = digits.iter().map(|d| char::from(*d).to_digit(16));
            let byte = digits.collect::<Option<Vec<_>>>()?;
            bytes.push((byte[0] * 16 + byte[1]) as u8);
            rest = after;
        } else {
            bytes.push(*first);
        }
    }
    String::from_utf8(bytes).ok()
}

impl Config {
    /// Reads what follows `oracle://`.
    fn from_url(rest: &str) -> Result<Self> {
        // The text may have a password, so no message shows it.
        let bad = |why: &str| Error::Config(format!("the URL of the database {why}"));
        let decode = |text: &str| decode(text).ok_or_else(|| bad("has a `%` that means nothing"));
        let (rest, options) = rest.split_once('?').unwrap_or((rest, ""));
        let (login, address) = rest.rsplit_once('@').unwrap_or(("", rest));
        let (user, password) = login.split_once(':').unwrap_or((login, ""));
        let (host, service) = address.split_once('/').unwrap_or((address, ""));
        let has_sid = options.split('&').any(|option| option.starts_with("sid="));
        let service = match service {
            // The option comes in its place below.
            "" if has_sid => "SID".to_owned(),
            "" => return Err(bad("needs a service")),
            service => decode(service)?,
        };
        let address = format!("{host}/{service}");
        let config: Config = address.parse()?;
        let mut config = config.credentials(decode(user)?, decode(password)?);
        for option in options.split('&').filter(|option| !option.is_empty()) {
            let (name, value) = option.split_once('=').unwrap_or((option, ""));
            let value = decode(value)?;
            match (name, &*value) {
                ("sid", "") => return Err(bad("has an empty SID")),
                ("sid", _) => config.service = ServiceMethod::Sid(value),
                ("connect_timeout", _) => {
                    let seconds =
                        value.parse().map_err(|_| bad("has a timeout without seconds"))?;
                    config = config.connect_timeout(Duration::from_secs(seconds));
                }
                #[cfg(feature = "tls")]
                ("tls", "true") => {
                    if config.tls.is_none() {
                        config = config.tls(TlsConfig::new()?);
                    }
                }
                #[cfg(feature = "tls")]
                ("tls_certificates", path) => {
                    config = config.tls(TlsConfig::from_pem_file(path)?);
                }
                ("tls", "false") => {}
                ("privilege", name) => {
                    let privilege = Privilege::from_name(name);
                    let privilege = privilege.ok_or_else(|| bad("has an unknown privilege"))?;
                    config = config.privilege(privilege);
                }
                ("shared", class) => config = config.shared(class),
                #[cfg(not(feature = "tls"))]
                ("tls" | "tls_certificates", _) => {
                    return Err(bad("asks for encryption, which needs the feature `tls`"));
                }
                _ => return Err(bad(&format!("has an unknown option, `{name}`"))),
            }
        }
        Ok(config)
    }
}

/// One of these:
///
/// - `oracle://user:password@host:port/service_name`. Characters with a meaning in a URL are
///   written like `%40`. These options can follow after `?`, with `&` between them:
///   `connect_timeout=5` in seconds, `sid=…` in place of the service, `tls=true`,
///   `tls_certificates=…` with the path of a PEM file, `privilege=sysdba`, and `shared=…` with a
///   class.
/// - `host:port/service_name`, `host/service_name` or `host:port:sid`, without a user.
impl FromStr for Config {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let bad = |why: &str| Error::Config(format!("`{text}` {why}"));
        if let Some(rest) = text.trim().strip_prefix("oracle://") {
            return Config::from_url(rest);
        }
        let rest = text.trim().trim_start_matches('/');
        let (address, service) = match rest.split_once('/') {
            Some((address, name)) => (address, ServiceMethod::ServiceName(name.to_owned())),
            None => match rest.rsplit_once(':') {
                Some((address, sid)) if address.contains(':') => {
                    (address, ServiceMethod::Sid(sid.to_owned()))
                }
                _ => return Err(bad("isn't like host:port/service")),
            },
        };
        let (ServiceMethod::ServiceName(name) | ServiceMethod::Sid(name)) = &service;
        // An IPv6 address is in brackets.
        let (host, port) = match address.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => {
                (host, port.parse().map_err(|_| bad("has a port that isn't a number"))?)
            }
            _ => (address, 1521),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() || name.is_empty() {
            return Err(bad("needs a host and a service"));
        }
        Ok(Config { service, ..Config::new(host, port, "", "", "") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings() {
        let parse = |text: &str| {
            let config: Config = text.parse().unwrap();
            (config.host, config.port, config.service)
        };
        let name = |name: &str| ServiceMethod::ServiceName(name.to_owned());
        assert_eq!(parse("db:1522/orders"), ("db".to_owned(), 1522, name("orders")));
        assert_eq!(parse("//db/orders"), ("db".to_owned(), 1521, name("orders")));
        assert_eq!(parse("[::1]:1522/orders"), ("::1".to_owned(), 1522, name("orders")));
        assert_eq!(parse("db:1522:ORCL").2, ServiceMethod::Sid("ORCL".to_owned()));
        for bad in ["", "db", "db:1522", "db:x/orders", "/orders", "db/"] {
            assert!(bad.parse::<Config>().is_err(), "{bad}");
        }
    }

    #[test]
    fn urls() {
        let parse = |text: &str| text.parse::<Config>();
        let config =
            parse("oracle://me:p%40ss%2Fw%C3%B6rd@db:1522/orders?connect_timeout=3").unwrap();
        assert_eq!((&*config.host, config.port), ("db", 1522));
        assert_eq!((&*config.username, &*config.password), ("me", "p@ss/wörd"));
        assert_eq!(config.connect_timeout, Duration::from_secs(3));
        for text in
            ["me:a@[::1]/x?sid=ORCL&tls=false", "me:a@old/?sid=ORCL", "me:a@old:1522?sid=ORCL"]
        {
            let config = parse(&format!("oracle://{text}")).unwrap();
            assert_eq!(config.service, ServiceMethod::Sid("ORCL".to_owned()), "{text}");
        }
        let config = parse("oracle://sys:a@db/x?privilege=SYSDBA&shared=web").unwrap();
        assert_eq!(config.privilege, Some(Privilege::SysDba));
        assert!(config.descriptor().contains("(CONNECT_DATA=(SERVER=POOLED)(SERVICE_NAME=x))"));
        for bad in [
            "me:secret@db/x?privilege=god",
            "me:secret@db",
            "me:secret%4@db/x",
            "me:secret@db/x?tls=maybe",
            "a:secret@/x",
            "a:secret@/?sid=x",
        ] {
            let error = parse(&format!("oracle://{bad}")).unwrap_err().to_string();
            assert!(!error.contains("secret"), "{error}");
        }
        #[cfg(feature = "tls")]
        assert!(parse("oracle://me:a@db/x?tls=true").unwrap().tls.is_some());
    }

    #[test]
    fn passwords_stay_secret() {
        let config = Config::new("db", 1521, "orders", "me", "hunter2");
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
