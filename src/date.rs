use std::fmt;

use crate::error::Error;

/// A `DATE` or a `TIMESTAMP`. In Oracle both have a time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DateTime {
    /// Negative before the year 1, as -4712 is the first one Oracle has.
    pub year: i16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanosecond: u32,
    /// For `TIMESTAMP WITH TIME ZONE`. The other fields are in UTC then.
    pub zone: Option<Zone>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Zone {
    /// How far from UTC, in minutes.
    Offset(i16),
    /// The database's number for a region, such as `Europe/Lisbon`.
    Region(u16),
}

/// In Oracle's calendar, which is the older one until 1582.
fn month_length(year: i16, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year < 1583 || year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

/// How many minutes a zone such as `-03:00` is ahead of UTC. `None` if it has a name, as the
/// answer depends on the day then.
pub(crate) fn offset(zone: &str) -> Option<i16> {
    if matches!(zone, "UTC" | "GMT" | "Etc/UTC" | "Etc/GMT") {
        return Some(0);
    }
    let (hours, minutes) = zone.split_once(':')?;
    let part = |text: &str, most| text.parse::<i16>().ok().filter(|n| (0..most).contains(n));
    let total = part(hours.trim_start_matches(['+', '-']), 16)? * 60 + part(minutes, 60)?;
    Some(if hours.starts_with('-') { -total } else { total })
}

impl DateTime {
    pub(crate) fn from_bytes(bytes: &[u8], zoned: bool) -> Result<Self, Error> {
        let bad = || Error::Data(format!("{bytes:?} isn't a date"));
        let (date, rest) = bytes.split_first_chunk::<7>().ok_or_else(bad)?;
        let [century, year, month, day, hour, minute, second] = *date;
        let nanosecond = rest.first_chunk().copied().map_or(0, u32::from_be_bytes);
        let zone = match rest.get(4..6) {
            _ if !zoned => None,
            Some([0, 0]) | None => Some(Zone::Offset(0)),
            Some(zone) if zone[0] & 0x80 != 0 => {
                Some(Zone::Region(u16::from(zone[0] & 0x7f) << 6 | u16::from(zone[1]) >> 2))
            }
            Some(zone) => {
                Some(Zone::Offset((i16::from(zone[0]) - 20) * 60 + i16::from(zone[1]) - 60))
            }
        };
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || !(1..=24).contains(&hour)
            || !(1..=60).contains(&minute)
            || !(1..=60).contains(&second)
            || nanosecond > 999_999_999
        {
            return Err(bad());
        }
        Ok(DateTime {
            year: (i16::from(century) - 100) * 100 + i16::from(year) - 100,
            month,
            day,
            hour: hour - 1,
            minute: minute - 1,
            second: second - 1,
            nanosecond,
            zone,
        })
    }

    /// The server takes any numbers for these fields, and can't make sense of them later.
    pub(crate) fn check(&self) -> Result<(), Error> {
        const MOST_OFFSET: u16 = 16 * 60;
        let exists = (-4712..=9999).contains(&self.year)
            && self.year != 0
            && (1..=12).contains(&self.month)
            && (1..=month_length(self.year, self.month)).contains(&self.day)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
            && self.nanosecond < 1_000_000_000
            && !matches!(self.zone, Some(Zone::Offset(n)) if n.unsigned_abs() >= MOST_OFFSET);
        if exists { Ok(()) } else { Err(Error::Data(format!("there is no time {self}"))) }
    }

    /// To what it was some minutes earlier, less than a day.
    pub(crate) fn go_back(&mut self, minutes: i16) {
        const DAY: i16 = 24 * 60;
        let time = i16::from(self.hour) * 60 + i16::from(self.minute) - minutes;
        let of_day = time.rem_euclid(DAY);
        (self.hour, self.minute) = ((of_day / 60) as u8, (of_day % 60) as u8);
        if time < 0 {
            if self.day > 1 {
                self.day -= 1;
            } else {
                if self.month > 1 {
                    self.month -= 1;
                } else {
                    (self.year, self.month) = (self.year - 1, 12);
                }
                self.day = month_length(self.year, self.month);
            }
        } else if time >= DAY {
            if self.day < month_length(self.year, self.month) {
                self.day += 1;
            } else if self.month < 12 {
                (self.month, self.day) = (self.month + 1, 1);
            } else {
                (self.year, self.month, self.day) = (self.year + 1, 1, 1);
            }
        }
    }

    /// Seconds since 1970. For a date before 1582, this is about the day with the same year, month
    /// and day in the calendar of today. `None` if there is no such day there.
    #[cfg(feature = "arrow")]
    pub(crate) fn unix_seconds(&self) -> Option<i64> {
        // There is no year 0 in Oracle, which is the one before 1 here.
        let year = i64::from(self.year) + i64::from(self.year < 0);
        let (month, day) = (i64::from(self.month), i64::from(self.day));
        // Years that begin in March, so that a leap day is their last one.
        let shifted = year - i64::from(month <= 2);
        let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let days = shifted * 365 + shifted.div_euclid(4) - shifted.div_euclid(100)
            + shifted.div_euclid(400)
            + of_year
            - 719_468;
        let time = (i64::from(self.hour) * 60 + i64::from(self.minute)) * 60;
        let seconds = days * 86_400 + time + i64::from(self.second);
        let same = Self::from_unix(seconds, 0)?;
        ((same.month, same.day) == (self.month, self.day)).then_some(seconds)
    }

    /// The other way round, without a zone. `None` if the year doesn't fit.
    #[cfg(feature = "arrow")]
    pub(crate) fn from_unix(seconds: i64, nanosecond: u32) -> Option<Self> {
        let days = seconds.div_euclid(86_400) + 719_468;
        let of_day = seconds.rem_euclid(86_400) as u32;
        let era = days.div_euclid(146_097);
        let of_era = days.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        let year = year + era * 400 + i64::from(month <= 2);
        Some(DateTime {
            year: i16::try_from(if year <= 0 { year - 1 } else { year }).ok()?,
            month: month as u8,
            day: day as u8,
            hour: (of_day / 3600) as u8,
            minute: (of_day / 60 % 60) as u8,
            second: (of_day % 60) as u8,
            nanosecond,
            zone: None,
        })
    }

    /// The bytes of a `DATE`, which are the first ones of the other types too.
    pub(crate) fn date_bytes(&self) -> [u8; 7] {
        let part = |number: i16| (number + 100) as u8;
        [
            part(self.year / 100),
            part(self.year % 100),
            self.month,
            self.day,
            self.hour + 1,
            self.minute + 1,
            self.second + 1,
        ]
    }

    pub(crate) fn zone_bytes(&self) -> [u8; 2] {
        match self.zone {
            None => [20, 60],
            Some(Zone::Offset(minutes)) => [(minutes / 60 + 20) as u8, (minutes % 60 + 60) as u8],
            Some(Zone::Region(id)) => [(id >> 6) as u8 | 0x80, (id << 2) as u8],
        }
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let DateTime { year, month, day, hour, minute, second, nanosecond, zone } = self;
        write!(f, "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")?;
        if *nanosecond > 0 {
            write!(f, ".{nanosecond:09}")?;
        }
        if zone.is_some() { f.write_str(" UTC") } else { Ok(()) }
    }
}

/// An `INTERVAL DAY TO SECOND`, which is the sum of both parts. In one that arrives, the
/// nanoseconds are less than a day, and both parts are negative in a negative one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Interval {
    pub days: i32,
    pub nanoseconds: i64,
}

impl Interval {
    const ZERO: i64 = 0x8000_0000;
    const PART: i64 = 60;

    pub(crate) fn from_bytes(bytes: [u8; 11]) -> Self {
        let [a, b, c, d, hours, minutes, seconds, e, f, g, h] = bytes;
        let long = |bytes| i64::from(u32::from_be_bytes(bytes)) - Self::ZERO;
        let part = |byte| i64::from(byte) - Self::PART;
        let seconds = (part(hours) * 60 + part(minutes)) * 60 + part(seconds);
        Interval {
            days: long([a, b, c, d]) as i32,
            nanoseconds: seconds * 1_000_000_000 + long([e, f, g, h]),
        }
    }

    pub(crate) fn to_bytes(self) -> Result<[u8; 11], Error> {
        const DAY: i128 = 86_400 * 1_000_000_000;
        const MOST_DAYS: i64 = 999_999_999;
        let all = i128::from(self.days) * DAY + i128::from(self.nanoseconds);
        let (days, nanoseconds) = ((all / DAY) as i64, (all % DAY) as i64);
        if days.abs() > MOST_DAYS {
            return Err(Error::Data(format!("an interval can't have {days} days")));
        }
        let long = |number: i64| ((number + Self::ZERO) as u32).to_be_bytes();
        let part =
            |unit: i64, most: i64| (nanoseconds / 1_000_000_000 / unit % most + Self::PART) as u8;
        let [a, b, c, d] = long(days);
        let [e, f, g, h] = long(nanoseconds % 1_000_000_000);
        Ok([a, b, c, d, part(3600, 24), part(60, 60), part(1, 60), e, f, g, h])
    }
}

/// As Oracle writes it: `+01 02:03:04.500000000`.
impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.days < 0 || self.nanoseconds < 0 { '-' } else { '+' };
        let (seconds, nanos) =
            (self.nanoseconds.abs() / 1_000_000_000, self.nanoseconds.abs() % 1_000_000_000);
        let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
        let days = self.days.unsigned_abs();
        write!(f, "{sign}{days:02} {hours:02}:{minutes:02}:{:02}.{nanos:09}", seconds % 60)
    }
}

/// An `INTERVAL YEAR TO MONTH`, in months.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct YearMonth {
    pub months: i64,
}

impl YearMonth {
    const ZERO: i64 = 0x8000_0000;
    const PART: i64 = 60;
    /// The most years that it can have.
    const MOST_YEARS: i64 = 999_999_999;

    pub(crate) fn from_bytes(bytes: [u8; 5]) -> Self {
        let [a, b, c, d, months] = bytes;
        let years = i64::from(u32::from_be_bytes([a, b, c, d])) - Self::ZERO;
        YearMonth { months: years * 12 + i64::from(months) - Self::PART }
    }

    pub(crate) fn to_bytes(self) -> Result<[u8; 5], Error> {
        let (years, months) = (self.months / 12, self.months % 12);
        if years.abs() > Self::MOST_YEARS {
            return Err(Error::Data(format!("an interval can't have {years} years")));
        }
        let [a, b, c, d] = ((years + Self::ZERO) as u32).to_be_bytes();
        Ok([a, b, c, d, (months + Self::PART) as u8])
    }
}

/// As Oracle writes it: `+01-02`.
impl fmt::Display for YearMonth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.months < 0 { '-' } else { '+' };
        let months = self.months.unsigned_abs();
        write!(f, "{sign}{:02}-{:02}", months / 12, months % 12)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        assert_eq!(offset("+05:30"), Some(330));
        assert_eq!(offset("-03:00"), Some(-180));
        assert_eq!(offset("-00:30"), Some(-30));
        assert_eq!(offset("UTC"), Some(0));
        assert_eq!(offset("Europe/Warsaw"), None);
        assert_eq!(offset("+999:00"), None);
        let back = |text: [i16; 5], minutes| {
            let [year, month, day, hour, minute] = text;
            let (month, day, hour, minute) = (month as u8, day as u8, hour as u8, minute as u8);
            let mut at =
                DateTime { year, month, day, hour, minute, second: 7, nanosecond: 8, zone: None };
            at.go_back(minutes);
            [at.year, at.month.into(), at.day.into(), at.hour.into(), at.minute.into()]
        };
        assert_eq!(back([2026, 1, 1, 5, 29], 330), [2025, 12, 31, 23, 59]);
        assert_eq!(back([2024, 3, 1, 0, 0], 60), [2024, 2, 29, 23, 0]);
        assert_eq!(back([1900, 2, 28, 23, 0], -180), [1900, 3, 1, 2, 0]);
        assert_eq!(back([2025, 12, 31, 21, 0], -180), [2026, 1, 1, 0, 0]);
        assert_eq!(back([2026, 5, 4, 12, 0], 0), [2026, 5, 4, 12, 0]);
    }

    #[cfg(feature = "arrow")]
    #[test]
    fn since_1970() {
        let at = |year, month, day| DateTime {
            year,
            month,
            day,
            hour: 1,
            minute: 2,
            second: 3,
            nanosecond: 0,
            zone: None,
        };
        // From `date -u -d ... +%s`.
        for (date, seconds) in [
            (at(1970, 1, 1), 3723),
            (at(2026, 5, 4), 1_777_856_523),
            (at(2024, 2, 29), 1_709_168_523),
            (at(1969, 12, 31), -82_677),
            (at(1600, 3, 1), -11_670_908_277),
            (at(9999, 12, 31), 253_402_218_123),
        ] {
            assert_eq!(date.unix_seconds(), Some(seconds), "{date}");
            assert_eq!(DateTime::from_unix(seconds, 0), Some(date));
        }
        for year in [-4712, -1, 1, 4, 100, 1582, 1900, 2000] {
            for (month, day) in [(1, 1), (2, 28), (3, 1), (12, 31)] {
                let date = at(year, month, day);
                assert_eq!(DateTime::from_unix(date.unix_seconds().unwrap(), 0), Some(date));
            }
        }
        // Only Oracle's calendar has this day.
        assert_eq!(at(1500, 2, 29).unix_seconds(), None);
        assert_eq!(DateTime::from_unix(i64::MAX / 2, 0), None);
    }

    #[test]
    fn intervals() {
        for (days, nanoseconds, text) in [
            (1, 7_384_500_000_000, "+01 02:03:04.500000000"),
            (0, 0, "+00 00:00:00.000000000"),
            (0, -3_000_000_001, "-00 00:00:03.000000001"),
            (-400, -86_399_000_000_000, "-400 23:59:59.000000000"),
        ] {
            let interval = Interval { days, nanoseconds };
            assert_eq!(interval.to_string(), text);
            assert_eq!(Interval::from_bytes(interval.to_bytes().unwrap()), interval);
        }
        for (months, text) in [(14, "+01-02"), (-14, "-01-02"), (0, "+00-00"), (-5, "-00-05")] {
            let interval = YearMonth { months };
            assert_eq!(interval.to_string(), text);
            assert_eq!(YearMonth::from_bytes(interval.to_bytes().unwrap()), interval);
        }
    }

    #[test]
    fn bytes() {
        let date = DateTime {
            year: 2026,
            month: 3,
            day: 5,
            hour: 23,
            minute: 59,
            second: 0,
            nanosecond: 1_000,
            zone: Some(Zone::Offset(-210)),
        };
        let mut bytes = date.date_bytes().to_vec();
        assert_eq!(bytes, [120, 126, 3, 5, 24, 60, 1]);
        bytes.extend(date.nanosecond.to_be_bytes());
        bytes.extend(date.zone_bytes());
        assert_eq!(DateTime::from_bytes(&bytes, true).unwrap(), date);
        let first = [53, 88, 1, 1, 1, 1, 1];
        let first = DateTime::from_bytes(&first, false).unwrap();
        assert_eq!((first.year, first.zone), (-4712, None));
        assert_eq!(first.date_bytes()[..2], [53, 88]);
        let region = DateTime { zone: Some(Zone::Region(431)), ..date };
        let bytes = [&date.date_bytes()[..], &[0; 4], &region.zone_bytes()].concat();
        assert_eq!(DateTime::from_bytes(&bytes, true).unwrap().zone, region.zone);
        assert!(DateTime::from_bytes(&[1, 2, 3], false).is_err());
        assert!(DateTime::from_bytes(&[120, 126, 0, 5, 1, 1, 1], false).is_err());
    }
}
