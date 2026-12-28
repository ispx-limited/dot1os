//! What the USP manager has seen of the gateway: a copy kept by the bus.

use dot1os_bus::{Def, is_instance, template, under};
use std::collections::{BTreeMap, BTreeSet};

/// Set once a controller has been told that the gateway started. The bus keeps
/// it, so a restart of this manager alone is not reported as one of the gateway.
/// It is outside `Device.`, where no controller can see it.
pub const BOOT_SAID: &str = "usp.BootSaid";
/// Whether the controller has ever answered since the gateway started.
pub const CONTROLLER_HEARD: &str = "usp.ControllerHeard";
pub const SUBSCRIPTIONS: &str = "Device.LocalAgent.Subscription.";

#[derive(Default)]
pub struct Model {
    pub defs: BTreeMap<String, Def>,
    pub values: BTreeMap<String, String>,
}

impl Model {
    pub fn learn(&mut self, defs: Vec<Def>) {
        self.defs.extend(defs.into_iter().map(|def| (def.path.clone(), def)));
    }

    pub fn update(&mut self, changes: &BTreeMap<String, Option<String>>) {
        for (path, value) in changes {
            match value {
                Some(value) => self.values.insert(path.clone(), value.clone()),
                None => self.values.remove(path),
            };
        }
    }

    /// Whether the data model has this path at all, whatever rows exist.
    pub fn supports(&self, path: &str) -> bool {
        if !path.starts_with("Device.") {
            return false;
        }
        let wanted = template(&strip(path));
        self.defs.contains_key(&wanted)
            || wanted.ends_with('.') && self.defs.range(wanted.clone()..).next().is_some_and(|(p, _)| under(p, &wanted))
    }

    /// The real paths meant by one that may hold `*` or `[Name=="value"]`.
    pub fn expand(&self, path: &str) -> Vec<String> {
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
                .flat_map(|table| self.rows(table))
                .filter(|row| self.matches(row, filter))
                .map(|row| if dot.is_empty() { row.trim_end_matches('.').into() } else { row })
                .collect();
        }
        found
    }

    /// The rows directly in a table.
    pub fn rows(&self, table: &str) -> Vec<String> {
        let mut rows = BTreeSet::new();
        for path in self.values.range(table.to_string()..).map(|(path, _)| path).take_while(|p| p.starts_with(table)) {
            let number = path[table.len()..].split('.').next().unwrap_or_default();
            if is_instance(number) {
                rows.insert(format!("{table}{number}."));
            }
        }
        rows.into_iter().collect()
    }

    fn matches(&self, row: &str, filter: &str) -> bool {
        filter.split("&&").filter(|test| !test.is_empty()).all(|test| {
            let (name, wanted, equal) = match (test.split_once("=="), test.split_once("!=")) {
                (Some((name, wanted)), _) => (name, wanted, true),
                (_, Some((name, wanted))) => (name, wanted, false),
                _ => return false,
            };
            let value = self.values.get(&format!("{row}{}", name.trim()));
            value.is_some_and(|value| (value == wanted.trim().trim_matches('"')) == equal)
        })
    }

    /// Every value at or under a real path.
    pub fn under<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.values
            .range(path.to_string()..)
            .take_while(move |(found, _)| found.starts_with(path))
            .filter(move |(found, _)| under(found, path))
            .map(|(path, value)| (path.as_str(), value.as_str()))
    }

    /// What tells a row from its neighbours, for the answers that carry it.
    pub fn keys(&self, row: &str) -> Vec<(&'static str, &str)> {
        ["Alias", "ID", "EndpointID"]
            .into_iter()
            .filter_map(|name| Some((name, self.values.get(&format!("{row}{name}"))?.as_str())))
            .collect()
    }

    /// The IDs of the subscriptions that want `notif_type` for `path`.
    pub fn subscribers(&self, notif_type: &str, path: &str) -> Vec<String> {
        let get = |row: &str, name| self.values.get(&format!("{row}{name}")).map_or("", String::as_str);
        self.rows(SUBSCRIPTIONS)
            .iter()
            .filter(|row| matches!(get(row, "Enable"), "true" | "1") && get(row, "NotifType") == notif_type)
            .filter(|row| get(row, "ReferenceList").split([',', ' ']).any(|wanted| covers(wanted, path)))
            .map(|row| get(row, "ID").to_string())
            .collect()
    }
}

/// Whether a reference covers a real path. `*` stands for one row number.
fn covers(reference: &str, path: &str) -> bool {
    if reference.is_empty() {
        return false;
    }
    let mut wanted = reference.split('.').peekable();
    let mut parts = path.split('.');
    while let Some(want) = wanted.next() {
        if want.is_empty() && wanted.peek().is_none() {
            return true;
        }
        match parts.next() {
            Some(part) if want == part || want == "*" && is_instance(part) => {}
            _ => return false,
        }
    }
    parts.next().is_none()
}

/// Splits a path after each dot that is not inside a search.
fn split(path: &str) -> Vec<&str> {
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

/// The path with every search and wildcard as `{i}`.
fn strip(path: &str) -> String {
    let part = |part: &str| match part.strip_suffix('.') {
        Some(name) if name == "*" || name.starts_with('[') => "{i}.".to_string(),
        _ => part.to_string(),
    };
    split(path).into_iter().map(part).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use dot1os_bus::Kind;

    pub fn model() -> Model {
        let mut model = Model::default();
        let text = || Kind::Text { max: 256 };
        model.learn(vec![
            Def::status(BOOT_SAID, Kind::Bool),
            Def::status("Device.DeviceInfo.UpTime", Kind::Uint),
            Def::config("Device.DeviceInfo.FriendlyName", text(), ""),
            Def::config("Device.LocalAgent.Subscription.{i}.ID", text(), ""),
            Def::config("Device.LocalAgent.Subscription.{i}.Enable", Kind::Bool, "false"),
            Def::config("Device.LocalAgent.Subscription.{i}.NotifType", text(), ""),
            Def::config("Device.LocalAgent.Subscription.{i}.ReferenceList", text(), ""),
        ]);
        let mut put = |path: &str, value: &str| {
            model.values.insert(path.into(), value.into());
        };
        put("Device.DeviceInfo.UpTime", "5");
        put("Device.DeviceInfo.FriendlyName", "home");
        for (row, id, list) in [("1", "boot", "Device.Boot!"), ("12", "up", "Device.DeviceInfo.UpTime")] {
            put(&format!("{SUBSCRIPTIONS}{row}.ID"), id);
            put(&format!("{SUBSCRIPTIONS}{row}.Enable"), "true");
            put(&format!("{SUBSCRIPTIONS}{row}.NotifType"), if id == "up" { "ValueChange" } else { "Event" });
            put(&format!("{SUBSCRIPTIONS}{row}.ReferenceList"), list);
        }
        model
    }

    #[test]
    fn searches_find_rows() {
        let model = model();
        let all = [format!("{SUBSCRIPTIONS}1.ID"), format!("{SUBSCRIPTIONS}12.ID")];
        assert_eq!(model.expand(&format!("{SUBSCRIPTIONS}*.ID")), all);
        assert_eq!(model.expand(&format!("{SUBSCRIPTIONS}[ID==\"up\"].")), [format!("{SUBSCRIPTIONS}12.")]);
        let two = format!("{SUBSCRIPTIONS}[ID!=\"up\"&&Enable==\"true\"].ID");
        assert_eq!(model.expand(&two), all[..1]);
        assert_eq!(model.expand("Device.DeviceInfo.UpTime"), ["Device.DeviceInfo.UpTime"]);
    }

    #[test]
    fn a_path_is_supported_without_any_rows() {
        let model = model();
        for path in ["Device.", "Device.LocalAgent.Subscription.", "Device.LocalAgent.Subscription.*.ID"] {
            assert!(model.supports(path), "{path}");
        }
        for path in [
            "Device.WiFi.",
            "Device.DeviceInfo",
            "Device.DeviceInfo.UpTim",
            "Device.LocalAgent.Sub",
            "",
            "usp.",
            BOOT_SAID,
        ] {
            assert!(!model.supports(path), "{path}");
        }
    }

    #[test]
    fn a_subscription_covers_what_it_names() {
        assert!(covers("Device.WiFi.SSID.*.Status", "Device.WiFi.SSID.3.Status"));
        assert!(covers("Device.WiFi.", "Device.WiFi.SSID.3.Status"));
        assert!(!covers("Device.WiFi.SSID.*.Status", "Device.WiFi.SSID.3.Status.X"));
        assert!(!covers("Device.WiFi", "Device.WiFi.SSID"));
        assert_eq!(model().subscribers("ValueChange", "Device.DeviceInfo.UpTime"), ["up"]);
        assert_eq!(model().subscribers("Event", "Device.Boot!"), ["boot"]);
    }
}
