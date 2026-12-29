//! Connecting and logging in.

use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;

use crate::buffer::{Input, Output, text};
use crate::capabilities::{Capabilities, FIELD_VERSION};
use crate::config::Config;
use crate::crypto::{Answer, Challenge, Keys};
use crate::error::{Error, Result};
use crate::reply::{Asked, Reply, message};
use crate::request::{UTF8, call, function};
use crate::session::{Privilege, Session};
use crate::types;
use crate::wire::{Packet, Response, Wire, packet};

const DRIVER: &str = concat!("oracle-thin : ", env!("CARGO_PKG_VERSION"));

/// The version of the protocol of Oracle 11.
const OLDEST: u16 = 314;
/// That of Oracle 12.1, which gave packets longer lengths.
const LONG_LENGTHS: u16 = 315;
const NEWEST: u16 = 319;

async fn open(config: &Config, host: &str, port: u16) -> Result<Wire> {
    let stream = TcpStream::connect((host, port)).await?;
    stream.set_nodelay(true)?;
    // A server that vanished while it worked on something would be waited for without end.
    let alive = TcpKeepalive::new().with_time(Duration::from_secs(60));
    SockRef::from(&stream).set_tcp_keepalive(&alive)?;
    encrypt(config, stream).await
}

async fn encrypt(config: &Config, stream: TcpStream) -> Result<Wire> {
    #[cfg(feature = "tls")]
    if let Some(tls) = &config.tls {
        let stream = tls.connect(stream, &config.host).await?;
        return Ok(Wire::new(Box::new(stream)));
    }
    let _ = config;
    Ok(Wire::new(Box::new(stream)))
}

/// The first packet. A long descriptor follows in one of its own.
fn connect_packet(config: &Config, descriptor: &str) -> Vec<u8> {
    /// Where the descriptor starts.
    const START: u16 = 74;
    /// Security may be negotiated again, and nothing else about it.
    const FLAGS: u8 = 0x80 | 0x04;
    let mut out = Output::default();
    out.u16(NEWEST);
    out.u16(300);
    out.u16(1);
    let size = config.packet_size.min(65_535) as u16;
    out.u16(size);
    out.u16(65_535);
    out.u16(0x4f98);
    out.u16(0);
    out.u16(1);
    out.u16(descriptor.len() as u16);
    out.u16(START);
    out.u32(0);
    out.raw(&[FLAGS, FLAGS]);
    out.zeros(24);
    out.u32(config.packet_size);
    out.u32(65_535);
    out.zeros(8);
    out.data
}

/// Finds the server, which may be somewhere else than the one that was asked. Returns whether it
/// takes the start of the login in one message.
async fn find(config: &Config) -> Result<(Wire, bool)> {
    let mut wire = open(config, &config.host, config.port).await?;
    let mut descriptor = config.descriptor();
    // A few redirects are normal in a cluster.
    for _ in 0..10 {
        let answer;
        (wire, answer) = ask(wire, config, &descriptor).await?;
        let Packet { kind, payload, .. } = answer;
        let mut input = Input::new(payload);
        match kind {
            packet::ACCEPT => {
                let Accepted { long_lengths, size, fast } = accepted(&mut input)?;
                wire.accepted(long_lengths, size);
                return Ok((wire, fast));
            }
            packet::REFUSE => return Err(refused(&mut input)?),
            packet::REDIRECT => {
                let length = usize::from(input.u16()?);
                if input.left() < length {
                    // It follows in a packet of its own.
                    input = Input::new(wire.receive_packet().await?.payload);
                    input.skip(2)?;
                }
                let data = text(input.take(length)?.to_vec())?;
                let (address, next) = data.split_once('\0').unwrap_or((&data, &descriptor));
                let host = value_of(address, "HOST");
                let port = value_of(address, "PORT").and_then(|port| port.parse().ok());
                let (Some(host), Some(port)) = (host, port) else {
                    return Err(Error::Protocol(format!("a redirect to {address}")));
                };
                wire = open(config, host, port).await?;
                descriptor = next.to_owned();
            }
            other => return Err(Error::Protocol(format!("a packet of type {other}"))),
        }
    }
    Err(Error::Protocol("too many redirects".to_owned()))
}

/// What a server says when it accepts a connection.
pub struct Accepted {
    /// The lengths of packets have four bytes.
    long_lengths: bool,
    /// How large packets may be.
    size: usize,
    /// The start of the login can be in one message.
    fast: bool,
}

/// Reads what the server accepted, if this driver can go on.
pub fn accepted(input: &mut Input) -> Result<Accepted> {
    /// The first version of the protocol that has more flags, and the one that matters here.
    const MORE_FLAGS: u16 = 318;
    const FAST: u32 = 0x1000_0000;
    let version = input.u16()?;
    if version < OLDEST {
        let message = "the server is older than Oracle 11".to_owned();
        return Err(Error::Refused { code: None, message });
    }
    input.skip(2)?;
    let short_size = input.u16()?;
    input.skip(8)?;
    if input.u8()? & 0x10 != 0 {
        let message = "the server insists on Oracle's own encryption, which this driver doesn't \
                       have; TLS works";
        return Err(Error::Refused { code: Some(12660), message: message.to_owned() });
    }
    if version < LONG_LENGTHS {
        return Ok(Accepted { long_lengths: false, size: short_size.into(), fast: false });
    }
    input.skip(9)?;
    let size = input.u32()? as usize;
    let mut fast = false;
    if version >= MORE_FLAGS {
        input.skip(5)?;
        fast = input.u32()? & FAST != 0;
    }
    Ok(Accepted { long_lengths: true, size, fast })
}

/// Reads why the server refused the connection.
pub fn refused(input: &mut Input) -> Result<Error> {
    input.skip(2)?;
    let length = input.u16()?;
    let message = String::from_utf8_lossy(input.take(length.into())?).into_owned();
    let code = value_of(&message, "ERR").and_then(|code| code.parse().ok());
    Ok(Error::Refused { code, message: explain(code, message) })
}

async fn ask(mut wire: Wire, config: &Config, descriptor: &str) -> Result<(Wire, Packet)> {
    /// Another process of the server took over, and doesn't know the keys.
    const ENCRYPT_ANEW: u8 = 0x8;
    /// The longest descriptor that fits in the first packet.
    const SHORT: usize = 230;
    let mut first = connect_packet(config, descriptor);
    let separate = descriptor.len() > SHORT;
    if !separate {
        first.extend_from_slice(descriptor.as_bytes());
    }
    loop {
        wire.send_packet(packet::CONNECT, &first).await?;
        if separate {
            wire.send(descriptor.as_bytes()).await?;
        }
        let answer = wire.receive_packet().await?;
        if answer.kind != packet::RESEND {
            return Ok((wire, answer));
        }
        if answer.flags & ENCRYPT_ANEW != 0 {
            // Nothing is on its way, as the server waits.
            wire = encrypt(config, wire.into_tcp()).await?;
        }
    }
}

/// The value in `(NAME=value)`.
fn value_of<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let start = text.find(&format!("({name}="))? + name.len() + 2;
    text[start..].split(')').next()
}

fn explain(code: Option<u32>, message: String) -> String {
    let what = match code {
        Some(12514 | 12504 | 12518 | 12521) => "the listener doesn't know this service",
        Some(12505) => "the listener doesn't know this SID",
        Some(12516 | 12519 | 12520) => "no more connections fit",
        Some(12526..=12528) => "the database is starting or being stopped",
        _ => return message,
    };
    format!("{what}: ORA-{:05}", code.unwrap_or_default())
}

/// Reads what the server says about itself.
pub fn protocol(input: &mut Input) -> Result<Capabilities> {
    if input.u8()? != message::PROTOCOL {
        return Err(Error::Protocol("no answer about the protocol".to_owned()));
    }
    input.skip(2)?;
    while input.u8()? != 0 {
        // Its name for the system it runs on.
    }
    input.skip(3)?;
    let count = input.u16_le()?;
    input.skip(usize::from(count) * 5)?;
    let length = input.u16()?;
    let sets = input.take(length.into())?;
    let at = |i: usize| sets.get(i).copied().unwrap_or_default();
    let place = 6 + usize::from(at(5)) + usize::from(at(6)) + 3;
    let national = u16::from_be_bytes([at(place), at(place + 1)]);
    let compile_time = input.bytes()?.unwrap_or_default();
    let run_time = input.bytes()?.unwrap_or_default();
    Ok(Capabilities::new(&compile_time, &run_time, national))
}

/// Reads which types the server knows, which says nothing new.
pub fn data_types(input: &mut Input) -> Result<()> {
    if input.u8()? != message::DATA_TYPES {
        return Err(Error::Protocol("no answer about data types".to_owned()));
    }
    while input.u16()? != 0 {
        if input.u16()? != 0 {
            input.skip(4)?;
        }
    }
    Ok(())
}

/// Asks what the server is.
fn protocol_message(out: &mut Output) {
    out.raw(&[message::PROTOCOL, 6, 0]);
    out.raw(DRIVER.as_bytes());
    out.u8(0);
}

/// Says what this driver can do, and which types it knows.
fn data_types_message(out: &mut Output, caps: &Capabilities) {
    out.u8(message::DATA_TYPES);
    out.u16_le(UTF8 as u16);
    out.u16_le(UTF8 as u16);
    // Characters have several bytes, and lengths may be converted.
    out.u8(1 | 2);
    out.bytes(&caps.compile_time());
    out.bytes(&Capabilities::RUN_TIME);
    types::write(out);
}

/// Agrees on what both sides can do.
async fn negotiate(wire: &mut Wire, config: &Config) -> Result<Capabilities> {
    let mut out = Output::default();
    protocol_message(&mut out);
    wire.send(&out.data).await?;
    let mut found = None;
    wire.receive(&mut |input: &mut Input| -> Result<()> {
        found = Some(protocol(input)?);
        Ok(())
    })
    .await?;
    let caps = found.ok_or_else(|| Error::Protocol("no capabilities".to_owned()))?;
    let caps = caps.at_most(config.newest_field_version);

    let mut out = Output::default();
    data_types_message(&mut out, &caps);
    wire.send(&out.data).await?;
    wire.receive(&mut data_types).await?;
    Ok(caps)
}

/// The answers to the first three messages, one after the other.
pub enum FastAnswer {
    Protocol,
    DataTypes(Capabilities),
    LogIn(Capabilities, Box<Reply>),
}

impl Response for FastAnswer {
    fn read(&mut self, input: &mut Input) -> Result<()> {
        loop {
            *self = match self {
                FastAnswer::Protocol => FastAnswer::DataTypes(protocol(input)?),
                FastAnswer::DataTypes(caps) => {
                    data_types(input)?;
                    let reply = Reply::new(*caps, Asked::LogIn, [].into());
                    FastAnswer::LogIn(*caps, Box::new(reply))
                }
                FastAnswer::LogIn(_, reply) => return reply.read(input),
            };
            input.mark();
        }
    }

    /// Only an error follows, whatever was answered before.
    fn restart(&mut self) {
        let caps = match self {
            FastAnswer::Protocol => Capabilities::of_driver(),
            FastAnswer::DataTypes(caps) | FastAnswer::LogIn(caps, _) => *caps,
        };
        let reply = Reply::new(caps, Asked::LogIn, [].into());
        *self = FastAnswer::LogIn(caps, Box::new(reply));
    }
}

/// Does [`negotiate`] and the first step of the login in one trip, which servers can since 23.
async fn start_fast(wire: &mut Wire, how: How, user: &str, pairs: Pairs<'_>) -> Result<Started> {
    /// The version that the login speaks as long as the server didn't say its own.
    const UNTIL_KNOWN: u8 = 13;
    const VERSION: u8 = 1;
    /// The server may convert characters.
    const CONVERTS: u8 = 1;
    let caps = Capabilities::of_driver();
    let mut out = Output::default();
    out.raw(&[message::FAST_LOG_IN, VERSION, CONVERTS, 0]);
    protocol_message(&mut out);
    // Character sets that nobody looks at.
    out.zeros(5);
    out.u8(UNTIL_KNOWN);
    data_types_message(&mut out, &caps);
    let caps = caps.at_most(UNTIL_KNOWN);
    log_in_message(&mut out, &caps, how, user, pairs);
    wire.send(&out.data).await?;
    let mut answer = FastAnswer::Protocol;
    wire.receive(&mut answer).await?;
    match answer {
        FastAnswer::LogIn(caps, reply) => Ok((caps, answered(*reply)?)),
        _ => Err(Error::Protocol("half of a login".to_owned())),
    }
}

/// Oracle folds the names of users to upper case, unless they are in quotes.
fn user(name: &str) -> String {
    match name.strip_prefix('"').and_then(|name| name.strip_suffix('"')) {
        Some(exact) => exact.to_owned(),
        None => name.to_uppercase(),
    }
}

/// Names and values with flags.
type Pairs<'a> = &'a [(&'a str, &'a str, u32)];
/// What the server can do, and what it answered to the first step of the login.
type Started = (Capabilities, Reply);

/// Which message about logging in it is.
#[derive(Clone, Copy)]
struct How {
    function: u8,
    sequence: u8,
    flags: u32,
}

const LOG_ON: u32 = 0x1;
const CHANGE_PASSWORD: u32 = 0x2;
const WITH_PASSWORD: u32 = 0x100;

/// Writes one of the messages for logging in.
fn log_in_message(out: &mut Output, caps: &Capabilities, how: How, user: &str, pairs: Pairs<'_>) {
    call(out, caps, how.function, how.sequence);
    out.pointer(user.len());
    out.number(how.flags);
    out.pointer(pairs.len());
    out.raw(&[1, 1]);
    out.bytes(user.as_bytes());
    pairs.iter().for_each(|(name, value, flag)| out.pair(name, value, *flag));
}

/// Sends one of them. Returns the names and values of the answer.
async fn log_in_step(
    wire: &mut Wire,
    caps: Capabilities,
    how: How,
    user: &str,
    pairs: Pairs<'_>,
) -> Result<Reply> {
    let mut out = Output { small_chunks: !caps.large_chunks, ..Output::default() };
    log_in_message(&mut out, &caps, how, user, pairs);
    wire.send(&out.data).await?;
    let mut reply = Reply::new(caps, Asked::LogIn, [].into());
    wire.receive(&mut reply).await?;
    answered(reply)
}

fn answered(mut reply: Reply) -> Result<Reply> {
    reply.end.error.take().map_or(Ok(reply), |e| Err(Error::Oracle(e)))
}

/// `known` is what the server can do, if it was asked already. Returns that, and its version.
async fn log_in(wire: &mut Wire, known: Option<Capabilities>, config: &Config) -> Result<LoggedIn> {
    let user = user(&config.username);
    if user.is_empty() {
        return Err(Error::Config("the connection needs a user".to_owned()));
    }
    let variable = |names: &[&str]| {
        let found = names.iter().find_map(|name| std::env::var(name).ok());
        found.unwrap_or_else(|| "unknown".to_owned())
    };
    let program = std::env::current_exe().ok();
    let program = program.as_ref().and_then(|path| path.file_name()?.to_str());
    let process = std::process::id().to_string();
    let about = [
        ("AUTH_TERMINAL", "unknown", 0),
        ("AUTH_PROGRAM_NM", program.unwrap_or("unknown"), 0),
        ("AUTH_MACHINE", &variable(&["HOSTNAME", "COMPUTERNAME"]), 0),
        ("AUTH_PID", &process, 0),
        ("AUTH_SID", &variable(&["USER", "USERNAME"]), 0),
    ];
    let right = config.privilege.map_or(0, Privilege::flag);
    let start = How { function: function::LOG_IN_START, sequence: 1, flags: LOG_ON | right };
    let (caps, first) = match known {
        None => start_fast(wire, start, &user, &about).await?,
        Some(caps) => (caps, log_in_step(wire, caps, start, &user, &about).await?),
    };
    let mut challenge = Challenge::default();
    for (name, value, flag) in first.pairs {
        match &*name {
            "AUTH_SESSKEY" => challenge.session_key = value,
            "AUTH_VFR_DATA" => (challenge.verifier, challenge.verifier_type) = (value, flag),
            "AUTH_PBKDF2_CSK_SALT" => challenge.salt = value,
            "AUTH_PBKDF2_VGEN_COUNT" => {
                challenge.password_iterations = value.parse().unwrap_or_default();
            }
            "AUTH_PBKDF2_SDER_COUNT" => {
                challenge.key_iterations = value.parse().unwrap_or_default();
            }
            _ => {}
        }
    }
    // Deriving the keys takes a few milliseconds of computing.
    let password = config.password.clone().into_bytes();
    let answer = tokio::task::spawn_blocking(move || Answer::new(&challenge, &password));
    let answer = answer.await.map_err(|e| Error::Authentication(e.to_string()))??;
    let charset = UTF8.to_string();
    let session: Vec<_> =
        config.session.iter().map(|(k, v)| format!("{k}='{}'", v.replace('\'', "''"))).collect();
    let session = format!("ALTER SESSION SET {}\0", session.join(" "));
    let mut pairs = vec![("AUTH_SESSKEY", &*answer.session_key, 1)];
    if let Some(key) = &answer.speedy_key {
        pairs.push(("AUTH_PBKDF2_SPEEDY_KEY", key, 0));
    }
    pairs.extend([
        ("AUTH_PASSWORD", &*answer.password, 0),
        ("SESSION_CLIENT_CHARSET", &charset, 0),
        ("SESSION_CLIENT_DRIVER_NAME", DRIVER, 0),
        ("SESSION_CLIENT_VERSION", "54530048", 0),
    ]);
    if !config.session.is_empty() {
        pairs.push(("AUTH_ALTER_SESSION", &session, 1));
    }
    if let Some(class) = &config.shared {
        pairs.push(("AUTH_KPPL_CONN_CLASS", class, 0));
    }
    if let Some(other) = &config.acts_for {
        pairs.push(("PROXY_CLIENT_NAME", other, 0));
    }
    let hidden;
    let mut flags = LOG_ON | WITH_PASSWORD | right;
    // Version 11 only does that for a session that is there already.
    let changes_later = !caps.since_12_1();
    if let Some(password) = config.new_password.as_ref().filter(|_| !changes_later) {
        hidden = answer.keys.hide(password.as_bytes())?;
        pairs.push(("AUTH_NEWPASSWORD", &hidden, 0));
        flags = CHANGE_PASSWORD | WITH_PASSWORD | right;
    }
    let last = How { function: function::LOG_IN, sequence: 2, flags };
    let last = log_in_step(wire, caps, last, &user, &pairs).await?;
    let found = |name: &str| {
        let pair = last.pairs.iter().find(|(there, ..)| there == name);
        pair.map_or("", |(_, value, _)| value)
    };
    // Without it, this may be anybody who wants to be told what the program saves.
    answer.check(found("AUTH_SVR_RESPONSE"))?;
    let session = Session {
        id: found("AUTH_SESSION_ID").parse().unwrap_or_default(),
        serial: found("AUTH_SERIAL_NUM").parse().unwrap_or_default(),
        service: found("AUTH_SC_SERVICE_NAME").to_owned(),
        instance: found("AUTH_INSTANCENAME").to_owned(),
        database: found("AUTH_SC_DBUNIQUE_NAME").to_owned(),
        warning: last.warning.clone(),
    };
    let version = version(found("AUTH_VERSION_NO").parse().unwrap_or_default());
    let logged_in = LoggedIn { caps, version, session, user, keys: answer.keys };
    if let Some(password) = config.new_password.as_ref().filter(|_| changes_later) {
        let mut out = Output { small_chunks: !caps.large_chunks, ..Output::default() };
        change_password(&mut out, &caps, 3, &logged_in, &config.password, password)?;
        wire.send(&out.data).await?;
        let mut reply = Reply::new(caps, Asked::LogIn, [].into());
        wire.receive(&mut reply).await?;
        answered(reply)?;
    }
    Ok(logged_in)
}

/// What is known after logging in.
#[derive(Debug)]
pub struct LoggedIn {
    pub caps: Capabilities,
    pub version: [u8; 5],
    pub session: Session,
    pub user: String,
    pub keys: Keys,
}

/// Writes the message that gives the user of an open session another password.
pub fn change_password(
    out: &mut Output,
    caps: &Capabilities,
    sequence: u8,
    LoggedIn { user, keys, .. }: &LoggedIn,
    old: &str,
    new: &str,
) -> Result<()> {
    let flags = CHANGE_PASSWORD | WITH_PASSWORD;
    let how = How { function: function::LOG_IN, sequence, flags };
    let (old, new) = (keys.hide(old.as_bytes())?, keys.hide(new.as_bytes())?);
    let pairs = [("AUTH_PASSWORD", &*old, 0), ("AUTH_NEWPASSWORD", &*new, 0)];
    log_in_message(out, caps, how, user, &pairs);
    Ok(())
}

/// Takes a version apart, which has other sizes for its parts since 18.
fn version(number: u32) -> [u8; 5] {
    let part = |shift: u32, bits: u32| (number >> shift & ((1 << bits) - 1)) as u8;
    let first = part(24, 8);
    if first >= 18 {
        [first, part(16, 8), part(12, 4), part(4, 8), part(0, 4)]
    } else {
        [first, part(20, 4), part(12, 8), part(8, 4), part(0, 8)]
    }
}

pub async fn connect(config: &Config) -> Result<(Wire, LoggedIn)> {
    let work = async {
        let (mut wire, fast) = find(config).await?;
        let known = if fast && config.newest_field_version >= FIELD_VERSION {
            None
        } else {
            Some(negotiate(&mut wire, config).await?)
        };
        let logged_in = log_in(&mut wire, known, config).await?;
        Ok((wire, logged_in))
    };
    tokio::time::timeout(config.connect_timeout, work).await.map_err(|_| Error::Timeout)?
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    /// Answers the two messages of a login with these names and values.
    async fn answer(listener: TcpListener, answers: [Vec<(&'static str, String, u32)>; 2]) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut wire = Wire::new(Box::new(stream));
        for pairs in answers {
            wire.receive_packet().await.unwrap();
            let mut out = Output::default();
            out.u8(message::PARAMETER);
            out.size(pairs.len());
            pairs.iter().for_each(|(name, value, flag)| out.pair(name, value, *flag));
            out.u8(message::STATUS);
            out.zeros(2);
            wire.send(&out.data).await.unwrap();
        }
    }

    #[test]
    fn versions() {
        // From `v$version` and what these servers sent.
        assert_eq!(version(0x0b20_0200), [11, 2, 0, 2, 0]);
        assert_eq!(version(0x1300_0000), [19, 0, 0, 0, 0]);
        assert_eq!(version(0x1316_0000), [19, 22, 0, 0, 0]);
    }

    /// Whoever answers has to know the password too.
    #[tokio::test]
    async fn servers_that_prove_nothing() {
        let config = Config::new("127.0.0.1", 1, "x", "scott", "tiger");
        for proof in [None, Some(String::new()), Some("00".repeat(48)), Some("nothing".into())] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            let first = vec![
                ("AUTH_SESSKEY", "5A".repeat(48), 0),
                ("AUTH_VFR_DATA", "00112233445566778899".to_owned(), 0x1b25),
            ];
            let last = proof.clone().map(|proof| ("AUTH_SVR_RESPONSE", proof, 0));
            let server = tokio::spawn(answer(listener, [first, last.into_iter().collect()]));
            let mut wire = Wire::new(Box::new(stream));
            let result = log_in(&mut wire, Some(Capabilities::new(&[], &[], 0)), &config).await;
            assert!(matches!(result, Err(Error::Authentication(_))), "{proof:?}: {result:?}");
            server.await.unwrap();
        }
    }
}
