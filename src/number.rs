use std::fmt;
use std::str::FromStr;

use crate::error::Error;

/// A `NUMBER`, exactly as the database has it: up to 40 digits, and an exponent.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Number {
    /// The exponent, and then the digits in pairs. Both are changed for a negative number,
    /// so that the bytes sort as the numbers do.
    bytes: [u8; Number::MOST],
    length: u8,
}

/// The parts of a number: its value is the sum of `pairs[i] * 100^(exponent - i)`.
struct Parts<'a> {
    negative: bool,
    exponent: i32,
    pairs: &'a [u8],
}

impl Parts<'_> {
    fn pair(&self, index: usize) -> u8 {
        let byte = self.pairs[index];
        if self.negative { 101 - byte } else { byte - 1 }
    }
}

impl Number {
    const MOST: usize = 22;
    const ZERO: u8 = 128;
    /// Ends most negative numbers, so that they sort before the ones with more digits.
    const END: u8 = 102;

    /// Reads it from the bytes the database keeps.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let bad = || Error::Data(format!("{bytes:?} isn't a number"));
        let digits = match bytes {
            [Self::ZERO] => return Ok(Self::build(bytes)),
            [first, digits @ ..] if !digits.is_empty() && bytes.len() <= Self::MOST => {
                if *first < Self::ZERO && digits.last() == Some(&Self::END) {
                    &digits[..digits.len() - 1]
                } else {
                    digits
                }
            }
            // Infinity, which only very old programs could store, and nothing at all.
            _ => return Err(bad()),
        };
        let least = if bytes[0] < Self::ZERO { 2 } else { 1 };
        // Without stopping early, the compiler can look at many at once.
        let fine = digits.iter().fold(true, |fine, b| fine & (b.wrapping_sub(least) < 100));
        if fine { Ok(Self::build(bytes)) } else { Err(bad()) }
    }

    fn build(all: &[u8]) -> Self {
        let mut bytes = [0; Self::MOST];
        bytes[..all.len()].copy_from_slice(all);
        Number { bytes, length: all.len() as u8 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length.into()]
    }

    fn parts(&self) -> Parts<'_> {
        let bytes = self.as_bytes();
        let negative = bytes[0] < Self::ZERO;
        let first = if negative { !bytes[0] } else { bytes[0] };
        let mut pairs = &bytes[1..];
        if negative && pairs.last() == Some(&Self::END) {
            pairs = &pairs[..pairs.len() - 1];
        }
        Parts { negative, exponent: i32::from(first) - 193, pairs }
    }

    /// The number, if it is whole and fits.
    pub fn to_i64(&self) -> Option<i64> {
        self.to_i128()?.try_into().ok()
    }

    pub fn to_i128(&self) -> Option<i128> {
        let parts = self.parts();
        if parts.pairs.is_empty() {
            return Some(0);
        }
        let places = usize::try_from(parts.exponent + 1).ok()?;
        if places <= 9 && parts.pairs.len() <= places {
            // It fits in 64 bits, which are quicker.
            let sum =
                (0..parts.pairs.len()).fold(0_i64, |sum, i| sum * 100 + i64::from(parts.pair(i)));
            let sum = sum * 100_i64.pow((places - parts.pairs.len()) as u32);
            return Some(i128::from(if parts.negative { -sum } else { sum }));
        }
        if parts.pairs.len() > places || places > 19 {
            return None;
        }
        let pair = |i| if i < parts.pairs.len() { i128::from(parts.pair(i)) } else { 0 };
        let number = (0..places).fold(0, |sum, i| sum * 100 + pair(i));
        Some(if parts.negative { -number } else { number })
    }

    /// The number times 10^`scale`, if that is whole and fits.
    #[cfg(feature = "arrow")]
    pub(crate) fn scaled(&self, scale: i8) -> Option<i128> {
        let parts = self.parts();
        let count = parts.pairs.len();
        let mut number = 0_i128;
        for i in 0..count {
            number = number.checked_mul(100)?.checked_add(parts.pair(i).into())?;
        }
        let power = 2 * (parts.exponent + 1 - count as i32) + i32::from(scale);
        let factor = 10_i128.checked_pow(power.unsigned_abs());
        let number = match factor {
            _ if number == 0 => 0,
            Some(factor) if power >= 0 => number.checked_mul(factor)?,
            Some(factor) if number % factor == 0 => number / factor,
            _ => return None,
        };
        Some(if parts.negative { -number } else { number })
    }

    /// The nearest number of this type.
    pub fn to_f64(&self) -> f64 {
        /// The powers of 10 that a `f64` has exactly.
        const POWERS: [f64; 23] = [
            1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
            1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
        ];
        let parts = self.parts();
        let count = parts.pairs.len();
        if count == 0 {
            return 0.0;
        }
        // With up to 15 digits and such a power, both are exact, so only one step rounds.
        let power = 2 * (parts.exponent + 1 - count as i32);
        if let Some(scale) = POWERS.get(power.unsigned_abs() as usize)
            && count <= 8
        {
            let digits = (0..count).fold(0_u64, |sum, i| sum * 100 + u64::from(parts.pair(i)));
            if digits < 1 << 53 {
                let digits = digits as f64;
                let number = if power < 0 { digits / scale } else { digits * scale };
                return if parts.negative { -number } else { number };
            }
        }
        // The digits as they are, and how many zeros follow them.
        let mut text = Text::default();
        if parts.negative {
            text.push(b"-");
        }
        (0..count).for_each(|i| text.push(&two_digits(parts.pair(i))));
        text.push(if power < 0 { b"e-" } else { b"e" });
        let power = power.unsigned_abs() as u8;
        text.push(&[b'0' + power / 100]);
        text.push(&two_digits(power % 100));
        text.as_str().parse().expect("it is written like a number")
    }

    fn whole(negative: bool, size: u64) -> Self {
        // The pairs of digits, from the last to the first, without the zeros at the end.
        let (mut pairs, mut count, mut zeros) = ([0; 10], 0, 0);
        let mut rest = size;
        while rest > 0 {
            let pair = (rest % 100) as u8;
            rest /= 100;
            if count == 0 && pair == 0 {
                zeros += 1;
            } else {
                pairs[count] = pair;
                count += 1;
            }
        }
        if count == 0 {
            return Self::build(&[Self::ZERO]);
        }
        let exponent = 192 + (count + zeros) as u8;
        let mut bytes = [0; Self::MOST];
        bytes[0] = if negative { !exponent } else { exponent };
        for (byte, pair) in bytes[1..].iter_mut().zip(pairs[..count].iter().rev()) {
            *byte = if negative { 101 - pair } else { pair + 1 };
        }
        let mut length = 1 + count;
        if negative {
            bytes[length] = Self::END;
            length += 1;
        }
        Number { bytes, length: length as u8 }
    }

    /// `digits` has one digit in each byte, and the first belongs to `10^(point - 1)`.
    fn from_digits(negative: bool, digits: &[u8], point: i32) -> Option<Self> {
        let first = digits.iter().position(|d| *d != 0);
        let Some(first) = first else { return Some(Self::build(&[Self::ZERO])) };
        let last = digits.iter().rposition(|d| *d != 0)?;
        let digits = &digits[first..=last];
        let mut point = point - first as i32;
        // The pairs start at the point, so the first one may need a zero in front.
        let odd = point.rem_euclid(2) == 1;
        point += i32::from(odd);
        let digit = |i: usize| match i.checked_sub(odd.into()) {
            Some(i) => digits.get(i).copied().unwrap_or(0),
            None => 0,
        };
        let pairs = (digits.len() + usize::from(odd)).div_ceil(2);
        let exponent = u8::try_from(point / 2 + 192).ok().filter(|e| *e >= Self::ZERO)?;
        if pairs > 20 {
            return None;
        }
        let mut bytes = [0; Self::MOST];
        bytes[0] = if negative { !exponent } else { exponent };
        for (i, byte) in bytes[1..=pairs].iter_mut().enumerate() {
            let pair = digit(2 * i) * 10 + digit(2 * i + 1);
            *byte = if negative { 101 - pair } else { pair + 1 };
        }
        let mut length = 1 + pairs;
        if negative && pairs < 20 {
            bytes[length] = Self::END;
            length += 1;
        }
        Some(Number { bytes, length: length as u8 })
    }
}

macro_rules! whole {
    ($($t:ty)*) => { $(
        impl From<$t> for Number {
            fn from(value: $t) -> Self {
                #[allow(unused_comparisons, reason = "some of the types have no sign")]
                let negative = value < 0;
                let size = if negative { (value as u64).wrapping_neg() } else { value as u64 };
                Number::whole(negative, size)
            }
        }
    )* };
}
whole!(i32 u32 i64 u64);

/// `-12.50`, `1e-7` and so on. More than 40 digits, which would be rounded, are an error.
impl FromStr for Number {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || Error::Data(format!("`{text}` isn't a number that Oracle can hold"));
        let (negative, rest) = match text.as_bytes() {
            [b'-', rest @ ..] => (true, rest),
            [b'+', rest @ ..] => (false, rest),
            rest => (false, rest),
        };
        let mantissa = rest.iter().position(|b| matches!(b, b'e' | b'E')).unwrap_or(rest.len());
        let (mantissa, exponent) = rest.split_at(mantissa);
        let exponent: i32 = match exponent {
            [] => 0,
            [_, number @ ..] => {
                let number = std::str::from_utf8(number).ok().and_then(|n| n.parse().ok());
                number.filter(|n: &i32| n.unsigned_abs() < 1000).ok_or_else(bad)?
            }
        };
        let mut digits = Vec::with_capacity(mantissa.len());
        let mut point = None;
        for byte in mantissa {
            match byte {
                b'0'..=b'9' => digits.push(byte - b'0'),
                b'.' if point.is_none() => point = Some(digits.len()),
                _ => return Err(bad()),
            }
        }
        if digits.is_empty() || digits.len() > 1000 {
            return Err(bad());
        }
        let point = point.unwrap_or(digits.len()) as i32;
        Number::from_digits(negative, &digits, point + exponent).ok_or_else(bad)
    }
}

fn two_digits(pair: u8) -> [u8; 2] {
    [b'0' + pair / 10, b'0' + pair % 10]
}

/// A number while it is written. This is much quicker than writing each part with `write!`.
struct Text {
    /// Room for 40 digits, 130 places before them, a sign and a point.
    bytes: [u8; 192],
    length: usize,
}

impl Default for Text {
    fn default() -> Self {
        Text { bytes: [b'0'; 192], length: 0 }
    }
}

impl Text {
    fn push(&mut self, more: &[u8]) {
        self.bytes[self.length..self.length + more.len()].copy_from_slice(more);
        self.length += more.len();
    }

    /// Whatever isn't written yet is a zero.
    fn zeros(&mut self, count: usize) {
        self.length += count;
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.length]).expect("it has only digits")
    }
}

/// Without an exponent, however large or small it is.
impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts = self.parts();
        let count = parts.pairs.len();
        let mut text = Text::default();
        if parts.negative {
            text.push(b"-");
        }
        // How many of the pairs are before the point.
        let places = usize::try_from(parts.exponent + 1).unwrap_or(0);
        if count == 0 || places == 0 {
            text.push(b"0");
        }
        for i in 0..places.min(count) {
            let digits = two_digits(parts.pair(i));
            text.push(if i == 0 && digits[0] == b'0' { &digits[1..] } else { &digits });
        }
        text.zeros(2 * places.saturating_sub(count));
        if count > places {
            text.push(b".");
            // Zeros between the point and the first digit.
            text.zeros(2 * usize::try_from(-parts.exponent - 1).unwrap_or(0));
            for i in places..count {
                let digits = two_digits(parts.pair(i));
                // Only the last pair can end with a zero.
                text.push(if i + 1 == count && digits[1] == b'0' { &digits[..1] } else { &digits });
            }
        }
        f.write_str(text.as_str())
    }
}

impl fmt::Debug for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_the_database_writes_them() {
        // From `DUMP`.
        for (text, bytes) in [
            ("0", &[128][..]),
            ("1", &[193, 2]),
            ("5", &[193, 6]),
            ("123", &[194, 2, 24]),
            ("100", &[194, 2]),
            ("123456", &[195, 13, 35, 57]),
            ("0.05", &[192, 6]),
            ("0.5", &[192, 51]),
            ("0.001", &[191, 11]),
            ("1.5", &[193, 2, 51]),
            ("-1", &[62, 100, 102]),
            ("-123.45", &[61, 100, 78, 56, 102]),
            ("-0.05", &[63, 96, 102]),
        ] {
            let number: Number = text.parse().unwrap();
            assert_eq!(number.as_bytes(), bytes, "{text}");
            assert_eq!(Number::from_bytes(bytes).unwrap().to_string(), text);
        }
    }

    #[test]
    fn back_and_forth() {
        let long = "1234567890123456789012345678901234567890";
        for text in [
            long,
            "-99999999999999999999999999999999999999",
            "0.0000000000000000000000000000000000001",
            "-0.1",
            "10.01",
            "0.00012",
            "9223372036854775807",
            "-9223372036854775808",
            "18446744073709551615",
        ] {
            let number: Number = text.parse().unwrap();
            let back = Number::from_bytes(number.as_bytes()).unwrap();
            assert_eq!(back.to_string(), text);
            assert_eq!(back.to_i64(), text.parse().ok(), "{text}");
        }
        let large: Number = "1e125".parse().unwrap();
        assert_eq!(large.to_string(), format!("1{}", "0".repeat(125)));
        assert_eq!(large.to_f64(), 1e125);
        assert_eq!("1e-130".parse::<Number>().unwrap().to_f64(), 1e-130);
        // What Oracle can't hold, which would arrive there as something else.
        for text in ["1e-131", "-1e-131", "1e-200", "1e126", &format!("3.{}", "3".repeat(39))] {
            assert!(text.parse::<Number>().is_err(), "{text}");
        }
        assert_eq!("-12.50".parse::<Number>().unwrap().to_string(), "-12.5");
        assert_eq!("000.0".parse::<Number>().unwrap(), Number::from(0));
        for number in [0, 1, -1, 100, 10_000, i64::MAX, i64::MIN] {
            assert_eq!(Number::from(number).to_i64(), Some(number));
            assert_eq!(Number::from(number), number.to_string().parse().unwrap());
        }
        assert_eq!(Number::from(u64::MAX).to_i128(), Some(u64::MAX.into()));
        assert_eq!("0.5".parse::<Number>().unwrap().to_i64(), None);
    }

    /// The quick ways give the same as the ones through text.
    #[test]
    fn quick_ways() {
        let mut state = 7_u64;
        let mut random = || {
            state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            state ^ (state >> 32)
        };
        for i in 0..200_000_u64 {
            let whole = (random() >> (i % 64)) as i64 * if i % 2 == 0 { 1 } else { -1 };
            let whole = if i % 5 == 0 { whole / 10_000 * 10_000 } else { whole };
            let number = Number::from(whole);
            assert_eq!(number, whole.to_string().parse().unwrap(), "{whole}");
            assert_eq!(number.to_i64(), Some(whole));
            // Rust reads the same text by itself.
            let text =
                format!("{}{}e{}", whole, random() % 1_000_000, (random() % 200) as i32 - 100);
            let number: Number = text.parse().unwrap();
            let expected: f64 = text.parse().unwrap();
            assert_eq!(number.to_f64(), expected, "{text}");
            assert_eq!(number.to_string().parse::<f64>().unwrap(), expected, "{text}");
            assert_eq!(number.to_string().parse::<Number>().unwrap(), number, "{text}");
        }
        for zero in ["0", "-0", "0e5"] {
            let zero: Number = zero.parse().unwrap();
            assert_eq!((zero.to_f64(), zero.to_i64(), &*zero.to_string()), (0.0, Some(0), "0"));
        }
        // Each number of digits before and after the point, compared with the text it came from.
        for whole in 0..=16 {
            for places in 0..=14 {
                for sign in ["", "-"] {
                    let digits = |count, start| -> String {
                        (0..count).map(|i| char::from(b'1' + ((i + start) % 9) as u8)).collect()
                    };
                    let whole = if whole == 0 { "0".to_owned() } else { digits(whole, 3) };
                    let zeros = "0".repeat(places / 2);
                    let point = if places > 0 {
                        format!(".{zeros}{}", digits(places, 5))
                    } else {
                        String::new()
                    };
                    if whole == "0" && places == 0 {
                        continue;
                    }
                    let text = format!("{sign}{whole}{point}");
                    assert_eq!(text.parse::<Number>().unwrap().to_string(), text);
                }
            }
        }
        for number in [0, u64::MAX, 100, 1_000_000_000_000_000_000] {
            assert_eq!(Number::from(number), number.to_string().parse().unwrap());
        }
    }

    #[test]
    fn what_no_number_can_hold() {
        let long = format!("1.{}1", "0".repeat(45));
        for text in
            ["", "-", ".", "1.2.3", "abc", "1e", "1e200", "1e-2147483648", "NaN", " 1", &long]
        {
            assert!(text.parse::<Number>().is_err(), "{text}");
        }
        for bytes in [&[][..], &[0], &[255, 101], &[193, 0], &[193, 200], &[62, 1, 102]] {
            assert!(Number::from_bytes(bytes).is_err(), "{bytes:?}");
        }
    }
}
