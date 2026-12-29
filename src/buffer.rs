//! Reading and writing the pieces that messages are made of.

use std::ops::Range;

use crate::error::{Error, Result};

/// The longest value whose length fits in one byte. Longer ones are sent in chunks.
const SHORT: usize = 252;
/// Follows a value sent in chunks.
const CHUNKED: u8 = 254;
const NULL: u8 = 255;

/// What has arrived of a response. More is added while it is read, so whoever reads marks
/// how far everything was understood, and goes back there when something is missing.
#[derive(Debug, Default)]
pub struct Input {
    data: Vec<u8>,
    at: usize,
    mark: usize,
    /// See [`keeping`](Self::keeping).
    keeps: bool,
    /// See [`Capabilities::large_chunks`](crate::capabilities::Capabilities).
    pub small_chunks: bool,
}

impl Input {
    pub fn new(data: Vec<u8>) -> Self {
        Input { data, ..Input::default() }
    }

    /// If `keeps`, what was used stays, for somebody who knows where in there the values are.
    pub fn keeping(keeps: bool) -> Self {
        Input { keeps, ..Input::default() }
    }

    pub fn extend(&mut self, more: &[u8]) {
        if self.mark > 0 && !self.keeps {
            self.data.drain(..self.mark);
            self.at -= self.mark;
            self.mark = 0;
        }
        self.data.extend_from_slice(more);
    }

    /// Everything up to here was used, and won't be read again.
    pub fn mark(&mut self) {
        self.mark = self.at;
    }

    pub fn back(&mut self) {
        self.at = self.mark;
    }

    pub fn left(&self) -> usize {
        self.data.len() - self.at
    }

    /// How far it was read.
    pub fn at(&self) -> usize {
        self.at
    }

    /// Everything that arrived, if it was [kept](Self::keeping).
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// What was read, from one place to another.
    pub fn part(&self, part: Range<usize>) -> &[u8] {
        &self.data[part]
    }

    /// Changes something that was read, and won't be again.
    pub fn part_mut(&mut self, part: Range<usize>) -> &mut [u8] {
        &mut self.data[part]
    }

    /// Goes on with a long value whose pieces are arriving, and puts them next to each other.
    /// `value` is where that is, as far as it goes. Only if everything is [kept](Self::keeping).
    pub fn gather(&mut self, value: &mut Range<usize>) -> Result<()> {
        loop {
            let length = self.chunk()?;
            if length > 0 {
                self.skip(length)?;
                let piece = self.at - length..self.at;
                if value.start == value.end {
                    *value = piece;
                } else {
                    self.data.copy_within(piece, value.end);
                    value.end += length;
                }
            }
            self.mark();
            if length == 0 {
                return Ok(());
            }
        }
    }

    pub fn take(&mut self, count: usize) -> Result<&[u8]> {
        if self.left() < count {
            return Err(Error::Incomplete);
        }
        self.at += count;
        Ok(&self.data[self.at - count..self.at])
    }

    /// The next byte, which stays.
    pub fn peek(&self) -> Result<u8> {
        self.data.get(self.at).copied().ok_or(Error::Incomplete)
    }

    pub fn skip(&mut self, count: usize) -> Result<()> {
        self.take(count).map(drop)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// Two bytes, the most significant first.
    pub fn u16(&mut self) -> Result<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn u16_le(&mut self) -> Result<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A number with its length in front. The highest bit of the length says it is negative.
    pub fn signed(&mut self) -> Result<i64> {
        let length = self.u8()?;
        let bytes = usize::from(length & 0x7f);
        if bytes > 8 {
            return Err(Error::Protocol(format!("a number can't have {bytes} bytes")));
        }
        let number = self.take(bytes)?.iter().fold(0, |sum, b| (sum << 8) | i64::from(*b));
        Ok(if length & 0x80 == 0 { number } else { number.wrapping_neg() })
    }

    pub fn number(&mut self) -> Result<u64> {
        self.signed().map(i64::cast_unsigned)
    }

    /// The same as a size or a count.
    pub fn size(&mut self) -> Result<usize> {
        let size = self.signed()?;
        usize::try_from(size).map_err(|_| Error::Protocol(format!("{size} isn't a size")))
    }

    pub fn skip_numbers(&mut self, count: usize) -> Result<()> {
        (0..count).try_for_each(|_| self.signed().map(drop))
    }

    /// The length of a value, or `None` for NULL. The value comes in chunks if it is
    /// `Some(Err)`.
    pub fn length(&mut self) -> Result<Option<Length>> {
        Ok(match self.u8()? {
            0 | NULL => None,
            CHUNKED => Some(Length::Chunked),
            length => Some(Length::Bytes(length.into())),
        })
    }

    /// A value that is short and here as a whole, `Some(None)` if it is NULL. Otherwise nothing
    /// was read.
    pub fn short(&mut self) -> Option<Option<Range<usize>>> {
        let length = *self.data.get(self.at)?;
        match length {
            0 | NULL => {
                self.at += 1;
                Some(None)
            }
            1..=253 => {
                let start = self.at + 1;
                let end = start + usize::from(length);
                if end > self.data.len() {
                    return None;
                }
                self.at = end;
                Some(Some(start..end))
            }
            CHUNKED => None,
        }
    }

    /// A value with its length in front.
    pub fn bytes(&mut self) -> Result<Option<Vec<u8>>> {
        match self.length()? {
            None => Ok(None),
            Some(Length::Bytes(length)) => self.take(length).map(|b| Some(b.to_vec())),
            Some(Length::Chunked) => {
                let mut all = Vec::new();
                loop {
                    let length = self.chunk()?;
                    if length == 0 {
                        return Ok(Some(all));
                    }
                    all.extend_from_slice(self.take(length)?);
                }
            }
        }
    }

    /// The length of the next piece of a long value. The last one is 0.
    pub fn chunk(&mut self) -> Result<usize> {
        if self.small_chunks { self.u8().map(usize::from) } else { self.size() }
    }

    /// A value that has a second length in front, which is 0 if the rest isn't there.
    pub fn sized_bytes(&mut self) -> Result<Option<Vec<u8>>> {
        if self.size()? == 0 { Ok(None) } else { self.bytes() }
    }

    pub fn sized_text(&mut self) -> Result<String> {
        text(self.sized_bytes()?.unwrap_or_default())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Length {
    Bytes(usize),
    Chunked,
}

pub fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::Data("a text isn't UTF-8".to_owned()))
}

/// A message to send.
#[derive(Debug, Default)]
pub struct Output {
    pub data: Vec<u8>,
    /// See [`Input::small_chunks`].
    pub small_chunks: bool,
    /// The place in a pipeline of the call that is written, or 0 outside of one.
    pub token: u32,
}

impl Output {
    pub fn u8(&mut self, value: u8) {
        self.data.push(value);
    }

    pub fn u16(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_be_bytes());
    }

    pub fn u16_le(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_be_bytes());
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    pub fn zeros(&mut self, count: usize) {
        self.data.resize(self.data.len() + count, 0);
    }

    /// A number with its length in front.
    pub fn number(&mut self, value: impl Into<u64>) {
        let value = value.into();
        let length = match value {
            0 => 0,
            1..=0xff => 1,
            0x100..=0xffff => 2,
            0x1_0000..=0xffff_ffff => 4,
            _ => 8,
        };
        self.u8(length);
        self.raw(&value.to_be_bytes()[8 - usize::from(length)..]);
    }

    pub fn size(&mut self, value: usize) {
        self.number(value as u64);
    }

    /// Whether something follows later in the message, and its size.
    pub fn pointer(&mut self, size: usize) {
        self.u8((size > 0).into());
        self.size(size);
    }

    /// A value that has a second length in front.
    pub fn sized_bytes(&mut self, bytes: &[u8]) {
        self.size(bytes.len());
        self.bytes(bytes);
    }

    /// A value with its length in front.
    pub fn bytes(&mut self, bytes: &[u8]) {
        const LARGE: usize = 32_767;
        /// What other drivers use for old servers.
        const SMALL: usize = 64;
        if bytes.len() <= SHORT {
            self.u8(bytes.len() as u8);
            return self.raw(bytes);
        }
        self.u8(CHUNKED);
        for chunk in bytes.chunks(if self.small_chunks { SMALL } else { LARGE }) {
            if self.small_chunks {
                self.u8(chunk.len() as u8);
            } else {
                self.size(chunk.len());
            }
            self.raw(chunk);
        }
        self.u8(0);
    }

    /// A name, its value and a flag, as they are sent when logging in.
    pub fn pair(&mut self, name: &str, value: &str, flag: u32) {
        self.size(name.len());
        self.bytes(name.as_bytes());
        self.size(value.len());
        if !value.is_empty() {
            self.bytes(value.as_bytes());
        }
        self.number(flag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for value in [0, 1, 255, 256, 65_535, 65_536, 1 << 32, 1 << 62] {
            let mut out = Output::default();
            out.number(value);
            assert_eq!(Input::new(out.data).number().unwrap(), value);
        }
        assert_eq!(Input::new(vec![0x81, 5]).signed().unwrap(), -5);
    }

    #[test]
    fn values() {
        for size in [1, 252, 253, 32_767, 32_768, 100_000] {
            let value = vec![7; size];
            let mut out = Output::default();
            out.bytes(&value);
            assert_eq!(Input::new(out.data).bytes().unwrap(), Some(value));
        }
        assert_eq!(Input::new(vec![255]).bytes().unwrap(), None);
    }

    #[test]
    fn going_on_when_more_arrives() {
        let mut input = Input::new(vec![1, 2, 3]);
        input.skip(1).unwrap();
        input.mark();
        input.skip(1).unwrap();
        assert!(matches!(input.take(2), Err(Error::Incomplete)));
        input.back();
        input.extend(&[4]);
        assert_eq!(input.take(3).unwrap(), [2, 3, 4]);
        assert_eq!(input.left(), 0);
    }
}
