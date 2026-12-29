//! Messages for the server.

use std::borrow::Cow;

use crate::buffer::Output;
use crate::capabilities::Capabilities;
use crate::error::{Error, Result};
use crate::reply::message;
use crate::session::Tags;
use crate::statement::{Parsed, StatementKind};
use crate::value::{ColumnInfo, Declared, OracleType, Value};

/// The character set of everything this driver sends.
pub const UTF8: u32 = 873;

pub mod function {
    pub const REEXECUTE: u8 = 4;
    pub const FETCH: u8 = 5;
    pub const LOG_OFF: u8 = 9;
    pub const COMMIT: u8 = 14;
    pub const ROLLBACK: u8 = 15;
    pub const REEXECUTE_AND_FETCH: u8 = 78;
    pub const EXECUTE: u8 = 94;
    pub const LOB: u8 = 96;
    pub const CLOSE_CURSORS: u8 = 105;
    pub const LOG_IN_START: u8 = 118;
    pub const LOG_IN: u8 = 115;
    pub const SET_TAGS: u8 = 135;
    pub const PING: u8 = 147;
    pub const RELEASE: u8 = 163;
    pub const BEGIN_PIPELINE: u8 = 199;
    pub const END_PIPELINE: u8 = 200;
}

/// Starts a call.
pub fn call(out: &mut Output, caps: &Capabilities, function: u8, sequence: u8) {
    out.u8(message::FUNCTION);
    header(out, caps, function, sequence);
}

fn header(out: &mut Output, caps: &Capabilities, function: u8, sequence: u8) {
    out.u8(function);
    out.u8(sequence);
    if caps.pipelines() {
        out.number(out.token);
    }
}

/// Starts several calls whose answers are only read after the last one was sent. If one fails, the
/// server skips the ones after it.
pub fn begin_pipeline(out: &mut Output, caps: &Capabilities, sequence: u8) {
    const STOPS_AFTER_ERROR: u8 = 2;
    out.u8(message::PIGGYBACK);
    header(out, caps, function::BEGIN_PIPELINE, sequence);
    // Which errors to keep for later, which are none.
    out.number(0u32);
    out.u8(0);
    out.u8(STOPS_AFTER_ERROR);
}

/// Goes in front of another call: what the program is doing, for whoever looks at the session.
pub fn tags(out: &mut Output, caps: &Capabilities, sequence: u8, tags: &Tags) {
    let Tags { module, action, client_id, client_info, operation } = tags;
    let operation = operation.as_ref().filter(|_| caps.since_12_1());
    let mut flags = 0u32;
    for (flag, given) in [
        (0x1, client_id.is_some()),
        // The server doesn't take a module without an action.
        (0x8 | 0x10, module.is_some()),
        (0x10, action.is_some()),
        (0x100, client_info.is_some()),
        (0x200, operation.is_some()),
    ] {
        flags |= if given { flag } else { 0 };
    }
    out.u8(message::PIGGYBACK);
    header(out, caps, function::SET_TAGS, sequence);
    out.zeros(2);
    out.number(flags);
    let size = |out: &mut Output, text: Option<&String>| {
        out.u8(text.is_some().into());
        out.size(text.map_or(0, String::len));
    };
    size(out, client_id.as_ref());
    size(out, module.as_ref());
    size(out, action.as_ref());
    // Things that nobody uses here.
    out.zeros(4);
    size(out, client_info.as_ref());
    out.zeros(4);
    if caps.since_12_1() {
        size(out, operation);
    }
    let texts =
        [client_id.as_ref(), module.as_ref(), action.as_ref(), client_info.as_ref(), operation];
    for text in texts.into_iter().flatten().filter(|text| !text.is_empty()) {
        out.bytes(text.as_bytes());
    }
}

/// Gives the process back to the server's own pool. The server says nothing to that.
pub fn release(out: &mut Output, caps: &Capabilities, sequence: u8, ends: bool) {
    /// The session won't be needed any more.
    const ENDS: u32 = 2;
    out.u8(message::NO_ANSWER);
    header(out, caps, function::RELEASE, sequence);
    out.zeros(2);
    out.number(if ends { ENDS } else { 0 });
}

/// Goes in front of another call: the statements that nobody will run again.
pub fn close_cursors(out: &mut Output, caps: &Capabilities, sequence: u8, cursors: &[u16]) {
    out.u8(message::PIGGYBACK);
    header(out, caps, function::CLOSE_CURSORS, sequence);
    out.pointer(cursors.len());
    cursors.iter().for_each(|cursor| out.number(*cursor));
}

/// A statement to run.
pub struct Execute<'a> {
    pub sql: &'a str,
    pub parsed: &'a Parsed,
    /// The number the server gave it, or 0.
    pub cursor: u16,
    pub rows: &'a [Cow<'a, [Value]>],
    /// How each of the parameters is declared, in the order of `rows`.
    pub declared: &'a [Declared],
    /// The server knows these declarations from last time.
    pub known: bool,
    /// How the columns should arrive. The statement was executed already then.
    pub define: Option<&'a [ColumnInfo]>,
    pub prefetch: u32,
    /// Whether the server commits when it worked.
    pub commits: bool,
}

mod option {
    pub const PARSE: u32 = 0x1;
    pub const BIND: u32 = 0x8;
    pub const DEFINE: u32 = 0x10;
    pub const EXECUTE: u32 = 0x20;
    pub const FETCH: u32 = 0x40;
    pub const COMMIT: u32 = 0x100;
    pub const PLSQL_BIND: u32 = 0x400;
    pub const NOT_PLSQL: u32 = 0x8000;
}

impl Execute<'_> {
    fn is_query(&self) -> bool {
        self.parsed.kind == StatementKind::Query
    }

    fn runs(&self) -> u32 {
        if self.is_query() { self.prefetch } else { self.rows.len().max(1) as u32 }
    }

    pub fn write(&self, out: &mut Output, caps: &Capabilities, sequence: u8) -> Result<()> {
        if self.known && self.cursor != 0 && self.define.is_none() {
            return self.write_again(out, caps, sequence);
        }
        call(out, caps, function::EXECUTE, sequence);
        let parses = self.cursor == 0;
        let defines = self.define.unwrap_or_default();
        let binds = if self.define.is_some() { &[] } else { &self.parsed.binds[..] };
        let plsql = self.parsed.kind == StatementKind::PlSql;
        let mut options = if plsql { 0 } else { option::NOT_PLSQL };
        for (option, wanted) in [
            (option::PARSE, parses),
            (option::DEFINE, self.define.is_some()),
            (option::EXECUTE, self.define.is_none()),
            (option::FETCH, self.is_query() && self.prefetch > 0),
            (option::BIND, !binds.is_empty()),
            (option::PLSQL_BIND, plsql && !binds.is_empty()),
            (option::COMMIT, self.commits),
        ] {
            options |= if wanted { option } else { 0 };
        }
        const MOST_LONG: u32 = 0x7fff_ffff;

        out.number(options);
        out.number(self.cursor);
        out.pointer(if parses { self.sql.len() } else { 0 });
        // What follows is a list of pointers and sizes. Most are for things not used here.
        out.pointer(13);
        out.zeros(3);
        out.number(self.runs());
        out.number(MOST_LONG);
        out.pointer(binds.len());
        out.zeros(5);
        out.pointer(defines.len());
        out.zeros(2);
        out.u8(1);
        out.zeros(5);
        // Counts of rows for each run of a batch.
        if caps.since_12_1() {
            out.zeros(3);
        }
        if caps.since_12_2() {
            out.zeros(5);
        }
        if caps.since_12_2_1() {
            out.zeros(2);
        }
        if parses {
            out.bytes(self.sql.as_bytes());
        }
        out.number(u32::from(parses));
        out.number(if self.is_query() && parses { 0 } else { self.runs() });
        out.zeros(5);
        out.number(u32::from(self.is_query()));
        out.zeros(1);
        out.zeros(4);

        for column in defines {
            let mut ty = match column.oracle_type {
                // Version 11 doesn't know this of a `LONG`.
                OracleType::Clob if column.whole => Declared::new(OracleType::Varchar, MOST_LONG),
                // As a `LONG RAW`, versions 19 and 21 sometimes send nothing of a value that is there.
                OracleType::Blob if column.whole => Declared::new(OracleType::Raw, MOST_LONG),
                ty => Declared::new(ty, column.size),
            };
            let lob = if ty.ty.is_lob() { column.size } else { 0 };
            ty.wide = column.national;
            declare(out, caps, &ty, lob);
        }
        for param in binds {
            let declared = &self.declared[*param];
            let is_vector = declared.ty == OracleType::Vector;
            declare(out, caps, declared, if is_vector { declared.size } else { 0 });
        }
        if binds.is_empty() { Ok(()) } else { self.write_rows(out, caps) }
    }

    /// The server still has the statement, and how its parameters were declared.
    fn write_again(&self, out: &mut Output, caps: &Capabilities, sequence: u8) -> Result<()> {
        let fetches = self.is_query() && self.prefetch > 0;
        let function = if fetches { function::REEXECUTE_AND_FETCH } else { function::REEXECUTE };
        call(out, caps, function, sequence);
        out.number(self.cursor);
        out.number(self.runs());
        out.number(if fetches { option::EXECUTE } else { 0 });
        out.number(u32::from(self.commits));
        self.write_rows(out, caps)
    }

    fn write_rows(&self, out: &mut Output, caps: &Capabilities) -> Result<()> {
        // What `RETURNING` fills has no value to send, but what a block fills has an empty one.
        let sent = &self.parsed.binds[..self.parsed.sent];
        if sent.is_empty() {
            return Ok(());
        }
        // The longest values have to be the last ones.
        let is_long = |param: usize| {
            self.parsed.kind != StatementKind::PlSql
                && matches!(self.declared[param].ty, OracleType::Varchar | OracleType::Raw)
                && self.declared[param].size > caps.longest_text
        };
        for row in self.rows {
            out.u8(message::ROW_DATA);
            for long in [false, true] {
                for param in sent.iter().filter(|param| is_long(**param) == long) {
                    let declared = &self.declared[*param];
                    match &row[*param] {
                        Value::String(text) if declared.wide => {
                            let units = text.encode_utf16().flat_map(u16::to_be_bytes);
                            out.bytes(&units.collect::<Vec<_>>());
                        }
                        value => write_value(out, value, declared.ty)?,
                    }
                }
            }
        }
        Ok(())
    }
}

/// Tells the type of a parameter, or the one a column should arrive as. `with_locator` is how
/// much of a LOB comes together with its locator.
fn declare(out: &mut Output, caps: &Capabilities, declared: &Declared, with_locator: u32) {
    const HAS_INDICATOR: u8 = 1;
    const PREFETCH: u32 = 0x200_0000;
    let Declared { ty, size, wide, object } = declared;
    let (ty, size) = (*ty, *size);
    out.u8(ty as u8);
    out.u8(HAS_INDICATOR);
    // Precision and scale.
    out.zeros(2);
    out.number(if ty.is_lob() { size.max(112) } else { size });
    out.zeros(1);
    let comes_with_more = ty.is_lob() && ty != OracleType::Bfile;
    out.number(if comes_with_more { PREFETCH } else { 0 });
    match object {
        Some(object) => {
            out.sized_bytes(object.id());
            out.number(object.version());
        }
        None => out.zeros(2),
    }
    out.number(if ty.is_text() { UTF8 } else { 0 });
    out.u8(match (ty.is_text(), wide) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    });
    out.number(with_locator);
    if caps.since_12_2() {
        out.zeros(1);
    }
}

const TOP_LEVEL: u32 = 1;

fn write_value(out: &mut Output, value: &Value, ty: OracleType) -> Result<()> {
    match value {
        Value::InOut(value, _) => return write_value(out, value, ty),
        Value::Cursor(_) => {
            return Err(Error::Data("a cursor can't be sent back to the server".to_owned()));
        }
        // It has two bytes elsewhere.
        // Nothing of an object, which is on the highest level.
        Value::NullObject(_) | Value::OutObject(_) => {
            out.zeros(5);
            out.number(TOP_LEVEL);
        }
        Value::Object(object) => {
            /// What follows is an id, and something that is the same for all of them.
            const ID: [u8; 4] = [0, 34, 0x02, 0x08];
            const REST: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1];
            let image = object.to_image()?;
            out.sized_bytes(&[&ID[..], object.ty().id(), &REST].concat());
            out.zeros(3);
            out.size(image.len());
            out.number(TOP_LEVEL);
            out.bytes(&image);
        }
        Value::Vector(vector) => {
            // It is sent as the contents of a LOB that is nowhere.
            const LOCATOR: [u8; 11] = [40, 0, 38, 0, 4, 0x61, 0x08, 0, 0, 0, 1];
            let bytes = vector.to_bytes()?;
            out.number(40u32);
            out.raw(&LOCATOR);
            out.raw(&(bytes.len() as u64).to_be_bytes());
            out.zeros(22);
            out.bytes(&bytes);
        }
        Value::Null | Value::NullOf(_) | Value::Out(..) if ty == OracleType::Boolean => {
            out.raw(&[0xfd, 1]);
        }
        // One that isn't open has the number 0.
        Value::Null | Value::NullOf(_) | Value::Out(..) if ty == OracleType::Cursor => {
            out.raw(&[1, 0]);
        }
        Value::Null | Value::NullOf(_) | Value::Out(..) => out.u8(0),
        Value::String(text) => out.bytes(text.as_bytes()),
        Value::Bytes(bytes) => out.bytes(bytes),
        Value::Integer(number) => out.bytes(crate::Number::from(*number).as_bytes()),
        Value::Number(number) => out.bytes(number.as_bytes()),
        Value::Float(number) => out.bytes(&float_bytes(*number)),
        Value::Boolean(true) => out.bytes(&[1, 1]),
        Value::Boolean(false) => out.bytes(&[0]),
        Value::Date(date) => {
            date.check()?;
            out.bytes(&date.date_bytes());
        }
        Value::Timestamp(date) => {
            date.check()?;
            let mut bytes = date.date_bytes().to_vec();
            bytes.extend(date.nanosecond.to_be_bytes());
            if date.zone.is_some() {
                bytes.extend(date.zone_bytes());
            }
            out.bytes(&bytes);
        }
        Value::Interval(interval) => out.bytes(&interval.to_bytes()?),
        Value::YearMonth(interval) => out.bytes(&interval.to_bytes()?),
        Value::Lob(lob) => {
            out.size(lob.locator.len());
            out.bytes(&lob.locator);
        }
    }
    Ok(())
}

/// The bytes sort as the numbers do: the sign is the other way round, and negative numbers
/// have every bit changed. Oracle compares them as they are, so what is equal needs one form.
pub fn float_bytes(number: f64) -> [u8; 8] {
    let bits = match number {
        0.0 => 0.0_f64.to_bits(),
        n if n.is_nan() => 0x7ff8 << 48,
        n => n.to_bits(),
    };
    let bits = if bits >> 63 == 0 { bits | 1 << 63 } else { !bits };
    bits.to_be_bytes()
}

/// The same for the shorter ones.
pub fn float32_bytes(number: f32) -> [u8; 4] {
    let bits = match number {
        0.0 => 0.0_f32.to_bits(),
        n if n.is_nan() => 0x7fc0 << 16,
        n => n.to_bits(),
    };
    let bits = if bits >> 31 == 0 { bits | 1 << 31 } else { !bits };
    bits.to_be_bytes()
}

pub fn read_float(bytes: &[u8]) -> Result<f64> {
    if let Ok(bytes) = <[u8; 8]>::try_from(bytes) {
        let bits = u64::from_be_bytes(bytes);
        return Ok(f64::from_bits(if bits >> 63 == 1 { bits & !(1 << 63) } else { !bits }));
    }
    if let Ok(bytes) = <[u8; 4]>::try_from(bytes) {
        let bits = u32::from_be_bytes(bytes);
        return Ok(f32::from_bits(if bits >> 31 == 1 { bits & !(1 << 31) } else { !bits }).into());
    }
    Err(Error::Data(format!("{bytes:?} isn't a floating point number")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats() {
        assert_eq!(float_bytes(-0.0), float_bytes(0.0));
        assert_eq!(float_bytes(-f64::NAN), [0xff, 0xf8, 0, 0, 0, 0, 0, 0]);
        for number in [0.0, 1.5, -1.5, f64::MAX, f64::MIN_POSITIVE, f64::NEG_INFINITY] {
            let back = read_float(&float_bytes(number)).unwrap();
            assert_eq!(back.to_bits(), number.to_bits());
        }
        assert_eq!(read_float(&[0xbf, 0xc0, 0, 0]).unwrap(), 1.5);
        assert!(read_float(&[1]).is_err());
    }
}
