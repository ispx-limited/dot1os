//! What a field of an object can be. Each kind knows how it is written on the bus, and which
//! values the core should accept for it.

use crate::Values;
use dot1os_bus::{Kind, rows};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// A moment, in seconds since 1970. Nothing is a gateway whose clock nobody has set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub Option<u64>);

impl Time {
    /// A clock that says less than this, a day in 2023, was not set.
    const SET: u64 = 1_700_000_000;

    pub fn now() -> Time {
        let clock = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        Time(Some(clock).filter(|seconds| *seconds > Time::SET))
    }
}

impl Value for Time {
    fn kind() -> Kind {
        Kind::DateTime
    }

    /// Nobody reads one yet.
    fn read(_: &str, _: &Values) -> Option<Time> {
        None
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
        assert!(Time::now().0.is_some());
    }
}
