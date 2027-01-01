//! Finds rows among the values of the data model, by number or by what is in them.

use crate::is_instance;
use std::collections::{BTreeMap, BTreeSet};

/// The rows directly in a table, with a dot at the end.
pub fn rows(values: &BTreeMap<String, String>, table: &str) -> Vec<String> {
    let mut rows = BTreeSet::new();
    for path in values.range(table.to_string()..).map(|(path, _)| path).take_while(|path| path.starts_with(table)) {
        let number = path[table.len()..].split('.').next().unwrap_or_default();
        if is_instance(number) {
            // By number, and not `10` before `2`.
            rows.insert((number.len(), number.to_string()));
        }
    }
    rows.into_iter().map(|(_, number)| format!("{table}{number}.")).collect()
}

/// Every row that a real path is in, the outermost first.
pub fn above(path: &str) -> impl Iterator<Item = &str> {
    let ends = path.match_indices('.').map(|(dot, _)| dot);
    ends.filter(|dot| is_instance(path[..*dot].rsplit('.').next().unwrap_or_default())).map(|dot| &path[..=dot])
}

/// Where the number of the rows of a table is, by the rule of TR-181: `Device.A.B.` has
/// `Device.A.BNumberOfEntries`, except for published BBF irregular names.
pub fn count_of(table: &str) -> String {
    let base = table.trim_end_matches('.');
    if base == "Device.DNS.Relay.Forwarding" {
        return "Device.DNS.Relay.ForwardNumberOfEntries".into();
    }
    format!("{base}NumberOfEntries")
}

/// The real paths meant by one that may hold `*` or `[Name=="value"]`.
pub fn expand(values: &BTreeMap<String, String>, path: &str) -> Vec<String> {
    let mut found = vec![String::new()];
    for part in split(path) {
        let (name, dot) = part.strip_suffix('.').map_or((part, ""), |name| (name, "."));
        let filter = match name {
            "*" => Some(""),
            _ => name.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')),
        };
        let Some(filter) = filter else {
            found.iter_mut().for_each(|so_far| *so_far += part);
            continue;
        };
        found = found
            .iter()
            .flat_map(|table| rows(values, table))
            .filter(|row| matches(values, row, filter))
            .map(|row| if dot.is_empty() { row.trim_end_matches('.').into() } else { row })
            .collect();
    }
    found
}

/// The row that a value of a data model points at, if there is one. It may be written with
/// a number, or by a key of the row such as `Device.IP.Interface.[Alias=="guest"]`.
pub fn follow(values: &BTreeMap<String, String>, reference: &str) -> Option<String> {
    let row = format!("{}.", reference.trim_end_matches('.'));
    let row = if row.contains('[') { expand(values, &row).into_iter().next()? } else { row };
    let there = values.range(row.clone()..).next().is_some_and(|(path, _)| path.starts_with(&row));
    (row.len() > 1 && there).then_some(row)
}

fn matches(values: &BTreeMap<String, String>, row: &str, filter: &str) -> bool {
    filter.split("&&").filter(|test| !test.is_empty()).all(|test| {
        let (name, wanted, equal) = match (test.split_once("=="), test.split_once("!=")) {
            (Some((name, wanted)), _) => (name, wanted, true),
            (_, Some((name, wanted))) => (name, wanted, false),
            _ => return false,
        };
        let value = values.get(&format!("{row}{}", name.trim()));
        value.is_some_and(|value| (value == wanted.trim().trim_matches('"')) == equal)
    })
}

/// Splits a path after each dot that is not inside a search.
pub fn split(path: &str) -> Vec<&str> {
    let (mut parts, mut start, mut inside) = (Vec::new(), 0, false);
    for (at, letter) in path.char_indices() {
        match letter {
            '[' => inside = true,
            ']' => inside = false,
            '.' if !inside => {
                parts.push(&path[start..=at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    if start < path.len() {
        parts.push(&path[start..]);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_found_by_number_and_by_name() {
        let values = [("Device.A.2.Alias", "main"), ("Device.A.10.Alias", "guest"), ("Device.A.10.B.1.Name", "x")];
        let values = values.map(|(path, value)| (path.to_string(), value.to_string())).into();
        assert_eq!(rows(&values, "Device.A."), ["Device.A.2.", "Device.A.10."]);
        for (reference, row) in [
            ("Device.A.2", Some("Device.A.2.")),
            ("Device.A.10.", Some("Device.A.10.")),
            ("Device.A.[Alias==\"guest\"]", Some("Device.A.10.")),
            ("Device.A.[Alias==\"guest\"].B.[Name==\"x\"].", Some("Device.A.10.B.1.")),
            ("Device.A.1", None),
            ("Device.A.[Alias==\"nobody\"]", None),
            ("", None),
        ] {
            assert_eq!(follow(&values, reference).as_deref(), row, "{reference}");
        }
    }

    #[test]
    fn irregular_bbf_table_counter_names_match_tr181() {
        assert_eq!(count_of("Device.DNS.Relay.Forwarding."), "Device.DNS.Relay.ForwardNumberOfEntries");
        assert_eq!(count_of("Device.A.B."), "Device.A.BNumberOfEntries");
    }
}
