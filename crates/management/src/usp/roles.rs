//! What a controller may do: the roles of TR-181 (`Device.LocalAgent.ControllerTrust.`, TR-369, 8.9.2).
//!
//! A controller may do what one of its roles allows, and nothing without a role. In a role the entry with the highest order
//! counts among those that are about a path. A role with an entry that makes no sense allows nothing at all, because what
//! that entry was to forbid cannot be known.

use super::{CONTROLLERS, Controller, Permission, Role, RoleLayer};
use dot1os_bus::{Layer, is_instance};
use dot1os_sdk::{Object, Values};

/// Sensitive command that requires an explicit role target (wildcard `Device.` does not grant it).
pub const PACKET_CAPTURE: &str = "Device.PacketCaptureDiagnostics()";

/// What a right is about. A path of an object ends with a dot, and that of an instance as well.
#[derive(Debug, Clone, Copy)]
pub enum Of {
    Param,
    Object,
    Instance,
    /// Commands and events.
    Command,
}

#[derive(Debug, Clone, Copy)]
pub enum Right {
    Read,
    Write,
    Execute,
    Notify,
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// The parts of each path that it is about.
    targets: Vec<Vec<String>>,
    /// For each of `Of`, whether it has each of `Right`.
    rights: [[bool; 4]; 4],
}

/// How a target and a path fit.
#[derive(PartialEq)]
enum Fit {
    No,
    /// It is about one instance, and the path is about any of them.
    Some,
    Whole,
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.trim_end_matches('.').split('.')
}

impl Entry {
    fn fits(&self, path: &str) -> Fit {
        let fits = |target: &Vec<String>| {
            let mut path = parts(path);
            let mut fit = Fit::Whole;
            for want in target {
                match path.next() {
                    Some(part) if part == want => {}
                    Some(part) if want == "*" && (is_instance(part) || part == "{i}") => {}
                    Some("{i}") if is_instance(want) => fit = Fit::Some,
                    _ => return Fit::No,
                }
            }
            fit
        };
        let mut best = Fit::No;
        for target in &self.targets {
            match fits(target) {
                Fit::Whole => return Fit::Whole,
                Fit::Some => best = Fit::Some,
                Fit::No => {}
            }
        }
        best
    }

    fn has(&self, of: Of, right: Right) -> bool {
        self.rights[of as usize][right as usize]
    }

    fn is_explicit_target(&self, path: &str) -> bool {
        let path_parts: Vec<&str> = parts(path).collect();
        self.targets.iter().any(|target| {
            target.len() >= 2
                && target.len() == path_parts.len()
                && target.iter().zip(&path_parts).all(|(want, got)| want == got)
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Permit {
    /// The entries of each role, the one that counts first.
    roles: Vec<Vec<Entry>>,
    /// Whether everything is allowed, which is what most have, and need not be looked up.
    all: bool,
}

impl Permit {
    /// Everything.
    pub fn full() -> Permit {
        Permit { roles: Vec::new(), all: true }
    }

    pub fn read(values: &Values, controller: &str) -> Permit {
        debug_assert!(controller.starts_with(CONTROLLERS));
        let mut roles = Vec::new();
        for row in Controller::read(values, controller).AssignedRole.0.into_iter().filter_map(|role| role.0) {
            if !Role::read(values, &row).Enable {
                continue;
            }
            match role(values, &row) {
                Ok(role) => roles.push(role),
                Err(wrong) => eprintln!("usp: {wrong} makes no sense, so {row} allows nothing"),
            }
        }
        let is_all = |role: &Vec<Entry>| matches!(&role[..], [one] if one.rights == [[true; 4]; 4] && one.targets.iter().any(|target| target[..] == ["Device"]));
        Permit { all: roles.iter().any(is_all), roles }
    }

    /// Whether this may be done with a real path.
    pub fn may(&self, of: Of, right: Right, path: &str) -> bool {
        if matches!(of, Of::Command) && matches!(right, Right::Execute) && path == PACKET_CAPTURE {
            let explicit = |role: &Vec<Entry>| {
                role.iter().find(|entry| entry.is_explicit_target(path)).is_some_and(|entry| entry.has(of, right))
            };
            return self.roles.iter().any(explicit);
        }
        let allows = |role: &Vec<Entry>| {
            role.iter().find(|entry| entry.fits(path) == Fit::Whole).is_some_and(|entry| entry.has(of, right))
        };
        self.all || self.roles.iter().any(allows)
    }

    /// Whether it may be done with some instance of a path of the data model, which has `{i}` for each.
    pub fn could(&self, of: Of, right: Right, path: &str) -> bool {
        if matches!(of, Of::Command) && matches!(right, Right::Execute) && path == PACKET_CAPTURE {
            return self.may(of, right, path);
        }
        let allows = |role: &Vec<Entry>| {
            for entry in role {
                match entry.fits(path) {
                    Fit::Whole => return entry.has(of, right),
                    Fit::Some if entry.has(of, right) => return true,
                    _ => {}
                }
            }
            false
        };
        self.all || self.roles.iter().any(allows)
    }

    pub fn is_nothing(&self) -> bool {
        !self.all && self.roles.iter().all(Vec::is_empty)
    }
}

/// Resolves the configuration ownership layer for a controller's enabled roles (decision 0042).
///
/// Explicit `Subscriber` wins over `Provider` when mixed (least privilege). When all enabled roles
/// use `Auto`, `app::` controllers default to `Subscriber` and external controllers to `Provider`.
pub fn layer_of(values: &Values, controller: &str) -> Layer {
    debug_assert!(controller.starts_with(CONTROLLERS));
    let ctrl = Controller::read(values, controller);
    let mut saw_provider = false;
    for row in ctrl.AssignedRole.0.into_iter().filter_map(|role| role.0) {
        let role = Role::read(values, &row);
        if !role.Enable {
            continue;
        }
        match role.Layer {
            RoleLayer::Subscriber => return Layer::Subscriber,
            RoleLayer::Provider => saw_provider = true,
            RoleLayer::Auto => {}
        }
    }
    if saw_provider {
        Layer::Provider
    } else if ctrl.EndpointID.0.starts_with("app::") {
        Layer::Subscriber
    } else {
        Layer::Provider
    }
}

/// The entries of a role, or the path of what makes no sense.
fn role(values: &Values, row: &str) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for (at, entry) in Permission::inside(values, row).into_iter().filter(|(_, entry)| entry.Enable) {
        let target = |target: &str| {
            // A search would mean another set of rows after each change of a value, so it is not taken.
            let part = |part: &str| match part {
                "{i}" => Some("*".to_string()),
                "*" => Some(part.into()),
                _ if !part.is_empty()
                    && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_!()".contains(&byte)) =>
                {
                    Some(part.into())
                }
                _ => None,
            };
            let target = parts(target).map(part).collect::<Option<Vec<_>>>()?;
            (target.first().map(String::as_str) == Some("Device")).then_some(target)
        };
        let targets = entry.Targets.0.iter().map(|text| target(text)).collect::<Option<Vec<_>>>();
        let targets = targets.filter(|targets| !targets.is_empty()).ok_or(format!("{at}Targets"))?;
        let mut rights = [[false; 4]; 4];
        let said = [&entry.Param, &entry.Obj, &entry.InstantiatedObj, &entry.CommandEvent];
        for (which, (text, name)) in
            said.into_iter().zip(["Param", "Obj", "InstantiatedObj", "CommandEvent"]).enumerate()
        {
            let letters = text.as_bytes();
            if letters.len() != 4 {
                return Err(format!("{at}{name}"));
            }
            for (place, (letter, wanted)) in letters.iter().zip(b"rwxn").enumerate() {
                if letter != wanted && *letter != b'-' {
                    return Err(format!("{at}{name}"));
                }
                rights[which][place] = letter == wanted;
            }
        }
        entries.push((entry.Order, Entry { targets, rights }));
    }
    // Two with the same order cannot both be the first. Neither says which, so the role is not used.
    entries.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
    if entries.windows(2).any(|two| two[0].0 == two[1].0) {
        return Err(format!("the order of two entries in {row}"));
    }
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const ROLE: &str = "Device.LocalAgent.ControllerTrust.Role.";

    /// Roles as `role: order target param obj instance command`, all of them for the first controller.
    pub fn values(text: &str) -> Values {
        let mut values = Values::new();
        let mut roles = Vec::new();
        for (number, line) in text.lines().map(str::trim).filter(|line| !line.is_empty()).enumerate() {
            let words = line.split_whitespace().collect::<Vec<_>>();
            let row = format!("{ROLE}{}", words[0]);
            let mut put = |name: &str, value: &str| values.insert(format!("{row}.{name}"), value.to_string());
            put("Enable", "true");
            let entry = format!("Permission.{}", number + 1);
            put(&format!("{entry}.Enable"), "true");
            for (name, value) in
                ["Order", "Targets", "Param", "Obj", "InstantiatedObj", "CommandEvent"].iter().zip(&words[1..])
            {
                put(&format!("{entry}.{name}"), value);
            }
            if !roles.contains(&row) {
                roles.push(row);
            }
        }
        values.insert(format!("{CONTROLLERS}1.AssignedRole"), roles.join(","));
        values
    }

    pub fn permit(text: &str) -> Permit {
        Permit::read(&values(text), &format!("{CONTROLLERS}1."))
    }

    /// The four letters that a path gets, as they are written.
    fn of(permit: &Permit, of: Of, path: &str) -> String {
        let rights = [(Right::Read, 'r'), (Right::Write, 'w'), (Right::Execute, 'x'), (Right::Notify, 'n')];
        rights.map(|(right, letter)| if permit.may(of, right, path) { letter } else { '-' }).iter().collect()
    }

    /// The first examples of TR-369, 8.9.2.1.
    #[test]
    fn the_highest_order_counts() {
        let all = "1 1 Device rwxn rwxn rwxn rwxn";
        let trust = "Device.LocalAgent.ControllerTrust.";
        assert_eq!(of(&permit(all), Of::Param, "Device.LocalAgent.ControllerTrust.Role.1.Name"), "rwxn");
        assert!(permit(all).all);
        let without = permit(&format!("{all}\n1 2 {trust} ---- ---- ---- ----"));
        assert!(!without.all);
        assert_eq!(of(&without, Of::Param, "Device.LocalAgent.ControllerTrust.Role.1.Name"), "----");
        assert_eq!(of(&without, Of::Object, trust), "----");
        assert_eq!(of(&without, Of::Param, "Device.LocalAgent.EndpointID"), "rwxn");
        let order = permit(&format!("{all}\n1 2 {trust}Role.*.Permission.*.Order ---- rwxn rwxn rwxn"));
        assert_eq!(of(&order, Of::Param, &format!("{trust}Role.1.Permission.2.Order")), "----");
        assert_eq!(of(&order, Of::Param, &format!("{trust}Role.1.Permission.2.Param")), "rwxn");
    }

    /// The example of TR-369, 8.9.2.3.
    #[test]
    fn several_roles_are_put_together() {
        let both = permit(
            "1 3 Device.LocalAgent r--- r--- r--- r---
             1 55 Device.LocalAgent.Controller r-xn r--- r--- r---
             3 20 Device.LocalAgent r--- r--- r--- r---
             3 78 Device.LocalAgent.Controller ---- ---- ---- ----",
        );
        assert_eq!(of(&both, Of::Param, "Device.LocalAgent.Controller.1.EndpointID"), "r-xn");
        assert_eq!(of(&both, Of::Param, "Device.DeviceInfo.UpTime"), "----", "nobody said anything about it");
    }

    #[test]
    fn a_path_is_covered_by_its_parts_and_not_by_its_letters() {
        let permit = permit("1 1 Device.IP.Interface.1.,Device.WiFi.SSID.*.Status r--- r--- r--- r---");
        for (path, wanted) in [
            ("Device.IP.Interface.1.Status", "r---"),
            ("Device.IP.Interface.1.IPv4Address.2.IPAddress", "r---"),
            ("Device.IP.Interface.12.Status", "----"),
            ("Device.IP.Interface.", "----"),
            ("Device.WiFi.SSID.7.Status", "r---"),
            ("Device.WiFi.SSID.7.StatusX", "----"),
            ("Device.WiFi.SSID.{i}.Status", "r---"),
            // Of the data model it says something only for one of them.
            ("Device.IP.Interface.{i}.Status", "----"),
        ] {
            assert_eq!(of(&permit, Of::Param, path), wanted, "{path}");
        }
        assert!(permit.could(Of::Param, Right::Read, "Device.IP.Interface.{i}.Status"));
        assert!(!permit.could(Of::Param, Right::Write, "Device.IP.Interface.{i}.Status"));
        assert!(!permit.could(Of::Param, Right::Read, "Device.IP.Diagnostics.X"));
    }

    /// What it was to forbid cannot be known, so it does not count as if it was not there.
    #[test]
    fn a_role_that_makes_no_sense_allows_nothing() {
        let all = "1 1 Device rwxn rwxn rwxn rwxn";
        for wrong in [
            "1 2 Device.WiFi.SSID.[SSID==\"x\"]. ---- ---- ---- ----",
            "1 2 Device..WiFi ---- ---- ---- ----",
            "1 2 WiFi. ---- ---- ---- ----",
            "1 2 Device.WiFi. wr-- ---- ---- ----",
            "1 2 Device.WiFi. --- ---- ---- ----",
            "1 1 Device.WiFi. ---- ---- ---- ----",
        ] {
            assert!(permit(&format!("{all}\n{wrong}")).is_nothing(), "{wrong}");
        }
        let mut values = values(all);
        values.insert(format!("{ROLE}1.Enable"), "false".into());
        assert!(Permit::read(&values, &format!("{CONTROLLERS}1.")).is_nothing(), "it is turned off");
        assert!(Permit::read(&Values::new(), &format!("{CONTROLLERS}1.")).is_nothing(), "without a role");
    }

    #[test]
    fn packet_capture_requires_explicit_role_target() {
        let wildcard = permit("1 1 Device rwxn rwxn rwxn rwxn");
        assert!(wildcard.may(Of::Command, Right::Execute, "Device.IP.Diagnostics.IPPing()"));
        assert!(!wildcard.may(Of::Command, Right::Execute, PACKET_CAPTURE));
        assert!(!wildcard.could(Of::Command, Right::Execute, PACKET_CAPTURE));

        let explicit = permit(
            "1 1 Device rwxn rwxn rwxn rwxn
             1 10 Device.PacketCaptureDiagnostics() ---- ---- ---- r-xn",
        );
        assert!(explicit.may(Of::Command, Right::Execute, PACKET_CAPTURE));
        assert!(explicit.could(Of::Command, Right::Execute, PACKET_CAPTURE));

        let no_exec = permit(
            "1 1 Device rwxn rwxn rwxn rwxn
             1 10 Device.PacketCaptureDiagnostics() ---- ---- ---- r--n",
        );
        assert!(!no_exec.may(Of::Command, Right::Execute, PACKET_CAPTURE));
        assert!(!no_exec.could(Of::Command, Right::Execute, PACKET_CAPTURE));
    }

    #[test]
    fn layer_of_resolves_auto_explicit_and_mixed_roles() {
        let ctrl = format!("{CONTROLLERS}1.");
        let mut v = values("1 1 Device rwxn rwxn rwxn rwxn");
        v.insert(format!("{ctrl}EndpointID"), "self::acs".into());
        assert_eq!(layer_of(&v, &ctrl), Layer::Provider, "external Auto defaults to Provider");

        v.insert(format!("{ctrl}EndpointID"), "app::ui".into());
        assert_eq!(layer_of(&v, &ctrl), Layer::Subscriber, "app:: Auto defaults to Subscriber");

        v.insert(format!("{ROLE}1.X_ISPX-CO_Layer"), "Provider".into());
        assert_eq!(layer_of(&v, &ctrl), Layer::Provider, "explicit Provider overrides app:: default");

        v.insert(format!("{ctrl}EndpointID"), "self::portal".into());
        v.insert(format!("{ROLE}1.X_ISPX-CO_Layer"), "Subscriber".into());
        assert_eq!(layer_of(&v, &ctrl), Layer::Subscriber, "explicit Subscriber overrides external default");

        // Disabled Subscriber role is ignored.
        v.insert(format!("{ROLE}1.Enable"), "false".into());
        assert_eq!(layer_of(&v, &ctrl), Layer::Provider);

        // Mixed enabled Provider + Subscriber resolves to Subscriber (least privilege).
        let mut mixed = values(
            "1 1 Device rwxn rwxn rwxn rwxn
             2 1 Device rwxn rwxn rwxn rwxn",
        );
        mixed.insert(format!("{ctrl}EndpointID"), "self::mixed".into());
        mixed.insert(format!("{ROLE}1.X_ISPX-CO_Layer"), "Provider".into());
        mixed.insert(format!("{ROLE}2.X_ISPX-CO_Layer"), "Subscriber".into());
        assert_eq!(layer_of(&mixed, &ctrl), Layer::Subscriber);
    }
}
