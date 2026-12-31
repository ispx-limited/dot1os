//! What the USP manager has seen of the gateway: a copy kept by the bus.

use dot1os_bus::{Def, Op, is_instance, rows, template, under};
use dot1os_sdk::Object;
use std::collections::{BTreeMap, BTreeSet};

pub const SUBSCRIPTIONS: &str = "Device.LocalAgent.Subscription.";

#[derive(Clone, Default)]
pub struct Model {
    pub defs: BTreeMap<String, Def>,
    pub values: BTreeMap<String, String>,
    /// Active dynamic USP Service subtrees: prefix -> creatable table templates (`...{i}.`).
    pub services: BTreeMap<String, BTreeSet<String>>,
}

impl Model {
    pub fn learn(&mut self, defs: Vec<Def>) {
        self.defs.extend(defs.into_iter().map(|def| (def.path.clone(), def)));
    }

    pub fn learn_service(&mut self, prefix: String, defs: Vec<Def>, creatable: Vec<String>) {
        self.learn(defs);
        self.services.insert(prefix, creatable.into_iter().collect());
    }

    pub fn forget_service(&mut self, prefix: &str) {
        self.services.remove(prefix);
        self.defs.retain(|path, _| !under(path, prefix));
        self.values.retain(|path, _| !under(path, prefix));
    }

    /// Returns the dynamic service prefix that owns `path`, if any.
    pub fn service_for(&self, path: &str) -> Option<&str> {
        let kind = Model::kind(path);
        self.services.keys().find(|prefix| under(&kind, prefix)).map(String::as_str)
    }

    /// Returns dynamic service prefixes strictly under `path`.
    pub fn services_under(&self, path: &str) -> Vec<&str> {
        let kind = Model::kind(path);
        self.services
            .keys()
            .filter(|prefix| prefix.as_str() != kind && under(prefix, &kind))
            .map(String::as_str)
            .collect()
    }

    /// Whether a dynamic service declared `table_template` (ending in `{i}.`) creatable.
    pub fn is_service_creatable(&self, table_template: &str) -> bool {
        self.services
            .iter()
            .find(|(prefix, _)| under(table_template, prefix))
            .is_some_and(|(_, tables)| tables.contains(table_template))
    }

    pub fn update(&mut self, changes: &BTreeMap<String, Option<String>>) {
        for (path, value) in changes {
            match value {
                Some(value) => self.values.insert(path.clone(), value.clone()),
                None => self.values.remove(path),
            };
        }
    }

    /// Takes in a row of our own, before the core has repeated it.
    pub fn put<T: Object>(&mut self, row: &str, object: &T) {
        if let Op::Add { values, .. } = object.row(row) {
            self.values.extend(values.into_iter().map(|(name, value)| (format!("{row}{name}"), value)));
        }
    }

    /// The same for one that is gone.
    pub fn take(&mut self, row: &str) {
        self.values.retain(|path, _| !path.starts_with(row));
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

    /// The parameters at or under a path, which may hold `*` or a search, as the data model has them.
    pub fn supported(&self, path: &str) -> impl Iterator<Item = &str> {
        let wanted = Model::kind(path);
        let all = self.defs.range(wanted.clone()..).map(|(path, _)| path.as_str());
        let near = wanted.clone();
        all.take_while(move |path| path.starts_with(&near)).filter(move |path| under(path, &wanted) || *path == wanted)
    }

    /// A path with `{i}` for every row, however that was written.
    pub fn kind(path: &str) -> String {
        template(&strip(path))
    }

    /// The definition of a path, which may hold `*` or a search.
    pub fn def(&self, path: &str) -> Option<&Def> {
        self.defs.get(&template(&strip(path)))
    }

    /// The real paths meant by one that may hold `*` or `[Name=="value"]`.
    pub fn expand(&self, path: &str) -> Vec<String> {
        rows::expand(&self.values, path)
    }

    /// Every value at or under a real path.
    pub fn under<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.values
            .range(path.to_string()..)
            .take_while(move |(found, _)| found.starts_with(path))
            .filter(move |(found, _)| under(found, path))
            .map(|(path, value)| (path.as_str(), value.as_str()))
    }

    /// What tells a row from its neighbours, for the answers that carry it: the fields that its
    /// manager named as its keys.
    pub fn keys(&self, row: &str) -> Vec<(&str, &str)> {
        let object = template(row);
        let fields =
            self.defs.range(object.clone()..).map_while(|(path, def)| Some((path.strip_prefix(&object)?, def)));
        let keys = fields.filter(|(name, def)| def.key && !name.contains('.'));
        keys.filter_map(|(name, _)| Some((name, self.values.get(&format!("{row}{name}"))?.as_str()))).collect()
    }

    /// The IDs of the subscriptions of this controller, by its row, that want `notif_type` for `path`.
    pub fn subscribers(&self, controller: &str, notif_type: &str, path: &str) -> Vec<String> {
        self.subscribed(controller, notif_type, |wanted| covers(wanted, path))
    }

    /// The same for a row that came or went. They are asked for by their table.
    pub fn subscribers_to_rows(&self, controller: &str, notif_type: &str, row: &str) -> Vec<String> {
        let depth = |path: &str| path.trim_end_matches('.').split('.').count();
        let table = |wanted: &str| {
            let wanted = wanted.strip_suffix("*.").or(wanted.strip_suffix('*')).unwrap_or(wanted);
            wanted.ends_with('.') && depth(wanted) + 1 == depth(row) && covers(wanted, row)
        };
        self.subscribed(controller, notif_type, table)
    }

    fn subscribed(&self, controller: &str, notif_type: &str, wants: impl Fn(&str) -> bool) -> Vec<String> {
        let get = |row: &str, name| self.values.get(&format!("{row}{name}")).map_or("", String::as_str);
        rows::rows(&self.values, SUBSCRIPTIONS)
            .iter()
            .filter(|row| matches!(get(row, "Enable"), "true" | "1") && get(row, "NotifType") == notif_type)
            .filter(|row| {
                rows::follow(&self.values, get(row, "Recipient")).is_some_and(|recipient| recipient == controller)
            })
            .filter(|row| get(row, "ReferenceList").split([',', ' ']).any(&wants))
            .map(|row| get(row, "ID").to_string())
            .collect()
    }
}

/// Whether a reference covers a real path. `*` stands for one row number, and so does the
/// `{i}` of the data model, which some controllers send as it is.
pub(crate) fn covers(reference: &str, path: &str) -> bool {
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
            Some(part) if want == part || matches!(want, "*" | "{i}") && is_instance(part) => {}
            _ => return false,
        }
    }
    parts.next().is_none()
}

/// The path with every search and wildcard as `{i}`.
fn strip(path: &str) -> String {
    let part = |part: &str| match part.strip_suffix('.') {
        Some(name) if name == "*" || name.starts_with('[') => "{i}.".to_string(),
        _ => part.to_string(),
    };
    rows::split(path).into_iter().map(part).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use dot1os_bus::Kind;

    /// Outside `Device.`, where no controller can see it.
    const CONTROLLER_HEARD: &str = "usp.ControllerHeard";
    pub const ACS: &str = "Device.LocalAgent.Controller.1.";

    pub fn model() -> Model {
        let mut model = Model::default();
        let text = || Kind::Text { max: 256 };
        model.learn(vec![
            Def::status(CONTROLLER_HEARD, Kind::Bool),
            Def::config("Device.LocalAgent.Controller.{i}.EndpointID", text(), "").as_key(),
            Def::config("Device.LocalAgent.Subscription.{i}.Recipient", text(), ""),
            Def::status("Device.DeviceInfo.UpTime", Kind::Uint),
            Def::config("Device.DeviceInfo.FriendlyName", text(), ""),
            Def::config("Device.LocalAgent.Subscription.{i}.ID", text(), "").as_key(),
            Def::config("Device.LocalAgent.Subscription.{i}.Enable", Kind::Bool, "false"),
            Def::config("Device.LocalAgent.Subscription.{i}.NotifType", text(), ""),
            Def::config("Device.LocalAgent.Subscription.{i}.ReferenceList", text(), ""),
        ]);
        let mut put = |path: &str, value: &str| {
            model.values.insert(path.into(), value.into());
        };
        put("Device.DeviceInfo.UpTime", "5");
        put("Device.DeviceInfo.FriendlyName", "home");
        put(&format!("{ACS}EndpointID"), "self::acs");
        for (row, id, list) in [("1", "boot", "Device.Boot!"), ("12", "up", "Device.DeviceInfo.UpTime")] {
            put(&format!("{SUBSCRIPTIONS}{row}.ID"), id);
            put(&format!("{SUBSCRIPTIONS}{row}.Enable"), "true");
            put(&format!("{SUBSCRIPTIONS}{row}.Recipient"), "Device.LocalAgent.Controller.1");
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
    fn a_row_is_told_with_its_own_keys() {
        let mut model = model();
        model.learn(vec![
            Def::status("Device.A.{i}.Colour", Kind::Bool).as_key(),
            Def::status("Device.A.{i}.Name", Kind::Bool),
            Def::status("Device.A.{i}.B.{i}.Size", Kind::Bool).as_key(),
        ]);
        for path in ["Device.A.3.Colour", "Device.A.3.Name", "Device.A.3.B.1.Size", "Device.A.4.Name"] {
            model.values.insert(path.into(), "x".into());
        }
        assert_eq!(model.keys(&format!("{SUBSCRIPTIONS}12.")), [("ID", "up")]);
        assert_eq!(model.keys("Device.A.3."), [("Colour", "x")], "whatever it is called, and not those inside it");
        assert_eq!(model.keys("Device.A.3.B.1."), [("Size", "x")]);
        assert_eq!(model.keys("Device.A.4."), [], "nobody has said it");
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
            CONTROLLER_HEARD,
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
        assert_eq!(model().subscribers(ACS, "ValueChange", "Device.DeviceInfo.UpTime"), ["up"]);
        assert_eq!(model().subscribers(ACS, "Event", "Device.Boot!"), ["boot"]);
        let mut model = model();
        let list = format!("{SUBSCRIPTIONS}12.ReferenceList");
        for (wanted, row, yes) in [
            ("Device.A.*.B.", "Device.A.3.B.7.", true),
            ("Device.A.{i}.B.", "Device.A.3.B.7.", true),
            ("Device.A.3.B.*.", "Device.A.3.B.7.", true),
            ("Device.A.4.B.", "Device.A.3.B.7.", false),
            ("Device.A.", "Device.A.3.B.7.", false),
            ("Device.A.", "Device.A.3.", true),
            ("Device.A", "Device.A.3.", false),
            ("Device.C., Device.A.", "Device.A.3.", true),
        ] {
            model.values.insert(list.clone(), wanted.into());
            assert_eq!(!model.subscribers_to_rows(ACS, "ValueChange", row).is_empty(), yes, "{wanted} and {row}");
        }
    }
}
