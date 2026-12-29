use std::sync::Arc;

use crate::buffer::{Input, Output};
use crate::error::Result;
use crate::value::OracleType;

/// Where the database keeps a `CLOB` or a `BLOB`. It is only of use on the connection it
/// came from, and until its transaction ends.
#[derive(Clone)]
pub struct Lob {
    pub(crate) locator: Arc<[u8]>,
    pub(crate) ty: OracleType,
    pub(crate) size: Option<u64>,
}

impl std::fmt::Debug for Lob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lob")
            .field("ty", &self.ty)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Lob {
    /// `Clob`, `Blob` or `Bfile`.
    pub fn ty(&self) -> OracleType {
        self.ty
    }

    /// Its size when it was read: characters of a `CLOB`, as UTF-16 counts them, or bytes of a
    /// `BLOB`. The server doesn't say it of a `BFILE`, and of one that is a part of an object. For
    /// them, there is [`Connection::lob_size`](crate::Connection::lob_size).
    pub fn size(&self) -> Option<u64> {
        self.size
    }

    /// Whether its text is sent as UTF-16, and not as UTF-8.
    pub(crate) fn is_utf16(&self) -> bool {
        self.locator.get(6).is_some_and(|flags| flags & 0x80 != 0)
    }

    /// Whether it belongs to this connection, and not to a row.
    pub(crate) fn is_temporary(&self) -> bool {
        let has = |index: usize, flag: u8| self.locator.get(index).is_some_and(|b| b & flag != 0);
        // The first says that it only exists as a value.
        has(4, 0x40) || has(7, 0x01)
    }
}

/// Something to do with a LOB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Read {
        offset: u64,
        amount: u64,
    },
    Write {
        offset: u64,
    },
    CreateTemporary(OracleType),
    FreeTemporary,
    Size,
    Trim {
        size: u64,
    },
    /// A file has to be open while it is read.
    OpenFile,
    CloseFile,
    FileExists,
}

impl Operation {
    /// Whether the message has an amount, and so has the answer.
    pub fn has_amount(self) -> bool {
        use Operation::*;
        matches!(self, Read { .. } | CreateTemporary(_) | Size | Trim { .. } | OpenFile)
    }

    /// `locator` is only 40 zeros for a new one.
    pub fn write(self, out: &mut Output, locator: &[u8], data: &[u8]) {
        let creates = matches!(self, Operation::CreateTemporary(_));
        /// Until the session ends, or somebody frees it.
        const SESSION: u64 = 10;
        const ONLY_READS: u64 = 11;
        let asks = self == Operation::FileExists;
        let (code, source, target, amount): (u32, u64, u64, u64) = match self {
            Operation::Read { offset, amount } => (0x2, offset, 0, amount),
            Operation::Write { offset } => (0x40, offset, 0, 0),
            Operation::CreateTemporary(ty) => {
                (0x110, (ty == OracleType::Clob).into(), ty as u64, SESSION)
            }
            Operation::FreeTemporary => (0x111, 0, 0, 0),
            Operation::Size => (0x1, 0, 0, 0),
            Operation::Trim { size } => (0x20, 0, 0, size),
            Operation::OpenFile => (0x100, 0, 0, ONLY_READS),
            Operation::CloseFile => (0x200, 0, 0, 0),
            Operation::FileExists => (0x800, 0, 0, 0),
        };
        out.pointer(locator.len());
        out.u8(0);
        out.number(if creates { SESSION } else { 0 });
        // Short offsets, which nobody uses any more.
        out.number(0u32);
        out.number(0u32);
        out.u8(creates.into());
        out.u8(0);
        out.u8((creates || asks).into());
        out.number(code);
        out.u8(0);
        out.u8(0);
        out.number(source);
        out.number(target);
        out.u8(self.has_amount().into());
        out.zeros(6);
        out.raw(locator);
        if creates {
            out.number(crate::request::UTF8);
        }
        if !data.is_empty() {
            out.u8(crate::reply::message::LOB_DATA);
            out.bytes(data);
        }
        if self.has_amount() {
            out.number(amount);
        }
    }

    /// Reads what an answer has about it. Returns the locator, which may have changed, an amount, and
    /// whether what was asked is so.
    pub fn read(self, input: &mut Input, locator: usize) -> Result<(Vec<u8>, u64, bool)> {
        let locator = input.take(locator)?.to_vec();
        if matches!(self, Operation::CreateTemporary(_)) {
            // The character set, and flags.
            input.skip_numbers(1)?;
            input.skip(1)?;
        }
        let amount = if self.has_amount() { input.number()? } else { 0 };
        let is = self == Operation::FileExists && input.u8()? > 0;
        Ok((locator, amount, is))
    }
}
