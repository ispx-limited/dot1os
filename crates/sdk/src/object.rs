//! Objects of the data model, described once.

use crate::{Value, Values};
use dot1os_bus::{Def, Gather, Kind, Op, rows};

/// One field of an object. All that is about fields works on a list of these, so that the
/// code for it is in a program once, however many objects there are.
pub struct Field {
    pub name: &'static str,
    pub kind: fn() -> Kind,
    /// The value that it has at first, where somebody sets it.
    pub first: Option<&'static str>,
}

/// The value of a field, whatever it is.
pub trait Written {
    /// As it is on the bus. Nothing if there is nothing to say.
    fn text(&self) -> Option<String>;
}

impl<T: Value> Written for T {
    fn text(&self) -> Option<String> {
        self.is_known().then(|| self.write())
    }
}

/// An object of the data model, or some of its fields. `object!` makes these.
pub trait Object: Sized {
    /// Where it is. `{i}` stands for the number of a row. The same fields can be in several places.
    const PATHS: &'static [&'static str];
    const FIELDS: &'static [Field];
    /// The fields that a row is known by.
    const KEYS: &'static [&'static str];
    /// Whether this adds the fields to the data model, and does not only look at them.
    const IS_OWN: bool;

    /// Reads it from this row, or from the only one that there is.
    fn read(values: &Values, row: &str) -> Self;

    /// Its fields, in the order of `FIELDS`.
    fn parts(&self) -> Vec<&dyn Written>;

    /// What the core is told of its fields.
    fn defs() -> Vec<Def> {
        if Self::IS_OWN { defs(Self::PATHS, Self::FIELDS, Self::KEYS) } else { Vec::new() }
    }

    /// How it is when nobody has set anything.
    fn first() -> Self {
        Self::read(&Values::new(), "")
    }

    /// A new row like this in a table.
    fn row(&self, table: &str) -> Op {
        let values = written(Self::FIELDS, self.parts()).into_iter().map(|(name, value)| (name.to_string(), value));
        Op::Add { table: table.into(), number: None, values: values.gather() }
    }

    /// Whether `values` contains any field of this object at `row`.
    fn has_fields(values: &Values, row: &str) -> bool {
        Self::FIELDS.iter().any(|field| values.contains_key(&format!("{row}{}", field.name)))
    }

    /// Every row of it, with the path of each. Those of the first table come first.
    fn all(values: &Values) -> Vec<(String, Self)> {
        read_all(values, Self::PATHS.iter().flat_map(|path| find(values, path)).collect())
    }

    /// The same for those inside one row of the table above.
    fn inside(values: &Values, above: &str) -> Vec<(String, Self)> {
        let table = Self::PATHS[0].trim_end_matches("{i}.").rsplit("{i}.").next().unwrap_or_default();
        read_all(values, rows::rows(values, &format!("{above}{table}")))
    }
}

fn read_all<T: Object>(values: &Values, rows: Vec<String>) -> Vec<(String, T)> {
    rows.into_iter().map(|row| (row.clone(), T::read(values, &row))).collect()
}

fn defs(paths: &[&str], fields: &[Field], keys: &[&str]) -> Vec<Def> {
    let def = |path: &&str, field: &Field| {
        let path = format!("{path}{}", field.name);
        let def = match field.first {
            Some(first) => Def::config(&path, (field.kind)(), first),
            None => Def::status(&path, (field.kind)()),
        };
        Def { key: keys.contains(&field.name), ..def }
    };
    paths.iter().flat_map(|path| fields.iter().map(move |field| def(path, field))).collect()
}

/// Every real path of one with `{i}` in it.
fn find(values: &Values, path: &str) -> Vec<String> {
    let mut found = vec![String::new()];
    for part in path.split_inclusive("{i}.") {
        let (name, is_table) = part.strip_suffix("{i}.").map_or((part, false), |name| (name, true));
        let mut longer = Vec::new();
        for so_far in found {
            let path = so_far + name;
            if is_table { longer.extend(rows::rows(values, &path)) } else { longer.push(path) }
        }
        found = longer;
    }
    found
}

/// The fields of an object that there is something to say of.
pub fn written(fields: &[Field], parts: Vec<&dyn Written>) -> Vec<(&'static str, String)> {
    let one = |(field, part): (&Field, &dyn Written)| Some((field.name, part.text()?));
    fields.iter().zip(parts).filter_map(one).collect()
}

/// What a row is known by: its keys, with commas between them.
pub fn key(fields: &[(&'static str, String)], keys: &[&str]) -> String {
    let keys = fields.iter().filter(|(name, _)| keys.contains(name)).map(|(_, value)| value.as_str());
    keys.collect::<Vec<_>>().join(",")
}

/// Describes an object of the data model. The fields have the names of TR-181, and each is
/// named here and nowhere else.
///
/// - `config` is what somebody asks for. Each field has the value that it has at first.
/// - `status` is what a manager says.
/// - `view` is what somebody else owns, or what is in use of one's own `config`. It adds nothing
///   to the data model.
///
/// After `by` are the fields that a row of a table is known by, which are the unique keys of
/// TR-181. A controller is told them of each row.
///
/// A name that Rust does not allow, such as one with a hyphen, is behind `as`:
/// `Signal as "X_EXAMPLE-COM_Signal": u32`.
///
/// ```
/// use dot1os_sdk::{Number, Object, Text, Values, object};
///
/// object! {
///     /// What somebody wants of a lamp.
///     pub config struct Lamp in "Device.X_02D105_Lamps.Lamp.{i}." by Name {
///         Name: Text<16> = "",
///         Brightness: Number<0, 100> = "50",
///     }
/// }
///
/// let row = "Device.X_02D105_Lamps.Lamp.3.";
/// let values = Values::from([(format!("{row}Name"), "desk".to_string())]);
/// let (path, lamp) = Lamp::all(&values).remove(0);
/// assert_eq!((path.as_str(), &*lamp.Name, lamp.Brightness), (row, "desk", Number(50)));
/// ```
#[macro_export]
macro_rules! object {
    ($(#[$about:meta])* pub config struct $name:ident in $($path:literal)|+ $(by $($key:ident),+)? {
        $($(#[$one:meta])* $field:ident $(as $wire:literal)?: $type:ty = $first:literal),* $(,)?
    }) => {
        $crate::object! { @ $(#[$about])* $name true [$($path)+] [$($($key)+)?] $($(#[$one])* $field [$($wire)?]: $type = Some($first), $first;)* }
    };
    ($(#[$about:meta])* pub status struct $name:ident in $($path:literal)|+ $(by $($key:ident),+)? {
        $($(#[$one:meta])* $field:ident $(as $wire:literal)?: $type:ty),* $(,)?
    }) => {
        $crate::object! { @ $(#[$about])* $name true [$($path)+] [$($($key)+)?] $($(#[$one])* $field [$($wire)?]: $type = None, "";)* }
    };
    ($(#[$about:meta])* pub view struct $name:ident in $($path:literal)|+ $(by $($key:ident),+)? {
        $($(#[$one:meta])* $field:ident $(as $wire:literal)?: $type:ty),* $(,)?
    }) => {
        $crate::object! { @ $(#[$about])* $name false [$($path)+] [$($($key)+)?] $($(#[$one])* $field [$($wire)?]: $type = None, "";)* }
    };
    (@ $(#[$about:meta])* $name:ident $is_own:literal [$($path:literal)+] [$($key:ident)*]
        $($(#[$one:meta])* $field:ident [$($wire:literal)?]: $type:ty = $first:expr, $text:literal;)*) => {
        $(#[$about])*
        #[allow(non_snake_case)]
        #[derive(Debug, Clone, Default, PartialEq)]
        pub struct $name { $($(#[$one])* pub $field: $type),* }

        impl $crate::Object for $name {
            const PATHS: &'static [&'static str] = &[$($path),+];
            const FIELDS: &'static [$crate::Field] = &[$($crate::Field {
                name: $crate::field_name!($field $($wire)?),
                kind: <$type as $crate::Value>::kind,
                first: $first,
            }),*];
            const KEYS: &'static [&'static str] = &[$({
                // A key that is not a field does not compile.
                let _ = |object: &$name| { let _ = &object.$key; };
                stringify!($key)
            }),*];
            const IS_OWN: bool = $is_own;

            fn read(values: &$crate::Values, row: &str) -> Self {
                $name { $($field: $crate::read_field(values, row, $crate::field_name!($field $($wire)?), $text)),* }
            }

            fn parts(&self) -> Vec<&dyn $crate::Written> {
                vec![$(&self.$field),*]
            }
        }
    };
}

/// What a field is called on the bus.
#[doc(hidden)]
#[macro_export]
macro_rules! field_name {
    ($field:ident) => {
        stringify!($field)
    };
    ($field:ident $wire:literal) => {
        $wire
    };
}

/// Reads one field, or the value it has at first.
#[doc(hidden)]
#[inline(never)]
pub fn read_field<T: Value + Default>(values: &Values, row: &str, name: &str, first: &str) -> T {
    let text = values.get(&format!("{row}{name}")).map(String::as_str);
    text.and_then(|text| T::read(text, values)).or_else(|| T::read(first, values)).unwrap_or_default()
}

/// Names of command inputs or outputs when the handler parses arguments directly from `Values`.
pub fn args(names: &[&str]) -> Vec<Def> {
    names.iter().map(|name| Def::status(name, Kind::Bool)).collect()
}

/// Something that can be done, by what it takes and what it gives. Both are the definitions of
/// objects. One that it gives a number of has a path of its own, such as `"Result.{i}."`.
pub fn command(path: &str, input: &[Def], output: &[Def]) -> Def {
    slow_command(path, input, output, 0)
}

/// A command that finishes quickly and answers directly with `OperateResp` instead of
/// `OperationComplete`, matching TR-181 `async="false"`.
pub fn sync_command(path: &str, input: &[Def], output: &[Def]) -> Def {
    let names = |defs: &[Def]| defs.iter().map(|def| def.path.clone()).collect();
    Def::status(path, Kind::Command { input: names(input), output: names(output), longest: 0, sync: true })
}

/// A command that may take longer than the five minutes that the core gives one: this many
/// seconds, and an hour at most. For one that fetches something over a line that may be slow.
pub fn slow_command(path: &str, input: &[Def], output: &[Def], longest: u32) -> Def {
    let names = |defs: &[Def]| defs.iter().map(|def| def.path.clone()).collect();
    Def::status(path, Kind::Command { input: names(input), output: names(output), longest, sync: false })
}

/// Something that can happen, with the fields of these objects. Its path ends with `!`.
pub fn event(path: &str, fields: &[&[Field]]) -> Def {
    let names = fields.iter().flat_map(|fields| fields.iter()).map(|field| field.name.to_string());
    Def::status(path, Kind::Event(names.collect()))
}

#[cfg(test)]
mod tests {
    use crate::{Object, Values};

    crate::object! {
        pub view struct Client in "Device.DHCPv4.Client.{i}." | "Device.DHCPv6.Client.{i}." { Enable: bool }
    }

    #[test]
    fn an_object_in_two_tables_has_the_rows_of_both() {
        let row = |path: &str| (format!("Device.{path}.Enable"), "true".to_string());
        let values = Values::from(["DHCPv6.Client.1", "DHCPv4.Client.10", "DHCPv4.Client.2"].map(row));
        let rows = Client::all(&values).into_iter().map(|(row, _)| row).collect::<Vec<_>>();
        assert_eq!(rows, ["Device.DHCPv4.Client.2.", "Device.DHCPv4.Client.10.", "Device.DHCPv6.Client.1."]);
    }
}
