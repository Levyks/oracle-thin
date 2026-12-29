//! What each side can do. Both send a list of bytes with a meaning for each place.

/// The newest field version this driver knows, of Oracle 23.4.
pub const FIELD_VERSION: u8 = 24;

/// What a server of some version sends or expects.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    /// The one that both sides know.
    field_version: u8,
    /// The one of the server itself.
    server: u8,
    /// Whether `NCHAR` is UTF-16, and not UTF-8.
    pub national_utf16: bool,
    /// The most bytes of a text in SQL. A longer one is sent like a `LONG`.
    pub longest_text: u32,
    /// Whether the pieces of a long value can be longer than a byte says.
    pub large_chunks: bool,
}

impl Capabilities {
    /// `server` is what it could do when it was compiled, and `running` what it can do as it runs.
    pub fn new(server: &[u8], running: &[u8], national_charset: u16) -> Self {
        let has = |place: usize, flag| server.get(place).is_some_and(|b: &u8| b & flag != 0);
        let large_chunks = has(37, 0x20);
        let server = server.get(7).copied().unwrap_or_default();
        let long = running.get(6).is_some_and(|b| b & 0x04 != 0);
        Capabilities {
            longest_text: if long { 32_767 } else { 4000 },
            large_chunks,
            field_version: server.min(FIELD_VERSION),
            server,
            national_utf16: national_charset == 2000,
        }
    }

    /// What this driver can do, for a server that didn't say yet what it can.
    pub fn of_driver() -> Self {
        Capabilities {
            longest_text: 32_767,
            large_chunks: true,
            field_version: FIELD_VERSION,
            server: FIELD_VERSION,
            national_utf16: true,
        }
    }

    /// Speaks as an older driver does, so that the server does too.
    pub fn at_most(self, field_version: u8) -> Self {
        Capabilities { field_version: self.field_version.min(field_version), ..self }
    }

    /// Version 11.2 has 6. The end of a call has more since then, and so has a statement.
    pub fn since_12_1(&self) -> bool {
        self.field_version >= 7
    }

    pub fn since_12_2(&self) -> bool {
        self.field_version >= 8
    }

    pub fn since_12_2_1(&self) -> bool {
        self.field_version >= 9
    }

    /// Whether the end of a call has two more numbers. Servers since 20 send them to older
    /// drivers too.
    pub fn longer_ends(&self) -> bool {
        self.server >= 14
    }

    /// Servers before 23 turn the text of a long `CLOB` into UTF-8 piece by piece, and destroy each
    /// letter outside of the first 65,536, such as an emoji, that is on the border of two pieces. If
    /// it is asked for like that of an `NCLOB`, it comes as it is, which is UTF-16.
    pub fn breaks_letters(&self) -> bool {
        self.national_utf16 && self.server < 17
    }

    /// Version 11 does the same to the UTF-8 that is stored in a `CLOB`.
    pub fn breaks_stored_letters(&self) -> bool {
        self.national_utf16 && !self.since_12_1()
    }

    /// Since 23.1.
    pub fn domains(&self) -> bool {
        self.field_version >= 17
    }

    /// Whether several calls can be sent at once, and each has its place among them in it.
    pub fn pipelines(&self) -> bool {
        self.field_version >= 18
    }

    pub fn annotations(&self) -> bool {
        self.field_version >= 20
    }

    /// Since 23.4.
    pub fn vectors(&self) -> bool {
        self.field_version >= 24
    }

    /// The list for the time of compiling.
    pub fn compile_time(&self) -> [u8; 53] {
        let mut caps = [0; 53];
        for (place, value) in [
            // The version of SQL.
            (0, 6),
            // Ways to log in: O5LOGON, O7LOGON, long identifiers and long passwords.
            (4, 0x08 | 0x02 | 0x20 | 0x40 | 0x80),
            (7, self.field_version),
            // The server converts what a query defines.
            (8, 1),
            (9, 1),
            // Bit vectors, the status at the end of a call, and indicators.
            (15, 0x20 | 0x01 | 0x08),
            (16, 0x10 | 0x80),
            (17, 3),
            (18, 7),
            (19, 3),
            (21, 1),
            // LOBs: 8 byte sizes, encodings, prefetched data and lengths, temporary sizes.
            (23, 0x01 | 0x02 | 0x04 | 0x40 | 0x08 | 0x80),
            (26, 0x04),
            (27, 1),
            // Processes of the server's own pool.
            (31, 0x10),
            (34, 12),
            // Large chunks. A block that returns the rows of a cursor is an error of its own.
            (37, if self.large_chunks { 0x20 | 0x80 | 0x08 } else { 0 }),
            (39, 8),
            (40, 0x04 | 0x40),
            (42, 0x01 | 0x04),
            // Tokens, pipelines and vectors, also binary and sparse ones.
            (44, 0x02 | 0x04 | 0x08),
            (52, 0x01 | 0x02),
        ] {
            caps[place] = value;
        }
        caps
    }

    /// The list for the time of running: values of 32 KB, and no copying.
    pub const RUN_TIME: [u8; 11] = [2, 0, 0, 0, 0, 0, 0x01 | 0x04, 0, 0, 0, 0];
}
