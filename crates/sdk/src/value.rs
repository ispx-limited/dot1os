//! What a field of an object can be. Each kind knows how it is written on the bus, and which
//! values the core should accept for it.

use crate::Values;
use dot1os_bus::{Kind, rows};
use std::net::{Ipv4Addr, Ipv6Addr};

pub trait Value: Sized {
    fn kind() -> Kind;

    /// Reads it as it is on the bus. `values` is everything that is known, for what points at
    /// another row. A value that makes no sense is `None`, and its default is taken.
    fn read(text: &str, values: &Values) -> Option<Self>;

    fn write(&self) -> String;

    /// Whether there is something to say. Without it the field is left out.
    fn is_known(&self) -> bool {
        true
    }
}

macro_rules! plain {
    ($($type:ty => $kind:expr),*) => {$(
        impl Value for $type {
            fn kind() -> Kind {
                $kind
            }

            fn read(text: &str, _: &Values) -> Option<Self> {
                text.parse().ok()
            }

            fn write(&self) -> String {
                self.to_string()
            }
        }
    )*};
}

plain!(u32 => Kind::Uint, u64 => Kind::Ulong, Ipv4Addr => Kind::Ipv4, Ipv6Addr => Kind::Ipv6);

impl Value for bool {
    fn kind() -> Kind {
        Kind::Bool
    }

    fn read(text: &str, _: &Values) -> Option<bool> {
        Some(matches!(text, "true" | "1"))
    }

    fn write(&self) -> String {
        self.to_string()
    }
}

/// Something that may not be there. It is empty where that is a value, such as an address, and
/// otherwise it is left out.
impl<T: Value> Value for Option<T> {
    fn kind() -> Kind {
        T::kind()
    }

    fn read(text: &str, values: &Values) -> Option<Self> {
        Some(T::read(text, values))
    }

    fn write(&self) -> String {
        self.as_ref().map(T::write).unwrap_or_default()
    }

    fn is_known(&self) -> bool {
        self.is_some() || T::kind().accepts("")
    }
}

macro_rules! text {
    ($(#[$about:meta])* $name:ident, $kind:ident) => {
        $(#[$about])*
        #[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $name<const MOST: u32>(pub String);

        impl<const MOST: u32> Value for $name<MOST> {
            fn kind() -> Kind {
                Kind::$kind { max: MOST }
            }

            fn read(text: &str, _: &Values) -> Option<Self> {
                Some($name(text.into()))
            }

            fn write(&self) -> String {
                self.0.clone()
            }
        }

        impl<const MOST: u32, T: Into<String>> From<T> for $name<MOST> {
            fn from(text: T) -> Self {
                $name(text.into())
            }
        }

        impl<const MOST: u32> std::ops::Deref for $name<MOST> {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }
    };
}

text!(
    /// Text of so many characters at most.
    Text,
    Text
);
text!(
    /// The same, for a password. Only the manager that owns it is told it.
    Secret,
    Secret
);

/// What stands for a part of the hardware. See `Bus::find`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place(pub String);

impl Value for Place {
    fn kind() -> Kind {
        Kind::Place
    }

    fn read(text: &str, _: &Values) -> Option<Place> {
        Some(Place(text.into()))
    }

    fn write(&self) -> String {
        self.0.clone()
    }
}

/// Up to `MOST` bytes, which are two hexadecimal digits each on the bus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hex<const MOST: u32>(pub Vec<u8>);

impl<const MOST: u32> Value for Hex<MOST> {
    fn kind() -> Kind {
        Kind::Hex { max: MOST }
    }

    fn read(text: &str, _: &Values) -> Option<Self> {
        let pair = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
        text.as_bytes().chunks(2).map(pair).collect::<Option<_>>().map(Hex)
    }

    fn write(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// A whole number from `LEAST` to `MOST`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Number<const LEAST: i64, const MOST: i64>(pub i64);

impl<const LEAST: i64, const MOST: i64> Value for Number<LEAST, MOST> {
    fn kind() -> Kind {
        Kind::Int { min: LEAST, max: MOST }
    }

    fn read(text: &str, _: &Values) -> Option<Self> {
        text.parse().ok().map(Number)
    }

    fn write(&self) -> String {
        self.0.clamp(LEAST, MOST).to_string()
    }
}

/// The address of a port or a device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mac(pub [u8; 6]);

impl Value for Mac {
    fn kind() -> Kind {
        Kind::Mac
    }

    fn read(text: &str, _: &Values) -> Option<Mac> {
        let bytes = text.trim().split(':').map(|part| u8::from_str_radix(part, 16));
        Some(Mac(bytes.collect::<Result<Vec<_>, _>>().ok()?.try_into().ok()?))
    }

    fn write(&self) -> String {
        self.0.map(|byte| format!("{byte:02x}")).join(":")
    }
}

impl std::fmt::Display for Mac {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str(&self.write())
    }
}

impl Mac {
    pub fn parse(text: &str) -> Option<Mac> {
        Mac::read(text, &Values::new())
    }
}

/// A moment, in seconds since 1970. Nothing is a gateway that does not know the time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub Option<u64>);

impl Time {
    /// What the clock says, if it is right. The kernel knows that, and the year does not show it, because
    /// a gateway starts with the time of its last change.
    pub fn now() -> Time {
        Time(dot1os_clock::is_right().then(|| dot1os_clock::read().as_secs()))
    }

    /// Parses a TR-181 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`, optional `.digits` before `Z`).
    /// Returns `Some(Time(None))` for the unknown-time sentinel `0001-01-01T00:00:00Z`.
    pub fn parse(text: &str) -> Option<Time> {
        if text == "0001-01-01T00:00:00Z" {
            return Some(Time(None));
        }
        let body = text.strip_suffix('Z')?;
        let main = match body.split_once('.') {
            Some((whole, frac)) if !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()) => whole,
            Some(_) => return None,
            None => body,
        };
        let bytes = main.as_bytes();
        if bytes.len() != 19
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes[10] != b'T'
            || bytes[13] != b':'
            || bytes[16] != b':'
        {
            return None;
        }
        let num = |range: std::ops::Range<usize>| -> Option<u64> {
            let slice = &main[range];
            if !slice.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            slice.parse().ok()
        };
        let year = num(0..4)?;
        let month = num(5..7)?;
        let day = num(8..10)?;
        let hour = num(11..13)?;
        let minute = num(14..16)?;
        let second = num(17..19)?;
        if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        if day < 1 || day > max_day {
            return None;
        }
        // Howard Hinnant's days-from-civil algorithm (proleptic Gregorian calendar).
        let y = if month <= 2 { year as i64 - 1 } else { year as i64 };
        let era = y.div_euclid(400);
        let yoe = (y - era * 400) as u64;
        let mp = if month > 2 { month - 3 } else { month + 9 };
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe as i64 - 719_468;
        if days < 0 {
            return None;
        }
        Some(Time(Some(days as u64 * 86_400 + hour * 3600 + minute * 60 + second)))
    }
}

impl Value for Time {
    fn kind() -> Kind {
        Kind::DateTime
    }

    fn read(text: &str, _: &Values) -> Option<Time> {
        Time::parse(text)
    }

    fn write(&self) -> String {
        // What TR-181 has for a time that is not known.
        let Some(seconds) = self.0 else { return "0001-01-01T00:00:00Z".into() };
        // The days since the first of March in the year 0, in eras of 400 years, as calendars repeat.
        let days = seconds / 86400 + 719_468;
        let (era, day) = (days / 146_097, days % 146_097);
        let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let date = day - (153 * month + 2) / 5 + 1;
        let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
        let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
        format!("{:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z", era * 400 + year + next)
    }
}

/// Up to `MOST` of the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List<T, const MOST: u32>(pub Vec<T>);

impl<T, const MOST: u32> Default for List<T, MOST> {
    fn default() -> Self {
        List(Vec::new())
    }
}

impl<T: Value, const MOST: u32> Value for List<T, MOST> {
    fn kind() -> Kind {
        Kind::List { of: Box::new(T::kind()), most: MOST }
    }

    fn read(text: &str, values: &Values) -> Option<Self> {
        let parts = text.split(',').map(str::trim).filter(|part| !part.is_empty());
        Some(List(parts.filter_map(|part| T::read(part, values)).collect()))
    }

    fn write(&self) -> String {
        self.0.iter().take(MOST as usize).map(T::write).collect::<Vec<_>>().join(",")
    }
}

impl<T, U: Into<T>, const MOST: u32> FromIterator<U> for List<T, MOST> {
    fn from_iter<I: IntoIterator<Item = U>>(all: I) -> Self {
        List(all.into_iter().map(Into::into).collect())
    }
}

/// Which tables a `Link` may point into.
pub trait Tables {
    const TABLES: &'static [&'static str];
}

/// Another row. It is the path of that row, however it was written, or nothing if there is
/// no such row now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link<T>(pub Option<String>, pub std::marker::PhantomData<T>);

impl<T> Default for Link<T> {
    fn default() -> Self {
        Link(None, std::marker::PhantomData)
    }
}

impl<T: Tables> Value for Link<T> {
    fn kind() -> Kind {
        Kind::row(T::TABLES)
    }

    fn read(text: &str, values: &Values) -> Option<Self> {
        Some(Link(rows::follow(values, text), std::marker::PhantomData))
    }

    fn write(&self) -> String {
        self.0.as_deref().unwrap_or_default().trim_end_matches('.').into()
    }
}

/// Tables that a `Link` may point into: `tables!(Below = "Device.A.", "Device.B.")`.
#[macro_export]
macro_rules! tables {
    ($(#[$about:meta])* $name:ident = $($table:expr),+) => {
        $(#[$about])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::Tables for $name {
            const TABLES: &'static [&'static str] = &[$($table),+];
        }
    };
}

/// One of a few words. A word that Rust could not have as a name is given beside it. The first
/// one is what it is by itself.
#[macro_export]
macro_rules! choice {
    ($(#[$about:meta])* $name:ident { $($(#[$one:meta])* $word:ident $(= $text:literal)?),+ $(,)? }) => {
        $(#[$about])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($(#[$one])* $word),+ }

        impl $name {
            const ALL: &'static [($name, &'static str)] = &[$(($name::$word, $crate::word!($word $($text)?))),+];

            pub fn word(self) -> &'static str {
                Self::ALL.iter().find(|(one, _)| *one == self).map_or("", |(_, word)| word)
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::ALL[0].0
            }
        }

        impl $crate::Value for $name {
            fn kind() -> $crate::Kind {
                $crate::Kind::Choice(Self::ALL.iter().map(|(_, word)| word.to_string()).collect())
            }

            fn read(text: &str, _: &$crate::Values) -> Option<Self> {
                Self::ALL.iter().find(|(_, word)| *word == text).map(|(one, _)| *one)
            }

            fn write(&self) -> String {
                self.word().into()
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! word {
    ($word:ident) => {
        stringify!($word)
    };
    ($word:ident $text:literal) => {
        $text
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_as_the_standard_has_it() {
        let at = |seconds| Time(Some(seconds)).write();
        // Made with `date -u`.
        assert_eq!(at(1_798_472_096), "2026-12-28T15:34:56Z");
        assert_eq!(at(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(at(1_735_689_599), "2024-12-31T23:59:59Z");
        assert_eq!(at(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(Time(None).write(), "0001-01-01T00:00:00Z", "nobody has set the clock");
        assert_eq!(Time::now().0.is_some(), dot1os_clock::is_right());
    }

    #[test]
    fn a_time_is_parsed_from_utc_rfc3339() {
        for secs in [0, 1_709_164_800, 1_735_689_599, 1_735_689_600, 1_798_472_096] {
            let text = Time(Some(secs)).write();
            assert_eq!(Time::parse(&text), Some(Time(Some(secs))), "{text}");
            assert_eq!(Time::read(&text, &Values::new()), Some(Time(Some(secs))));
        }
        assert_eq!(Time::parse("0001-01-01T00:00:00Z"), Some(Time(None)));
        assert_eq!(Time::parse("2026-12-28T15:34:56.500Z"), Some(Time(Some(1_798_472_096))));
        for bad in [
            "",
            "2024-02-30T00:00:00Z",
            "2023-02-29T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:00:00+00:00",
            "2024-01-01T00:00:00.Z",
            "1969-12-31T23:59:59Z",
            "not-a-time",
        ] {
            assert_eq!(Time::parse(bad), None, "{bad}");
        }
    }
}
