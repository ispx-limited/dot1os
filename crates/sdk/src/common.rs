//! What several managers look at, or have.

use crate::{Object, Text, choice, object, tables};

tables!(
    /// Networks, with or without a provider.
    Networks = "Device.IP.Interface."
);

object! {
    /// A network, as everybody but its owner sees it.
    pub view struct Network in "Device.IP.Interface.{i}." {
        /// The port that Linux has for it. Empty while it does not work.
        Name: Text<16>,
        Status: Text<16>,
    }
}

impl crate::Link<Networks> {
    /// The port of the network that this points at, if it works.
    pub fn port(&self, values: &crate::Values) -> Option<String> {
        let network = Network::read(values, self.0.as_deref()?);
        (!network.Name.is_empty()).then_some(network.Name.0)
    }
}

choice!(
    /// Whether something that was asked for is there.
    Enabled { Disabled, Enabled, Error }
);

impl Enabled {
    /// `works` counts only where it was asked for.
    pub fn of(asked: bool, works: bool) -> Enabled {
        match (asked, works) {
            (false, _) => Enabled::Disabled,
            (true, true) => Enabled::Enabled,
            (true, false) => Enabled::Error,
        }
    }
}

/// A number that nobody can guess.
pub fn random() -> std::io::Result<u32> {
    let mut bytes = [0; 4];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(u32::from_ne_bytes(bytes))
}
